use anyhow::{anyhow, bail, ensure, Context, Result};
use chacha20poly1305::{aead::Aead, ChaCha20Poly1305 as AeadBox, KeyInit};
use hkdf::Hkdf;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::{
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, TcpStream},
    time::{Duration, Instant},
};
const SERVICE: &str = "_miniremote._tcp.local.";
pub fn new_code() -> String {
    format!("{:08}", rand::random_range(0..100_000_000u32))
}
pub fn valid(code: &str) -> bool {
    code.len() == 8 && code.bytes().all(|b| b.is_ascii_digit())
}

pub fn advertise(ip: Ipv4Addr, port: u16, code: &str) -> Result<ServiceDaemon> {
    ensure!(valid(code));
    let md = ServiceDaemon::new()?;
    let label = format!("mini-{}-{:08x}", &code[..2], rand::random::<u32>());
    let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let props = [("index", &code[..2]), ("v", "1"), ("name", hostname.trim())];
    let info = ServiceInfo::new(
        SERVICE,
        &label,
        &format!("{label}.local."),
        IpAddr::V4(ip),
        port,
        &props[..],
    )?;
    md.register(info)?;
    Ok(md)
}
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize)]
pub struct Device {
    pub ip: Ipv4Addr,
    pub index: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

fn parse_device(info: &ServiceInfo, port: u16) -> Vec<Device> {
    let index = info.get_property_val_str("index").unwrap_or_default();
    if info.get_port() != port
        || info.get_property_val_str("v") != Some("1")
        || index.len() != 2
        || !index.bytes().all(|b| b.is_ascii_digit())
    {
        return vec![];
    }
    let name = info
        .get_property_val_str("name")
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
        .map(str::to_owned);
    info.get_addresses()
        .iter()
        .filter_map(|addr| match addr {
            IpAddr::V4(ip) => Some(Device {
                ip: *ip,
                index: index.to_owned(),
                name: name.clone(),
            }),
            _ => None,
        })
        .collect()
}

// Existing hosts may exit without an mDNS goodbye. A new daemon per short
// scan prevents their long-lived cached records from surviving the next scan.
pub fn scan(port: u16, timeout: Duration) -> Result<Vec<Device>> {
    use std::collections::{BTreeMap, BTreeSet};
    let md = ServiceDaemon::new()?;
    let rx = match md.browse(SERVICE) {
        Ok(rx) => rx,
        Err(e) => {
            let _ = md.shutdown();
            return Err(e.into());
        }
    };
    let mut records = BTreeMap::new();
    let begin = Instant::now();
    while let Some(remaining) = timeout.checked_sub(begin.elapsed()) {
        match rx.recv_timeout(remaining) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let devices = parse_device(&info, port);
                if !devices.is_empty() && records.len() < 256 {
                    records.insert(info.get_fullname().to_lowercase(), devices);
                }
            }
            Ok(ServiceEvent::ServiceRemoved(_, name)) => {
                records.remove(&name.to_lowercase());
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = md.shutdown();
    let devices: BTreeSet<_> = records.into_values().flatten().collect();
    Ok(devices.into_iter().filter(|d| local_peer(d.ip)).collect())
}

pub fn discover(code: &str, port: u16) -> Result<Ipv4Addr> {
    ensure!(valid(code));
    let ips: Vec<_> = scan(port, Duration::from_secs(4))?
        .into_iter()
        .filter(|d| d.index == code[..2])
        .map(|d| d.ip)
        .collect();
    ensure!(!ips.is_empty(), "没有发现设备，请检查网络或输入 IP");
    ensure!(ips.len() == 1, "多个设备编号相同，请输入 IP");
    Ok(*ips.first().unwrap())
}
pub fn local_peer(remote: Ipv4Addr) -> bool {
    if !remote.is_private() && !remote.is_link_local() {
        return false;
    }
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .any(|i| {
            if let if_addrs::IfAddr::V4(a) = i.addr {
                let mask = u32::from(a.netmask);
                mask != 0 && u32::from(a.ip) & mask == u32::from(remote) & mask
            } else {
                false
            }
        })
}
pub fn code_timeout(socket: &TcpStream) -> Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(8)))?;
    socket.set_write_timeout(Some(Duration::from_secs(8)))?;
    socket.set_nodelay(true)?;
    Ok(())
}
// AEAD records are limited to the four fixed handshake steps. Each nonce is
// used once per fresh SPAKE2 secret. SDP binds both DTLS fingerprints.
pub struct Signal {
    socket: TcpStream,
    key: AeadBox,
    step: u8,
    server: bool,
}
impl Signal {
    pub fn pair(mut socket: TcpStream, code: &str, server: bool) -> Result<Self> {
        ensure!(valid(code), "需要 8 位配对码");
        code_timeout(&socket)?;
        let pass = Password::new(code.as_bytes());
        let a = Identity::new(b"mini-remote/v1/client");
        let b = Identity::new(b"mini-remote/v1/host");
        let (s, msg) = if server {
            Spake2::<Ed25519Group>::start_b(&pass, &a, &b)
        } else {
            Spake2::<Ed25519Group>::start_a(&pass, &a, &b)
        };
        socket.write_all(&msg)?;
        let mut incoming = vec![0; msg.len()];
        socket.read_exact(&mut incoming)?;
        let shared = s
            .finish(&incoming)
            .map_err(|_| anyhow!("invalid pairing response"))?;
        let mut bytes = [0u8; 40];
        Hkdf::<Sha256>::new(None, &shared)
            .expand(b"mini-remote/signal/v1", &mut bytes)
            .unwrap();
        let key = AeadBox::new_from_slice(&bytes[..32]).unwrap();
        let mut link = Self {
            socket,
            key,
            step: 0,
            server,
        };
        if server {
            ensure!(link.recv()? == "client-v1");
            link.send("host-v1")?;
        } else {
            link.send("client-v1")?;
            ensure!(link.recv()? == "host-v1");
        }
        crate::telemetry::session(format!(
            "{:016x}",
            u64::from_be_bytes(bytes[32..].try_into().unwrap())
        ));
        Ok(link)
    }
    fn nonce(&mut self, sending: bool) -> Result<[u8; 12]> {
        ensure!(
            self.step < 4 && (self.step == 1 || self.step == 2) == (sending == self.server),
            "invalid signal state"
        );
        let mut n = [0; 12];
        n[11] = self.step;
        self.step += 1;
        Ok(n)
    }
    pub fn send(&mut self, msg: &str) -> Result<()> {
        let nonce = self.nonce(true)?;
        let c = self
            .key
            .encrypt((&nonce).into(), msg.as_bytes())
            .map_err(|_| anyhow!("signal encrypt"))?;
        ensure!(c.len() <= 65536);
        self.socket.write_all(&(c.len() as u32).to_be_bytes())?;
        self.socket.write_all(&c)?;
        Ok(())
    }
    pub fn recv(&mut self) -> Result<String> {
        let nonce = self.nonce(false)?;
        let mut len = [0; 4];
        self.socket.read_exact(&mut len).context("pairing closed")?;
        let n = u32::from_be_bytes(len) as usize;
        if !(16..=65536).contains(&n) {
            bail!("signal size")
        }
        let mut data = vec![0; n];
        self.socket.read_exact(&mut data)?;
        let text = self
            .key
            .decrypt((&nonce).into(), data.as_slice())
            .map_err(|_| anyhow!("pairing failed"))?;
        Ok(String::from_utf8(text)?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pairing() {
        for ok in [true, false] {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let server = std::thread::spawn(move || -> Result<()> {
                let mut s = Signal::pair(l.accept()?.0, "00420123", true)?;
                s.send("offer")?;
                ensure!(s.recv()? == "answer");
                ensure!(s.send("replay").is_err());
                Ok(())
            });
            let c = Signal::pair(
                TcpStream::connect(addr).unwrap(),
                if ok { "00420123" } else { "00420124" },
                false,
            );
            assert_eq!(c.is_ok(), ok);
            if let Ok(mut c) = c {
                assert_eq!(c.recv().unwrap(), "offer");
                c.send("answer").unwrap();
            }
            assert_eq!(server.join().unwrap().is_ok(), ok);
        }
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;
    #[test]
    fn discovery_exposes_only_valid_protocol_addresses_and_public_index() {
        for (idx, ver, port, accept) in [
            ("02", "1", 47321, true),
            ("02", "2", 47321, false),
            ("02", "1", 443, false),
            ("ab", "1", 47321, false),
            ("02123456", "1", 47321, false),
        ] {
            let props = [("index", idx), ("v", ver), ("untrusted", "<script>")];
            let info = ServiceInfo::new(
                SERVICE,
                "demo",
                "demo.local.",
                "192.168.1.42",
                port,
                &props[..],
            )
            .unwrap();
            let devices = parse_device(&info, 47321);
            if accept {
                assert_eq!(
                    serde_json::to_value(devices).unwrap(),
                    serde_json::json!([{"ip":"192.168.1.42","index":"02"}])
                );
            } else {
                assert!(devices.is_empty());
            }
        }
    }
    #[test]
    fn codes_preserve_leading_zeroes_and_reject_separators() {
        assert!(valid("00102345"));
        for bad in [
            "12345",
            "abcdef42",
            "20-110022",
            "123456789",
            "1234567\n",
            "１２３４５６７８",
        ] {
            assert!(!valid(bad));
        }
        for _ in 0..100 {
            assert!(valid(&new_code()));
        }
    }
}
