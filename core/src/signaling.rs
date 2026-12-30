use anyhow::{anyhow, bail, ensure, Context, Result};
use chacha20poly1305::{aead::Aead, ChaCha20Poly1305 as AeadBox, KeyInit};
use hkdf::Hkdf;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use sha2::Sha256;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, TcpStream},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
const SERVICE: &str = "_miniremote._tcp.local.";
pub mod direct;
#[cfg(any(windows, target_os = "linux"))]
pub(crate) mod files;
pub(crate) mod tunnel;
pub struct Discovery {
    daemon: ServiceDaemon,
    label: String,
    addresses: Vec<IpAddr>,
    port: u16,
    props: HashMap<String, String>,
}
impl Discovery {
    // Update the advertised name without restarting the listener.
    // The UI and listener run in separate processes.
    pub fn update_name(&mut self, name: &str) -> Result<()> {
        if self.props.get("name").is_some_and(|old| old == name) {
            return Ok(());
        }
        let mut props = self.props.clone();
        props.insert("name".into(), name.into());
        let info = ServiceInfo::new(
            SERVICE,
            &self.label,
            &format!("{}.local.", self.label),
            &self.addresses[..],
            self.port,
            props.clone(),
        )?;
        self.daemon.register(info)?;
        self.props = props;
        Ok(())
    }
}
impl Drop for Discovery {
    fn drop(&mut self) {
        // Commands are processed in order. Send the goodbye before stopping.
        let _ = self.daemon.unregister(&format!("{}.{SERVICE}", self.label));
        let _ = self.daemon.shutdown();
    }
}

// Owned by the UI, independent of any control listener or session.
pub struct Presence {
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Presence {
    pub fn start() -> std::io::Result<Self> {
        let (stop, rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("presence".into())
            .spawn(move || {
                let mut published: Option<Discovery> = None;
                loop {
                    let local = crate::desktop::local();
                    let addresses: Vec<_> = local.addresses.into_iter().map(IpAddr::V4).collect();
                    if published.as_ref().is_some_and(|s| s.addresses != addresses) {
                        published = None;
                    }
                    if let Some(service) = &mut published {
                        let _ = service.update_name(&local.name);
                    } else if !addresses.is_empty() {
                        published = Announcement::idle(&local.name).publish(&addresses, 0).ok();
                    }
                    if !matches!(
                        rx.recv_timeout(Duration::from_secs(5)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}
impl Drop for Presence {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

// Only these public TXT properties are shared by multicast and TCP queries.
// Keep them available even when the local mDNS daemon cannot start.
pub struct Announcement(HashMap<String, String>);
impl Announcement {
    pub fn access(id: &str, password: bool, trusted: bool, enroll: bool) -> Self {
        Self::new(
            &crate::desktop::local().name,
            &[
                ("v", "2"),
                ("id", id),
                ("password", if password { "1" } else { "0" }),
                ("names", "utf8"),
                ("enroll", if password && enroll { "2" } else { "0" }),
                ("trusted", if trusted { "1" } else { "0" }),
                // A saved controller can check its own status even if the last
                // usable grant was removed. Never publish the individual grants.
                ("trust_status", "1"),
            ],
        )
    }
    // A restricted listener cannot report the state of desktop grants.
    // Do not steer a previously bound controller to an unavailable login.
    pub fn without_trust_status(mut self) -> Self {
        self.0.remove("trust_status");
        self
    }

    fn idle(name: &str) -> Self {
        Self::new(name, &[("v", "3")])
    }
    fn new(name: &str, fields: &[(&str, &str)]) -> Self {
        Self(
            fields
                .iter()
                .copied()
                .chain([("os", std::env::consts::OS), ("name", name), ("probe", "1")])
                .chain(crate::identity::current().ok().map(|_| ("identity", "1")))
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }
    pub fn rename(&mut self, name: &str) {
        self.0.insert("name".into(), name.into());
    }
    pub fn publish(&self, addresses: &[IpAddr], port: u16) -> Result<Discovery> {
        let mut props = self.0.clone();
        let name = props.remove("name").context("missing public name")?;
        let mut service = Discovery {
            daemon: ServiceDaemon::new()?,
            label: format!("mini-{:016x}", rand::random::<u64>()),
            addresses: addresses.to_vec(),
            port,
            props,
        };
        service.update_name(&name)?;
        Ok(service)
    }
}
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize)]
pub struct Device {
    #[serde(skip)]
    pub probe: bool,
    // Determined locally. None means a legacy peer or no probe result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_reachable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control_reachable: Option<bool>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub identity: bool,
    // Set only by the local desktop after discovery. Never parse an expected ID from TXT.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    pub ip: Ipv4Addr,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub idle: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub enroll_v2: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub utf8_name: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub password: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub trusted: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub trust_status: bool,
    // Local metadata only. A peer cannot set this flag via TXT.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub trust_paused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
}

fn parse_device(info: &ServiceInfo, port: u16) -> Vec<Device> {
    let idle = info.get_property_val_str("v") == Some("3");
    if info.get_port() != if idle { 0 } else { port } {
        return vec![];
    }
    let password = info.get_property_val_str("password") == Some("1");
    let trusted = info.get_property_val_str("trusted") == Some("1");
    let id = info
        .get_property_val_str("id")
        .filter(|s| crate::access::valid_key(s));
    let id = match info.get_property_val_str("v") {
        Some("3")
            if ["id", "password", "trusted", "trust_status", "enroll"]
                .iter()
                .all(|k| info.get_property(k).is_none()) =>
        {
            None
        }
        Some("2") if id.is_some() && (password || trusted) => id.map(str::to_owned),
        _ => return vec![],
    };
    let name = info
        .get_property_val_str("name")
        .filter(|s| crate::device_name::valid_peer(s))
        .map(str::to_owned);
    info.get_addresses()
        .iter()
        .filter_map(|addr| match addr {
            IpAddr::V4(ip) => Some(Device {
                probe: info.get_property_val_str("probe") == Some("1"),
                chat_reachable: None,
                control_reachable: None,
                expected: None,
                identity: info.get_property_val_str("identity") == Some("1"),
                ip: *ip,
                idle,
                utf8_name: !idle && info.get_property_val_str("names") == Some("utf8"),
                enroll_v2: info.get_property_val_str("enroll") == Some("2") && password,
                id: id.clone(),
                password,
                trusted,
                trust_status: id.is_some()
                    && info.get_property_val_str("trust_status") == Some("1"),
                trust_paused: false,
                name: name.clone(),
                os: info
                    .get_property_val_str("os")
                    .filter(|os| matches!(*os, "windows" | "linux" | "android"))
                    .map(str::to_owned),
            }),
            _ => None,
        })
        .collect()
}

// Existing hosts may exit without an mDNS goodbye. A new daemon per short
// scan prevents their long-lived cached records from surviving the next scan.
pub fn scan(port: u16, timeout: Duration) -> Result<Vec<Device>> {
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
    Ok(merge_devices(records.into_values(), local_peer))
}

// A presence record may span multiple network adapters. Prefer an actual
// access record on any of its addresses, regardless of arrival order.
fn merge_devices(
    records: impl Iterator<Item = Vec<Device>>,
    eligible: impl Fn(Ipv4Addr) -> bool,
) -> Vec<Device> {
    let mut active = BTreeSet::new();
    let mut idle = Vec::new();
    for mut group in records {
        group.retain(|d| eligible(d.ip));
        if group.first().is_some_and(|d| d.idle) {
            group.sort();
            idle.push(group);
        } else {
            active.extend(group);
        }
    }
    let mut seen: BTreeSet<_> = active.iter().map(|d| d.ip).collect();
    for group in idle {
        if !group.iter().any(|d| seen.contains(&d.ip)) {
            seen.extend(group.iter().map(|d| d.ip));
            active.insert(group.into_iter().next().unwrap());
        }
    }
    active.into_iter().collect()
}

/// An individual network endpoint. The OS chooses the route, including VPNs.
/// Address class is not an authorization decision.
pub fn is_device_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_unspecified() && !ip.is_loopback() && !ip.is_multicast() && !ip.is_broadcast()
}

pub fn local_peer(remote: Ipv4Addr) -> bool {
    if !is_device_ipv4(remote) {
        return false;
    }
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .any(|i| {
            if let if_addrs::IfAddr::V4(a) = i.addr {
                let mask = u32::from(a.netmask);
                mask != 0
                    && is_device_ipv4(a.ip)
                    && u32::from(a.ip) & mask == u32::from(remote) & mask
            } else {
                false
            }
        })
}
pub fn handshake_timeout(socket: &TcpStream) -> Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(8)))?;
    socket.set_write_timeout(Some(Duration::from_secs(8)))?;
    socket.set_nodelay(true)?;
    Ok(())
}
/// The preface selects the extension only. The method and relationship
/// are bound into both HKDF and the signed transcript.
pub struct Proof {
    pub context: Vec<u8>,
    pub expected: String,
}
impl Proof {
    pub fn control(tag: u8, expected: &str) -> Self {
        Self {
            context: [b"control/1/".as_slice(), &[tag]].concat(),
            expected: expected.into(),
        }
    }
    pub fn trusted(tag: u8, host: &str, controller: &str, expected: &str) -> Result<Self> {
        let mut proof = Self::control(tag, expected);
        proof.context.extend(hex::decode(host)?);
        proof.context.extend(hex::decode(controller)?);
        Ok(proof)
    }
}
struct Duplex {
    send: u64,
    recv: u64,
    other: AeadBox,
}
// Legacy fixed record order: two confirmations, optional enrollment request/reply,
// then the two SDP records. Each step uses a unique nonce per fresh key.
pub struct Signal {
    pub(crate) relayed: bool,
    pub(crate) view_only: bool,
    pub screen: Option<crate::Display>,
    pub modern: bool,
    socket: TcpStream,
    key: AeadBox,
    duplex: Option<Duplex>,
    peer: Option<crate::identity::Peer>,
    step: u8,
    enrollment: bool,
    server: bool,
}
impl Signal {
    /// Selected only by local relay admission. A network preface or SDP
    /// attribute can never switch an ordinary connection to this transport.
    pub fn via_relay(mut self) -> Result<Self> {
        ensure!(
            self.modern
                && self.duplex.is_some()
                && self.peer.is_some()
                && !self.enrollment
                && !self.view_only
                && !self.relayed,
            "中继连接必须通过设备身份验证"
        );
        self.relayed = true;
        Ok(self)
    }

    pub fn is_relayed(&self) -> bool {
        self.relayed
    }

    /// The accepted socket selects the media interface, never the peer or UI.
    pub fn local_ipv4(&self) -> Result<Ipv4Addr> {
        let IpAddr::V4(ip) = self.socket.local_addr()?.ip() else {
            anyhow::bail!("IPv4 required")
        };
        Ok(ip)
    }
    /// Interrupt a blocked SDP exchange from the local session controls.
    pub fn interrupt_handle(&self) -> std::io::Result<TcpStream> {
        self.socket.try_clone()
    }
    pub(crate) fn confirm_for(
        socket: TcpStream,
        shared: &[u8],
        server: bool,
        enrollment: bool,
        proof: Option<Proof>,
    ) -> Result<Self> {
        let mut bytes = [0u8; 40];
        let mut channel = [0u8; 32];
        let (key, duplex) = if let Some(spec) = &proof {
            let hk = Hkdf::<Sha256>::new(Some(b"mini-remote/signal/identity/1"), shared);
            let derive = |label: &[u8], out: &mut [u8]| {
                hk.expand_multi_info(&[label, &spec.context], out)
                    .map_err(|_| anyhow!("identity KDF"))
            };
            derive(b"binding/", &mut channel)?;
            derive(b"telemetry/", &mut bytes[32..])?;
            let mut a = [0; 32];
            let mut b = [0; 32];
            derive(b"client/", &mut a)?;
            derive(b"host/", &mut b)?;
            if server {
                std::mem::swap(&mut a, &mut b);
            }
            (
                AeadBox::new(&a.into()),
                Some(Duplex {
                    send: 0,
                    recv: 0,
                    other: AeadBox::new(&b.into()),
                }),
            )
        } else {
            Hkdf::<Sha256>::new(None, shared)
                .expand(b"mini-remote/signal/v1", &mut bytes)
                .unwrap();
            (AeadBox::new_from_slice(&bytes[..32]).unwrap(), None)
        };
        let mut link = Self {
            relayed: false,
            view_only: false,
            screen: None,
            modern: true,
            socket,
            key,
            duplex,
            peer: None,
            step: 0,
            enrollment,
            server,
        };
        if server {
            link.modern = match link.recv()?.as_str() {
                "client-v1" => false,
                "client-v2" => true,
                _ => bail!("unknown client version"),
            };
            link.send(if link.modern { "host-v2" } else { "host-v1" })?;
        } else {
            link.send("client-v2")?;
            ensure!(link.recv()? == "host-v2", "请升级被控端至 0.5.0");
        }
        if let Some(proof) = proof {
            let peer = crate::identity::authenticate(
                !server,
                &channel,
                &proof.context,
                &proof.expected,
                |msg| {
                    link.send(&hex::encode(msg))?;
                    Ok(hex::decode(link.receive(4096)?)?)
                },
            )?;
            let _ = crate::storage::seen(&peer.id);
            link.peer = Some(peer);
        }
        crate::telemetry::session(format!(
            "{:016x}",
            u64::from_be_bytes(bytes[32..].try_into().unwrap())
        ));
        if !server {
            link.socket
                .set_read_timeout(Some(Duration::from_secs(65)))?;
        }
        Ok(link)
    }
    fn nonce(&mut self, sending: bool) -> Result<[u8; 12]> {
        if let Some(d) = self.duplex.as_mut() {
            let counter = if sending { &mut d.send } else { &mut d.recv };
            return next_nonce(counter);
        }
        let order: &[bool] = if self.enrollment {
            &[false, true, false, true, true, false]
        } else {
            &[false, true, true, false]
        };
        ensure!(
            order.get(self.step as usize) == Some(&(sending == self.server)),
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
    pub fn identity(&self) -> Option<(String, bool)> {
        self.peer.as_ref().map(|p| (p.id.clone(), p.verified))
    }
    /// Called after desktop approval and successful binding persistence.
    /// No writes during locked sessions or short-lived retry authentication.
    pub fn bind_identity(&mut self, host: &str, client: &str, may_link: bool) -> Result<()> {
        self.bind_identity_using(host, client, may_link, crate::identity::link)
    }

    #[cfg(windows)]
    pub fn bind_desktop_identity(
        &mut self,
        host: &str,
        client: &str,
        mut persist: impl FnMut(&str, bool) -> Result<()>,
    ) -> Result<()> {
        ensure!(self.server);
        self.bind_identity_using(host, client, true, |peer, _, commit| {
            persist(&peer.id, commit)
        })
    }

    fn bind_identity_using(
        &mut self,
        host: &str,
        client: &str,
        may_link: bool,
        mut persist: impl FnMut(&crate::identity::Peer, &str, bool) -> Result<()>,
    ) -> Result<()> {
        let Some(peer) = self.peer.clone() else {
            return Ok(());
        };
        let relation = crate::identity::relation(host, client, self.server)?;
        let context = format!("{host}/{client}/{}", hex::encode(peer.binding));
        let ready = format!("ready/{context}");
        if self.server {
            if !may_link {
                self.send("transient")?;
                return Ok(());
            }
            persist(&peer, &relation, false)?;
            self.send(&ready)?;
            ensure!(self.receive(4096)? == ready);
        } else {
            let status = self.receive(4096)?;
            if status == "transient" {
                return Ok(());
            }
            ensure!(status == ready && may_link);
            persist(&peer, &relation, false)?;
            self.send(&ready)?;
        }
        persist(&peer, &relation, true)?;
        if !self.server {
            let _ = crate::storage::inherit_profile(host, &peer.id);
        }
        self.send("linked")?;
        ensure!(self.receive(4096)? == "linked");
        self.peer.as_mut().unwrap().verified = true;
        Ok(())
    }
    pub fn recv(&mut self) -> Result<String> {
        self.receive(65536)
    }
    fn receive(&mut self, limit: usize) -> Result<String> {
        let nonce = self.nonce(false)?;
        let mut len = [0; 4];
        self.socket
            .read_exact(&mut len)
            .context("signaling closed")?;
        let n = u32::from_be_bytes(len) as usize;
        if !(16..=limit).contains(&n) {
            bail!("signal size")
        }
        let mut data = vec![0; n];
        self.socket.read_exact(&mut data)?;
        let text = self
            .duplex
            .as_ref()
            .map_or(&self.key, |d| &d.other)
            .decrypt((&nonce).into(), data.as_slice())
            .map_err(|_| anyhow!("signaling failed"))?;
        Ok(String::from_utf8(text)?)
    }
}
fn next_nonce(counter: &mut u64) -> Result<[u8; 12]> {
    let mut nonce = [0; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    *counter = counter.checked_add(1).context("signal limit")?;
    Ok(nonce)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn devices(ips: &str, port: u16, fields: &[(&str, &str)]) -> Vec<Device> {
        let info = ServiceInfo::new(SERVICE, "demo", "demo.local.", ips, port, fields).unwrap();
        parse_device(&info, 47321)
    }

    #[test]
    fn discovery_accepts_public_names_in_every_mode_and_ignores_unsafe_labels() {
        let ip = "192.168.1.42";
        let id = "ab".repeat(32);
        for (port, mut fields) in [
            (0, vec![("v", "3")]),
            (47321, vec![("v", "2"), ("id", &id[..]), ("trusted", "1")]),
        ] {
            fields.push(("name", "好奇的水獭 3"));
            assert_eq!(
                devices(ip, port, &fields)[0].name.as_deref(),
                Some("好奇的水獭 3")
            );
            fields.pop();
            fields.push(("name", "伪造\n控制"));
            assert!(devices(ip, port, &fields)[0].name.is_none());
        }
    }

    #[test]
    fn presence_has_no_connection_parameters() {
        let capable = devices(
            "192.168.1.42",
            0,
            &[("v", "3"), ("identity", "1"), ("expected", "spoof")],
        );
        assert!(capable[0].identity && capable[0].expected.is_none());
        let ip = "192.168.1.42";
        let idle = devices(ip, 0, &[("v", "3"), ("name", "office"), ("os", "windows")]);
        assert_eq!(
            serde_json::to_value(idle).unwrap(),
            serde_json::json!([
                {"idle":true, "ip":ip, "name":"office", "os":"windows"}
            ])
        );
        assert!(devices(ip, 47321, &[("v", "3")]).is_empty());
        for field in ["id", "password", "trusted", "trust_status", "enroll"] {
            assert!(devices(ip, 0, &[("v", "3"), (field, "01")]).is_empty());
        }
    }

    #[test]
    fn discovery_can_offer_a_check_but_cannot_supply_a_trust_decision() {
        let id = "ab".repeat(32);
        for trusted in ["0", "1"] {
            let rows = devices(
                "192.168.1.42",
                47321,
                &[
                    ("v", "2"),
                    ("id", &id),
                    ("password", "1"),
                    ("trusted", trusted),
                    ("trust_status", "1"),
                    ("trust_paused", "1"),
                    ("saved", "1"),
                ],
            );
            assert!(rows[0].trust_status);
            assert!(!rows[0].trust_paused);
        }
    }

    #[test]
    fn enrollment_requires_a_matching_advertised_method() {
        let ip = "192.168.1.42";
        let id = "ab".repeat(32);
        let access = [("v", "2"), ("id", id.as_str()), ("password", "1")];
        assert!(!devices(ip, 47321, &access)[0].enroll_v2);
        let mut extended = access.to_vec();
        extended.push(("enroll", "2"));
        assert!(devices(ip, 47321, &extended)[0].enroll_v2);
        assert!(!devices(ip, 47321, &extended)[0].utf8_name);
        extended.push(("names", "utf8"));
        assert!(devices(ip, 47321, &extended)[0].utf8_name);
    }

    #[test]
    fn control_records_take_priority_across_interfaces() {
        let idle = devices("192.168.1.42,192.168.1.43", 0, &[("v", "3")]);
        let other = devices("192.168.1.44", 0, &[("v", "3")]);
        let control = devices(
            "192.168.1.43",
            47321,
            &[("v", "2"), ("id", &"ab".repeat(32)), ("password", "1")],
        );
        let merge = |groups: Vec<Vec<Device>>| merge_devices(groups.into_iter(), |_| true);
        assert_eq!(merge(vec![idle.clone(), control.clone()]), control);
        assert_eq!(merge(vec![control.clone(), idle.clone()]), control);
        let result = merge(vec![idle.clone(), idle, other]);
        assert_eq!(result.len(), 2);
        assert!(result.iter().all(|d| d.idle));
    }

    #[test]
    #[ignore = "requires a private LAN with multicast and no local control listener"]
    fn live_presence_is_discoverable_without_a_listener() {
        let addresses = crate::desktop::local().addresses;
        let _presence = Presence::start().unwrap();
        let found = scan(47321, Duration::from_secs(3)).unwrap();
        let ours: Vec<_> = found.iter().filter(|d| addresses.contains(&d.ip)).collect();
        assert!(!ours.is_empty() && ours.iter().all(|d| d.idle));
        for ip in &addresses {
            assert!(
                TcpStream::connect_timeout(&(*ip, 47321).into(), Duration::from_millis(400))
                    .is_err()
            );
        }
        assert!(crate::desktop::nearby()
            .unwrap()
            .iter()
            .all(|d| !addresses.contains(&d.ip)));
    }

    #[test]
    fn access_discovery_requires_an_identity_and_a_login_method() {
        let id = "ab".repeat(32);
        for (identity, pass, trust, ok) in [
            (id.as_str(), "1", "0", true),
            (id.as_str(), "0", "1", true),
            (id.as_str(), "0", "0", false),
            ("../file", "1", "0", false),
        ] {
            let props = [
                ("v", "2"),
                ("os", "linux"),
                ("id", identity),
                ("password", pass),
                ("trusted", trust),
            ];
            let info = ServiceInfo::new(
                SERVICE,
                "demo",
                "demo.local.",
                "192.168.1.42",
                47321,
                &props[..],
            )
            .unwrap();
            let devices = parse_device(&info, 47321);
            assert_eq!(devices.len(), usize::from(ok));
            if ok {
                assert_eq!(devices[0].id.as_deref(), Some(identity));
                assert_eq!(devices[0].os.as_deref(), Some("linux"));
            }
        }
    }
}
