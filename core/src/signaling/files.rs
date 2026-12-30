//! Direct desktop transfers take ownership of the authenticated TCP socket
//! after SDP. No listener, chat session or additional network address.
use super::{next_nonce, AeadBox, Signal};
use crate::{
    chat::tcp,
    files::{Packet, Scope, MAX_FRAME, MAX_IN_FLIGHT},
};
use anyhow::{anyhow, ensure, Result};
use chacha20poly1305::aead::AeadInPlace;
use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{Shutdown, TcpStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{sync_channel, Receiver},
        Arc, Condvar, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const AAD: &[u8] = b"mini-remote/desktop-files/tcp/1";
const KEEPALIVE: Duration = Duration::from_secs(10);
const CAPACITY: usize = MAX_IN_FLIGHT + 16;

impl Signal {
    pub(crate) fn supports_file_tcp(&self) -> bool {
        self.modern
            && !self.relayed
            && !self.view_only
            && self.duplex.is_some()
            && self.peer.is_some()
    }
}

struct Cipher {
    key: AeadBox,
    counter: u64,
}

impl Cipher {
    fn write(&mut self, socket: impl Write, plain: &[u8]) -> Result<()> {
        ensure!(plain.len() <= MAX_FRAME);
        let nonce = next_nonce(&mut self.counter)?;
        tcp::write(socket, plain.len(), |body| {
            let (bytes, tag) = body.split_at_mut(plain.len());
            bytes.copy_from_slice(plain);
            let sealed = self
                .key
                .encrypt_in_place_detached((&nonce).into(), AAD, bytes)
                .map_err(|_| anyhow!("file encryption failed"))?;
            tag.copy_from_slice(&sealed);
            Ok(body.len())
        })
    }

    fn read(&mut self, socket: impl Read) -> Result<Option<Packet>> {
        let mut raw = tcp::read(socket, MAX_FRAME + tcp::TAG)?;
        ensure!(raw.len() >= tcp::TAG);
        let nonce = next_nonce(&mut self.counter)?;
        let n = raw.len() - tcp::TAG;
        let (bytes, tag) = raw.split_at_mut(n);
        self.key
            .decrypt_in_place_detached((&nonce).into(), AAD, bytes, (&*tag).into())
            .map_err(|_| anyhow!("file authentication failed"))?;
        // Empty, authenticated records are keepalives, not transfer progress.
        if bytes.is_empty() {
            return Ok(None);
        }
        Ok(Some(Packet::from_binary(bytes)?))
    }
}

struct Link {
    socket: TcpStream,
    closed: AtomicBool,
    pending: Mutex<VecDeque<(Scope, Vec<u8>)>>,
    ready: Condvar,
}
impl Link {
    fn stop(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let _ = self.socket.shutdown(Shutdown::Both);
            self.pending.lock().unwrap().clear();
            self.ready.notify_all();
        }
    }
    fn send(&self, mut cipher: Cipher) -> Result<()> {
        loop {
            let mut q = self.pending.lock().unwrap();
            if q.is_empty() && !self.closed.load(Ordering::Acquire) {
                q = self.ready.wait_timeout(q, KEEPALIVE).unwrap().0;
            }
            if self.closed.load(Ordering::Acquire) {
                return Ok(());
            }
            let bytes = q.pop_front().map(|(_, b)| b).unwrap_or_default();
            drop(q);
            cipher.write(&self.socket, &bytes)?;
        }
    }
}

pub(crate) struct FileTcp {
    link: Arc<Link>,
    input: Receiver<Packet>,
    workers: Vec<JoinHandle<()>>,
}

impl FileTcp {
    pub(crate) fn start(signal: Signal) -> Result<Self> {
        ensure!(signal.supports_file_tcp());
        // Move both directional states, including all records already used
        // during authentication, enrollment and SDP. Never restart counters.
        let duplex = signal.duplex.unwrap();
        let tx = Cipher {
            key: signal.key,
            counter: duplex.send,
        };
        let mut rx = Cipher {
            key: duplex.other,
            counter: duplex.recv,
        };
        signal.socket.set_nodelay(true)?;
        signal
            .socket
            .set_read_timeout(Some(Duration::from_secs(45)))?;
        signal
            .socket
            .set_write_timeout(Some(Duration::from_secs(10)))?;
        let link = Arc::new(Link {
            socket: signal.socket,
            closed: AtomicBool::new(false),
            pending: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
        });
        let (output, input) = sync_channel(CAPACITY);
        let mut channel = Self {
            link: link.clone(),
            input,
            workers: Vec::new(),
        };
        let writer = link.clone();
        channel
            .workers
            .push(
                thread::Builder::new()
                    .name("file-tcp-write".into())
                    .spawn(move || {
                        let _ = writer.send(tx);
                        writer.stop();
                    })?,
            );
        channel
            .workers
            .push(
                thread::Builder::new()
                    .name("file-tcp-read".into())
                    .spawn(move || {
                        while let Ok(record) = rx.read(&link.socket) {
                            if let Some(packet) = record {
                                if output.try_send(packet).is_err() {
                                    break;
                                }
                            }
                        }
                        link.stop();
                    })?,
            );
        Ok(channel)
    }
    pub(crate) fn active(&self) -> bool {
        !self.link.closed.load(Ordering::Acquire)
    }
    pub(crate) fn room(&self) -> usize {
        MAX_IN_FLIGHT.saturating_sub(self.link.pending.lock().unwrap().len())
    }
    pub(crate) fn enqueue(&self, scope: Scope, data: Vec<u8>) {
        let mut q = self.link.pending.lock().unwrap();
        if !self.active() {
            return;
        }
        if q.len() >= CAPACITY {
            drop(q);
            self.link.stop();
            return;
        }
        q.push_back((scope, data));
        self.link.ready.notify_one();
    }
    pub(crate) fn cancel(&self, scope: Scope) {
        self.link
            .pending
            .lock()
            .unwrap()
            .retain(|(s, _)| *s != scope);
    }
    pub(crate) fn receive(&self) -> Option<Packet> {
        self.input.try_recv().ok()
    }
}

impl Drop for FileTcp {
    fn drop(&mut self) {
        self.link.stop();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::Wire;
    use chacha20poly1305::KeyInit;
    use std::net::TcpListener;

    const SCOPE: Scope = Scope {
        epoch: 4,
        id: 1,
        lease: 5,
        token: 9,
    };

    fn cipher(key: u8, counter: u64) -> Cipher {
        Cipher {
            key: AeadBox::new(&[key; 32].into()),
            counter,
        }
    }

    #[test]
    fn keepalive_and_records_continue_authenticated_sequence() -> Result<()> {
        let frame = SCOPE
            .packet(Wire::Grant {
                index: 2,
                offset: 32768,
            })
            .binary()?
            .unwrap();
        let mut data = Vec::new();
        let mut tx = cipher(1, 8);
        tx.write(&mut data, &[])?;
        let start = data.len();
        tx.write(&mut data, &frame)?;
        let mut rx = cipher(1, 8);
        let mut input = data.as_slice();
        assert!(rx.read(&mut input)?.is_none());
        assert_eq!(rx.read(&mut input)?.unwrap().binary()?.unwrap(), frame);
        assert!(input.is_empty());
        assert!(rx.read(&data[start..]).is_err());
        assert!(cipher(1, 0).read(&data[start..]).is_err());
        assert!(cipher(2, 9).read(&data[start..]).is_err());
        assert!(cipher(1, 9).read(&data[start..data.len() - 1]).is_err());
        data[start + 2] ^= 1;
        assert!(cipher(1, 9).read(&data[start..]).is_err());
        assert!(cipher(1, 9).read(&[255, 255][..]).is_err());
        assert!(tx.write(&mut data, &vec![0; MAX_FRAME + 1]).is_err());
        Ok(())
    }

    fn session(socket: TcpStream, server: bool) -> Signal {
        let (key, other) = if server { (1, 2) } else { (2, 1) };
        Signal {
            socket,
            server,
            modern: true,
            screen: None,
            relayed: false,
            view_only: false,
            key: cipher(key, 0).key,
            duplex: Some(super::super::Duplex {
                send: key as u64,
                recv: other as u64,
                other: cipher(other, 0).key,
            }),
            peer: Some(crate::identity::Peer {
                id: "test".into(),
                owner: "test".into(),
                binding: [0; 32],
                verified: false,
            }),
            step: 0,
            enrollment: false,
        }
    }

    #[test]
    fn direct_socket_changes_protocol_after_sdp_and_closes_with_peer() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let mut a = session(TcpStream::connect(listener.local_addr()?)?, false);
        let mut b = session(listener.accept()?.0, true);
        a.view_only = true;
        assert!(!a.supports_file_tcp());
        a.view_only = false;
        a.relayed = true;
        assert!(!a.supports_file_tcp());
        a.relayed = false;
        let identity = a.peer.take();
        assert!(!a.supports_file_tcp());
        a.peer = identity;
        b.send("offer")?;
        assert_eq!(a.recv()?, "offer");
        a.send("answer")?;
        assert_eq!(b.recv()?, "answer");
        let a = FileTcp::start(a)?;
        let b = FileTcp::start(b)?;
        let data = SCOPE
            .packet(Wire::Binary {
                frame: vec![0; MAX_FRAME - 20],
            })
            .binary()?
            .unwrap();
        let grant = SCOPE
            .packet(Wire::Grant {
                index: 0,
                offset: 0,
            })
            .binary()?
            .unwrap();
        b.enqueue(SCOPE, grant.clone());
        a.enqueue(SCOPE, data.clone());
        let limit = Duration::from_secs(3);
        assert_eq!(b.input.recv_timeout(limit)?.binary()?.unwrap(), data);
        assert_eq!(a.input.recv_timeout(limit)?.binary()?.unwrap(), grant);
        drop(a);
        assert!(matches!(
            b.input.recv_timeout(limit),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));
        assert!(!b.active());
        Ok(())
    }
}
