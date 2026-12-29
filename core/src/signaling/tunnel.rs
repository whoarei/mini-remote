//! Continue the authenticated, directional Signal record layer after SDP.
//! The native WebRTC endpoint and its UDP socket are exclusively on loopback.
//! No destination address or port is ever read from a forwarded packet.
use super::{next_nonce, AeadBox, Signal};
use anyhow::{anyhow, ensure, Context, Result};
use chacha20poly1305::aead::AeadInPlace;
use std::{
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, Shutdown, TcpStream, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

const AAD: &[u8] = b"mini-remote/relay/datagram/1";
const MAX: usize = 2048; // native/transport.cpp configures a 1200 byte MTU
const TAG: usize = 16;
type Buffer = [u8; 2 + MAX + TAG];

struct Cipher {
    key: AeadBox,
    counter: u64,
}

impl Cipher {
    fn seal<'a>(&mut self, buf: &'a mut Buffer, n: usize) -> Result<&'a [u8]> {
        ensure!((1..=MAX).contains(&n));
        let nonce = next_nonce(&mut self.counter)?;
        let tag = self
            .key
            .encrypt_in_place_detached((&nonce).into(), AAD, &mut buf[2..2 + n])
            .map_err(|_| anyhow!("relay encryption failed"))?;
        buf[..2].copy_from_slice(&(n as u16).to_be_bytes());
        buf[2 + n..2 + n + TAG].copy_from_slice(&tag);
        Ok(&buf[..2 + n + TAG])
    }

    fn read<'a>(&mut self, mut stream: impl Read, buf: &'a mut Buffer) -> Result<&'a [u8]> {
        stream.read_exact(&mut buf[..2])?;
        let n = u16::from_be_bytes([buf[0], buf[1]]) as usize;
        ensure!((1..=MAX).contains(&n), "invalid relay packet size");
        stream.read_exact(&mut buf[2..2 + n + TAG])?;
        let (data, tag) = buf[2..2 + n + TAG].split_at_mut(n);
        let nonce = next_nonce(&mut self.counter)?;
        self.key
            .decrypt_in_place_detached((&nonce).into(), AAD, data, (&*tag).into())
            .map_err(|_| anyhow!("relay packet authentication failed"))?;
        Ok(data)
    }
}

struct Link {
    socket: TcpStream,
    local: UdpSocket,
    closed: AtomicBool,
    invalid: AtomicBool,
}

impl Link {
    fn stop(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let _ = self.socket.shutdown(Shutdown::Both);
        }
    }

    fn send(&self, mut cipher: Cipher) -> Result<()> {
        let mut buf = [0; 2 + MAX + TAG];
        while !self.closed.load(Ordering::Acquire) {
            // Leave one extra byte so oversized datagrams are never truncated
            // to the maximum valid length.
            let n = match self.local.recv(&mut buf[2..2 + MAX + 1]) {
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                    continue
                }
                other => other?,
            };
            (&self.socket).write_all(cipher.seal(&mut buf, n)?)?;
        }
        Ok(())
    }

    fn receive(&self, mut cipher: Cipher) -> Result<()> {
        let mut buf = [0; 2 + MAX + TAG];
        while !self.closed.load(Ordering::Acquire) {
            let data = cipher.read(&self.socket, &mut buf)?;
            ensure!(self.local.send(data)? == data.len());
        }
        Ok(())
    }
}

pub(crate) struct Tunnel {
    link: Arc<Link>,
    workers: Vec<thread::JoinHandle<()>>,
}
impl Tunnel {
    pub fn bind() -> Result<UdpSocket> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        socket.set_write_timeout(Some(Duration::from_secs(1)))?;
        Ok(socket)
    }

    pub fn start(signal: Signal, local: UdpSocket) -> Result<Self> {
        ensure!(signal.relayed && local.peer_addr()?.ip() == Ipv4Addr::LOCALHOST);
        let duplex = signal.duplex.context("missing directional signal keys")?;
        // Transfer ownership, including the counters already advanced by
        // confirmation, identity proofs, optional linking and SDP. Never reset.
        let send = Cipher {
            key: signal.key,
            counter: duplex.send,
        };
        let recv = Cipher {
            key: duplex.other,
            counter: duplex.recv,
        };
        signal
            .socket
            .set_read_timeout(Some(Duration::from_secs(30)))?;
        signal
            .socket
            .set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut tunnel = Self {
            link: Arc::new(Link {
                socket: signal.socket,
                local,
                closed: AtomicBool::new(false),
                invalid: AtomicBool::new(false),
            }),
            workers: Vec::with_capacity(2),
        };
        for (sending, cipher) in [(true, send), (false, recv)] {
            let link = tunnel.link.clone();
            let handle = thread::Builder::new()
                .name("relay-media".into())
                .spawn(move || {
                    let result = if sending {
                        link.send(cipher)
                    } else {
                        link.receive(cipher)
                    };
                    if let Err(error) = result {
                        if !sending && !error.is::<std::io::Error>() {
                            link.invalid.store(true, Ordering::Release);
                        }
                        if !link.closed.load(Ordering::Acquire) {
                            crate::telemetry::failure("relay_closed", &error);
                        }
                    }
                    link.stop();
                })?;
            tunnel.workers.push(handle);
        }
        Ok(tunnel)
    }

    pub fn check(&self) -> Result<()> {
        if self.link.closed.load(Ordering::Acquire) {
            ensure!(
                !self.link.invalid.load(Ordering::Acquire),
                "中继数据完整性验证失败，已终止会话"
            );
            return Err(std::io::Error::new(ErrorKind::ConnectionAborted, "中继连接已断开").into());
        }
        Ok(())
    }
}
impl Drop for Tunnel {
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
    use chacha20poly1305::KeyInit;

    fn cipher(key: u8, counter: u64) -> Cipher {
        Cipher {
            key: AeadBox::new(&[key; 32].into()),
            counter,
        }
    }

    #[test]
    fn records_reject_replay_wrong_direction_tampering_truncation_and_counter_reset() -> Result<()>
    {
        let mut tx = cipher(1, 7);
        let mut rx = cipher(1, 7);
        let mut buf = [0; 2 + MAX + TAG];
        buf[2..7].copy_from_slice(b"mouse");
        let packet = tx.seal(&mut buf, 5)?.to_vec();
        assert!(!packet.windows(5).any(|w| w == b"mouse"));
        assert_eq!(rx.read(&packet[..], &mut buf)?, b"mouse");
        assert!(rx.read(&packet[..], &mut buf).is_err());
        assert!(cipher(2, 7).read(&packet[..], &mut buf).is_err());
        assert!(cipher(1, 0).read(&packet[..], &mut buf).is_err());
        for i in 0..packet.len() {
            let mut modified = packet.clone();
            modified[i] ^= 1;
            assert!(cipher(1, 7).read(&modified[..], &mut buf).is_err());
            assert!(cipher(1, 7).read(&packet[..i], &mut buf).is_err());
        }
        assert!(cipher(1, u64::MAX).seal(&mut buf, 1).is_err());
        assert!(tx.seal(&mut buf, 0).is_err());
        assert!(tx.seal(&mut buf, MAX + 1).is_err());
        Ok(())
    }
    #[test]
    fn records_preserve_packet_boundaries() -> Result<()> {
        let mut input = Vec::new();
        let mut tx = cipher(1, 345);
        let mut rx = cipher(1, 345);
        let mut buf = [0; 2 + MAX + TAG];
        let sizes = [1, MAX, 1200, 85];
        for n in sizes {
            buf[2..2 + n].fill(n as u8);
            input.extend_from_slice(tx.seal(&mut buf, n)?);
        }
        let mut stream = &input[..];
        for n in sizes {
            assert_eq!(rx.read(&mut stream, &mut buf)?, vec![n as u8; n]);
        }
        assert!(stream.is_empty());
        Ok(())
    }
}
