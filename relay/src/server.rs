//! Bounded rendezvous service. No destination address is ever taken from a
//! network client. The only possible destination is another accepted socket.
use super::*;
#[cfg(test)]
mod tests;
use std::{
    collections::HashMap,
    io,
    net::{Shutdown, TcpListener},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
        Arc, Mutex,
    },
    thread,
};

const MAX_CONNECTIONS: usize = 256;
const MAX_HANDSHAKES: usize = 48;
const MAX_SESSIONS: usize = 16;
type Waiting = Arc<SyncSender<(TcpStream, Permit)>>;

struct Room {
    host: Key,
    viewer: Key,
    waiting: Mutex<Option<Waiting>>,
    active: Arc<AtomicUsize>,
}

pub struct Relay {
    rooms: HashMap<Route, Room>,
    connections: Arc<AtomicUsize>,
    handshakes: Arc<AtomicUsize>,
}

struct Permit(Arc<AtomicUsize>);
impl Permit {
    fn take(n: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        let claimed = n.fetch_add(1, Ordering::Relaxed) < limit;
        claimed.then_some(Self(n.clone()))
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Relay {
    pub fn new(hosts: impl IntoIterator<Item = Host>) -> Result<Arc<Self>> {
        let mut rooms = HashMap::new();
        for host in hosts {
            let join = host.join();
            let room = Room {
                host: host.key,
                viewer: join.key,
                waiting: Mutex::new(None),
                active: Default::default(),
            };
            ensure!(rooms.insert(join.route(), room).is_none(), "中继注册码重复");
        }
        ensure!(!rooms.is_empty(), "没有可用的中继注册码");
        Ok(Arc::new(Self {
            rooms,
            connections: Default::default(),
            handshakes: Default::default(),
        }))
    }

    pub fn run(self: Arc<Self>, socket: TcpListener) -> Result<()> {
        for incoming in socket.incoming() {
            match incoming {
                Ok(s) => self.dispatch(s),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    // No request data, credentials or forwarded bytes are written to logs.
    fn dispatch(self: &Arc<Self>, socket: TcpStream) {
        let Some(capacity) = Permit::take(&self.connections, MAX_CONNECTIONS) else {
            return;
        };
        let Some(handshake) = Permit::take(&self.handshakes, MAX_HANDSHAKES) else {
            return;
        };
        let relay = self.clone();
        let _ = thread::Builder::new().name("relay".into()).spawn(move || {
            let _ = relay.handle(socket, handshake, capacity);
        });
    }

    fn handle(&self, mut socket: TcpStream, handshake: Permit, capacity: Permit) -> Result<()> {
        setup(&socket)?;
        let end = Instant::now() + HANDSHAKE;
        let mut hello = [0; HELLO_LEN];
        read_before(&mut socket, &mut hello, end)?;
        ensure!(&hello[..4] == MAGIC);
        let route: Route = hello[5..21].try_into().unwrap();
        let room = self.rooms.get(&route);
        let fallback = rand::random::<Key>();
        let key = match (hello[4], room) {
            (HOST | CHECK, Some(room)) => &room.host,
            (JOIN, Some(room)) => &room.viewer,
            _ => &fallback,
        };
        let nonce = rand::random::<Key>();
        let mut answer = [0; 64];
        answer[..32].copy_from_slice(&nonce);
        answer[32..].copy_from_slice(
            &mac(key, b"server", &[&hello, &nonce])
                .finalize()
                .into_bytes(),
        );
        socket.write_all(&answer)?;
        let mut proof = [0; 32];
        read_before(&mut socket, &mut proof, end)?;
        mac(key, b"client", &[&hello, &nonce]).verify_slice(&proof)?;
        let room = room.context("unknown route")?;
        socket.set_read_timeout(Some(HANDSHAKE))?;
        drop(handshake);
        match hello[4] {
            HOST => room.register(socket),
            JOIN => room.join(socket, capacity),
            CHECK => {
                let online = room.waiting.lock().unwrap().is_some();
                socket.write_all(&[if online { WAIT } else { OFFLINE }])?;
                Ok(())
            }
            _ => bail!("unknown role"),
        }
    }
}

impl Room {
    fn join(&self, mut viewer: TcpStream, capacity: Permit) -> Result<()> {
        // Claim exactly once. Keep the socket counted while it is in transit
        // and after the host worker takes over both forwarding directions.
        let waiting = self.waiting.lock().unwrap().take();
        if let Some(tx) = waiting {
            if let Err(e) = tx.send((viewer, capacity)) {
                let (mut socket, _) = e.0;
                socket.write_all(&[OFFLINE])?;
            }
        } else {
            viewer.write_all(&[OFFLINE])?;
        }
        Ok(())
    }

    fn register(&self, mut host: TcpStream) -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        let tx = Arc::new(tx);
        {
            let mut waiting = self.waiting.lock().unwrap();
            if waiting.is_some() {
                drop(waiting);
                host.write_all(&[BUSY])?;
                return Ok(());
            }
            *waiting = Some(tx.clone());
        }
        let result = (|| -> Result<_> {
            host.write_all(&[WAIT])?;
            let mut ping = Instant::now();
            loop {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(viewer) => return Ok(viewer),
                    Err(RecvTimeoutError::Disconnected) => bail!("registration closed"),
                    Err(RecvTimeoutError::Timeout) if ping.elapsed() >= HEARTBEAT => {
                        host.write_all(&[PING])?;
                        ensure!(byte(&mut host)? == PONG);
                        ping = Instant::now();
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        // Detect an orderly shutdown promptly when the desktop
                        // changes, without sending a heartbeat every half second.
                        host.set_nonblocking(true)?;
                        let pending = host.peek(&mut [0]);
                        host.set_nonblocking(false)?;
                        ensure!(matches!(pending, Err(e) if e.kind() == io::ErrorKind::WouldBlock));
                    }
                }
            }
        })();
        if result.is_err() {
            let mut slot = self.waiting.lock().unwrap();
            if slot.as_ref().is_some_and(|s| Arc::ptr_eq(s, &tx)) {
                slot.take();
            }
        }
        let (mut viewer, _viewer_capacity) = result?;
        let Some(_session) = Permit::take(&self.active, MAX_SESSIONS) else {
            viewer.write_all(&[BUSY])?;
            return Ok(());
        };
        // Confirm the parked socket is still alive before handing it to a viewer.
        host.write_all(&[PAIR])?;
        ensure!(byte(&mut host)? == PONG);
        viewer.write_all(&[PAIR])?;
        forward(host, viewer)
    }
}

fn forward(host: TcpStream, viewer: TcpStream) -> Result<()> {
    for s in [&host, &viewer] {
        s.set_read_timeout(Some(Duration::from_secs(90)))?;
        s.set_write_timeout(Some(Duration::from_secs(10)))?;
    }
    // At most one fixed buffer per direction. A slow peer applies TCP
    // backpressure instead of making the relay accumulate video in memory.
    fn copy(mut from: &TcpStream, mut to: &TcpStream) {
        let mut data = [0; 32768];
        while let Ok(n) = from.read(&mut data) {
            if n == 0 || to.write_all(&data[..n]).is_err() {
                break;
            }
        }
        let _ = from.shutdown(Shutdown::Both);
        let _ = to.shutdown(Shutdown::Both);
    }
    thread::scope(|scope| -> io::Result<()> {
        thread::Builder::new().spawn_scoped(scope, || copy(&host, &viewer))?;
        copy(&viewer, &host);
        Ok(())
    })?;
    Ok(())
}
