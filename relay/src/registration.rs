use super::*;
use std::{net::UdpSocket, sync::mpsc, thread};

/// At most one spare connection and one pending admission. Dropping this
/// registration cancels just the standby socket, never an admitted session.
pub struct Registration {
    addresses: Vec<Ipv4Addr>,
    // Dropping the last sender wakes both the standby and backoff waits.
    _stop: mpsc::Sender<()>,
    incoming: mpsc::Receiver<(Instant, TcpStream)>,
}

impl Registration {
    /// The host profile is immutable for the lifetime of a service/worker.
    /// Re-register on interface changes and only while admission is enabled.
    pub fn update(slot: &mut Option<Self>, config: Option<&Host>, addresses: &[Ipv4Addr]) {
        let Some(host) = config.filter(|_| !addresses.is_empty()) else {
            *slot = None;
            return;
        };
        if slot.as_ref().is_some_and(|r| r.addresses == addresses) {
            return;
        }
        *slot = None;
        *slot = Self::start(host.clone(), addresses.to_vec()).ok();
    }

    fn start(host: Host, addresses: Vec<Ipv4Addr>) -> Result<Self> {
        let (tx, incoming) = mpsc::sync_channel(1);
        let (stop, stopped) = mpsc::channel();
        let allowed = addresses.clone();
        thread::Builder::new()
            .name("relay-registration".into())
            .spawn(move || {
                let mut backoff = 1;
                while matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                    let start = Instant::now();
                    let result = wait(&host, &allowed, &stopped);
                    if let Ok(socket) = result {
                        backoff = 1;
                        match tx.try_send((Instant::now(), socket)) {
                            Ok(()) => continue,
                            Err(mpsc::TrySendError::Disconnected(_)) => break,
                            Err(mpsc::TrySendError::Full(_)) => {}
                        }
                    }
                    if start.elapsed() >= HEARTBEAT {
                        backoff = 1;
                    }
                    if !matches!(
                        stopped.recv_timeout(Duration::from_secs(backoff)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                    backoff = (backoff * 2).min(30);
                }
            })?;
        Ok(Self {
            addresses,
            _stop: stop,
            incoming,
        })
    }

    pub fn accept(&self) -> Option<TcpStream> {
        let (at, socket) = self.incoming.try_recv().ok()?;
        (at.elapsed() < HANDSHAKE).then_some(socket)
    }
}

fn wait(host: &Host, addresses: &[Ipv4Addr], stopped: &mpsc::Receiver<()>) -> Result<TcpStream> {
    // Resolve the local route without sending a packet. Bind TCP explicitly
    // to that address before exposing even the opaque route identifier.
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    probe.connect(host.addr)?;
    let std::net::IpAddr::V4(ip) = probe.local_addr()?.ip() else {
        bail!("IPv4 required")
    };
    ensure!(addresses.contains(&ip), "中继出口不在监听网卡内");
    let mut socket = connect(host.addr, Some(ip))?;
    ensure!(matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)));
    authenticate(&mut socket, HOST, host.join().route(), &host.key)?;
    ensure!(byte(&mut socket)? == WAIT);
    // Keep one socket owner. A cross-thread shutdown of a duplicate handle
    // can leave Winsock's blocking receive pending until the next heartbeat.
    socket.set_nonblocking(true)?;
    let mut heartbeat = Instant::now();
    loop {
        ensure!(matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)));
        match byte(&mut socket) {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                ensure!(heartbeat.elapsed() < HEARTBEAT * 2);
                ensure!(matches!(
                    stopped.recv_timeout(Duration::from_millis(50)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ));
            }
            Ok(PING) => {
                socket.write_all(&[PONG])?;
                heartbeat = Instant::now();
            }
            Ok(PAIR) => {
                socket.set_nonblocking(false)?;
                socket.write_all(&[PONG])?;
                return Ok(socket);
            }
            Ok(_) => bail!("unexpected relay response"),
            Err(e) => return Err(e.into()),
        }
    }
}
