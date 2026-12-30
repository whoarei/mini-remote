//! Short, unauthenticated availability queries. Only the public discovery
//! fields cross this connection. Never use a reply as proof of identity.
use super::{is_device_ipv4, local_peer, parse_device, Announcement, Device, ServiceInfo, SERVICE};
use anyhow::{ensure, Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream, UdpSocket},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

pub const QUERY: u8 = b'?';
pub(super) const CONTROL: u16 = 47321;
const CHAT: u16 = crate::chat::PORT;
const LIMIT: usize = 1024;
const TIMEOUT: Duration = Duration::from_millis(600);
const FILE: &str = "direct-peers";

fn parse(value: &str) -> Result<BTreeSet<Ipv4Addr>> {
    let mut peers = BTreeSet::new();
    for token in value.split(|c: char| c.is_whitespace() || matches!(c, ',' | '，')) {
        if token.is_empty() {
            continue;
        }
        let ip: Ipv4Addr = token
            .parse()
            .context("请填写单个 IPv4 地址，多个地址用逗号分隔")?;
        ensure!(is_device_ipv4(ip), "请填写对方设备的 IPv4 单播地址");
        peers.insert(ip);
        ensure!(peers.len() <= 16, "最多添加 16 个直连地址");
    }
    Ok(peers)
}

pub fn configured() -> Result<BTreeSet<Ipv4Addr>> {
    let path = crate::desktop::config_dir()?.join(FILE);
    if !path.try_exists()? {
        return Ok(BTreeSet::new());
    }
    ensure!(path.symlink_metadata()?.is_file() && path.metadata()?.len() <= LIMIT as u64);
    parse(&fs::read_to_string(path)?)
}

pub(crate) fn additions(value: &str) -> Result<BTreeSet<Ipv4Addr>> {
    let peers = parse(value)?;
    ensure!(!peers.is_empty(), "请输入对方的 IPv4 地址");
    let local = crate::desktop::local();
    ensure!(
        !local.addresses.iter().any(|ip| peers.contains(ip)),
        "请填写对方的地址，不能添加本机"
    );
    ensure!(
        configured()?.union(&peers).count() <= 16,
        "最多添加 16 个直连地址"
    );
    Ok(peers)
}

// Replies and the editor can run in different processes. Re-read while
// holding the file lock so a delayed approval cannot undo another edit.
fn change(edit: impl FnOnce(&mut BTreeSet<Ipv4Addr>)) -> Result<()> {
    let dir = crate::desktop::config_dir()?;
    crate::storage::private_dir(&dir)?;
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let lock = options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("direct-peers.lock"))?;
    crate::storage::lock_exclusive(&lock)?;
    let mut peers = configured()?;
    edit(&mut peers);
    ensure!(peers.len() <= 16, "最多添加 16 个直连地址");
    let lines = peers
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    crate::storage::atomic(&dir.join(FILE), lines.as_bytes(), true)
        .context("无法保存直连地址，请检查配置目录权限")
}

pub(crate) fn remember(ip: Ipv4Addr) -> Result<()> {
    ensure!(
        is_device_ipv4(ip) && !crate::desktop::local().addresses.contains(&ip),
        "请填写其他设备的 IPv4 地址"
    );
    change(|peers| {
        peers.insert(ip);
    })
}

pub fn remove(ip: Ipv4Addr) -> Result<()> {
    change(|peers| {
        peers.remove(&ip);
    })
}

pub fn save(value: &str) -> Result<()> {
    let peers = parse(value)?;
    ensure!(
        !crate::desktop::local()
            .addresses
            .iter()
            .any(|ip| peers.contains(ip)),
        "不能添加本机"
    );
    change(|current| *current = peers)
}

// Chat, IP-only requests and invitations still require a local or saved peer.
pub fn allowed(ip: Ipv4Addr) -> bool {
    local_peer(ip) || configured().is_ok_and(|set| set.contains(&ip))
}

/// Password and existing-grant control have their own authentication. This
/// scope never authorizes chat, an IP-only request, or a screen invitation.
#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct ControlScope(pub Option<BTreeSet<Ipv4Addr>>);

impl ControlScope {
    pub fn snapshot(restricted: bool) -> Result<Self> {
        Ok(Self(if restricted {
            Some(configured()?)
        } else {
            None
        }))
    }
    pub fn validate(&self) -> Result<()> {
        if let Some(set) = &self.0 {
            ensure!(set.len() <= 16 && set.iter().copied().all(is_device_ipv4));
        }
        Ok(())
    }
    pub fn allows(&self, ip: Ipv4Addr) -> bool {
        is_device_ipv4(ip)
            && self
                .0
                .as_ref()
                .is_none_or(|peers| peers.contains(&ip) || local_peer(ip))
    }
}

pub fn needs_setup(ip: Ipv4Addr) -> bool {
    is_device_ipv4(ip) && !allowed(ip)
}

#[derive(serde::Serialize)]
pub struct Status {
    ip: Ipv4Addr,
    local: bool,
    source: Option<Ipv4Addr>,
    device: Option<Device>,
}

// Ask the OS which local address the other desktop will see. This doesn't
// transmit a datagram. Never use an address supplied in the peer response.
fn source_address(ip: Ipv4Addr) -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((ip, CHAT)).ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(source) if is_device_ipv4(source) => Some(source),
        _ => None,
    }
}

/// Check only saved addresses, including entries that didn't answer. The
/// dialog can provide feedback without waiting on multicast discovery.
pub fn status() -> Result<Vec<Status>> {
    let addresses = crate::desktop::local().addresses;
    let saved = configured()?;
    let direct = saved
        .iter()
        .copied()
        .filter(|ip| !addresses.contains(ip))
        .collect();
    let mut found = verify(Vec::new(), &direct);
    let _ = crate::identity::hints(&mut found);
    Ok(saved
        .into_iter()
        .map(|ip| Status {
            ip,
            local: addresses.contains(&ip),
            source: if addresses.contains(&ip) {
                None
            } else {
                source_address(ip)
            },
            device: found.iter().find(|d| d.ip == ip).cloned(),
        })
        .collect())
}

impl Announcement {
    pub fn answer(&self, mut socket: &TcpStream) -> Result<()> {
        socket.set_write_timeout(Some(TIMEOUT))?;
        let bytes = serde_json::to_vec(&self.0)?;
        ensure!(bytes.len() <= LIMIT);
        let mut frame = b"MRP1".to_vec();
        frame.extend((bytes.len() as u16).to_be_bytes());
        frame.extend(bytes);
        socket.write_all(&frame)?;
        Ok(())
    }
}

// First byte of a real chat handshake or ticket confirmation is always
// zero. Leave it in the socket for the original handshake.
pub fn take_query(mut socket: &TcpStream) -> Result<bool> {
    socket.set_read_timeout(Some(Duration::from_secs(8)))?;
    let mut b = [0];
    ensure!(socket.peek(&mut b)? == 1);
    if b[0] != QUERY {
        return Ok(false);
    }
    socket.read_exact(&mut b)?;
    Ok(true)
}

pub(crate) fn answer_chat(socket: &TcpStream) -> Result<()> {
    Announcement::idle(&crate::desktop::local().name).answer(socket)
}

fn read_until(mut socket: &TcpStream, mut buf: &mut [u8], end: Instant) -> Result<()> {
    while !buf.is_empty() {
        socket.set_read_timeout(Some(end.saturating_duration_since(Instant::now())))?;
        let n = socket.read(buf)?;
        ensure!(n > 0);
        buf = &mut buf[n..];
    }
    Ok(())
}

/// A readiness hint only. The caller still performs the full bound login.
pub fn desktop_ready(ip: Ipv4Addr, id: &str) -> bool {
    is_device_ipv4(ip)
        && query(ip, CONTROL, Instant::now() + TIMEOUT).is_ok_and(|d| bound_desktop(&d, id))
}

/// A single address was explicitly selected for a trusted login. Only a
/// reachable control endpoint with an existing local binding can skip the
/// multicast scan. The viewer still reopens the binding and authenticates.
pub fn trusted_login_hint(ip: Ipv4Addr) -> Option<Device> {
    if !is_device_ipv4(ip) || !allowed(ip) || crate::desktop::local().addresses.contains(&ip) {
        return None;
    }
    let mut device = query(ip, CONTROL, Instant::now() + TIMEOUT).ok()?;
    let binding = crate::storage::binding::Binding::load(device.id.as_deref()?).ok()?;
    if binding.paused || !bound_desktop(&device, &binding.id) {
        return None;
    }
    crate::identity::hints(std::slice::from_mut(&mut device)).ok()?;
    device.control_reachable = Some(true);
    Some(device)
}

/// A manually entered address may have no discovery row. Use the advertised
/// capability to request a proof, never as the identity itself.
pub fn supports_identity(ip: Ipv4Addr) -> bool {
    is_device_ipv4(ip)
        && !crate::desktop::local().addresses.contains(&ip)
        && query(ip, CONTROL, Instant::now() + TIMEOUT).is_ok_and(|d| d.identity)
}

fn bound_desktop(d: &Device, id: &str) -> bool {
    d.id.as_deref() == Some(id) && d.trusted && d.trust_status
}

fn query(ip: Ipv4Addr, port: u16, end: Instant) -> Result<Device> {
    let mut socket = TcpStream::connect_timeout(
        &(ip, port).into(),
        end.saturating_duration_since(Instant::now()),
    )?;
    socket.set_write_timeout(Some(end.saturating_duration_since(Instant::now())))?;
    socket.write_all(&[QUERY])?;
    // Close our write half first so repeated queries don't leave the
    // listener port in TIME_WAIT when a user switches host modes.
    socket.shutdown(std::net::Shutdown::Write)?;
    let mut header = [0; 6];
    read_until(&socket, &mut header, end)?;
    ensure!(&header[..4] == b"MRP1");
    let n = u16::from_be_bytes([header[4], header[5]]) as usize;
    ensure!((1..=LIMIT).contains(&n));
    let mut bytes = vec![0; n];
    read_until(&socket, &mut bytes, end)?;
    decode(ip, port, &bytes)
}

fn decode(ip: Ipv4Addr, port: u16, bytes: &[u8]) -> Result<Device> {
    let props: HashMap<String, String> = serde_json::from_slice(bytes)?;
    ensure!(props.iter().all(|(k, v)| k.len() + v.len() < 255));
    // The peer cannot supply addresses, ports, local flags or a pinned ID.
    let info = ServiceInfo::new(
        SERVICE,
        "peer",
        "peer.local.",
        std::net::IpAddr::V4(ip),
        if port == CHAT { 0 } else { CONTROL },
        props,
    )?;
    let device = parse_device(&info, CONTROL)
        .pop()
        .context("invalid discovery reply")?;
    ensure!(device.probe && device.idle == (port == CHAT));
    Ok(device)
}

fn candidates(
    mut saved: BTreeSet<Ipv4Addr>,
    local: &[Ipv4Addr],
    hints: &[Ipv4Addr],
    on_lan: impl Fn(Ipv4Addr) -> bool,
) -> BTreeSet<Ipv4Addr> {
    // System discovery is an untrusted source. Keep the explicit peer list separate.
    for &ip in hints.iter().take(16) {
        if is_device_ipv4(ip) && on_lan(ip) {
            saved.insert(ip);
        }
    }
    saved.retain(|ip| !local.contains(ip));
    saved
}

pub(crate) fn peers(timeout: Duration, hints: &[Ipv4Addr]) -> Result<Vec<Device>> {
    let multicast = super::scan(CONTROL, timeout)
        .inspect_err(|e| crate::telemetry::failure("discovery_failed", e));
    let addresses = crate::desktop::local().addresses;
    let direct = candidates(
        configured().unwrap_or_default(),
        &addresses,
        hints,
        local_peer,
    );
    let mut devices = match multicast {
        Ok(devices) => devices,
        Err(e) if direct.is_empty() => return Err(e),
        Err(_) => Vec::new(),
    };
    devices.retain(|d| !addresses.contains(&d.ip));
    Ok(verify(devices, &direct))
}

fn verify(devices: Vec<Device>, direct: &BTreeSet<Ipv4Addr>) -> Vec<Device> {
    verify_with(devices, direct, query)
}

fn verify_with(
    devices: Vec<Device>,
    direct: &BTreeSet<Ipv4Addr>,
    probe: impl Fn(Ipv4Addr, u16, Instant) -> Result<Device> + Sync,
) -> Vec<Device> {
    let mut groups = BTreeMap::<_, Vec<Device>>::new();
    for d in devices {
        groups.entry(d.ip).or_default().push(d);
    }
    for ip in direct {
        groups.entry(*ip).or_default();
    }
    // Query ports independently in the same bounded pool. A slow chat
    // responder must not consume the control probe's time on a VPN.
    let mut jobs = Vec::new();
    for (&ip, rows) in &groups {
        if rows.iter().any(|d| !d.probe) {
            continue;
        }
        jobs.push((ip, CHAT));
        if direct.contains(&ip) || rows.iter().any(|d| !d.idle) {
            jobs.push((ip, CONTROL));
        }
    }
    jobs.sort_by_key(|(ip, port)| (direct.contains(ip), *port == CONTROL));
    let workers = jobs.len().min(16);
    let jobs = Mutex::new(jobs);
    let replies = Mutex::new(BTreeMap::new());
    let end = Instant::now() + TIMEOUT * 3;
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while Instant::now() < end {
                    let Some((ip, port)) = jobs.lock().unwrap().pop() else {
                        break;
                    };
                    let timeout = if direct.contains(&ip) {
                        TIMEOUT * 2
                    } else {
                        TIMEOUT
                    };
                    let reply = probe(ip, port, end.min(Instant::now() + timeout));
                    replies.lock().unwrap().insert((ip, port), reply);
                }
            });
        }
    });
    let mut replies = replies.into_inner().unwrap();
    let mut result = Vec::new();
    for (ip, mut rows) in groups {
        // A missing job is unknown. Only an attempted query can report failure.
        let chat = replies.remove(&(ip, CHAT));
        let control = replies.remove(&(ip, CONTROL));
        let chat_reachable = chat.as_ref().map(Result::is_ok);
        let control_reachable = control.as_ref().map(Result::is_ok);
        if let Some(Ok(d)) = control {
            rows = vec![d];
        } else if rows.is_empty() {
            rows.extend(chat.and_then(Result::ok));
        }
        for row in &mut rows {
            row.chat_reachable = chat_reachable;
            if !row.idle {
                row.control_reachable = control_reachable;
            }
        }
        result.extend(rows);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn direct_and_multicast_probes_keep_each_ports_result_separate() -> Result<()> {
        let lan = Ipv4Addr::new(172, 16, 0, 42);
        let vpn = Ipv4Addr::new(100, 64, 0, 42);
        let idle = Ipv4Addr::new(10, 0, 0, 1);
        let legacy = Ipv4Addr::new(10, 0, 0, 2);
        let access = Announcement::access(&"ab".repeat(32), true, true, true);
        let control = |ip| decode(ip, CONTROL, &serde_json::to_vec(&access.0)?);
        let chat = |ip| decode(ip, CHAT, br#"{"probe":"1","v":"3"}"#);
        let mut old = control(legacy)?;
        old.probe = false;
        let rows = verify_with(
            vec![control(lan)?, chat(idle)?, old],
            &BTreeSet::from([vpn]),
            |ip, port, end| {
                assert_ne!(ip, legacy);
                if ip == vpn {
                    assert!(end > Instant::now() + TIMEOUT);
                    ensure!(port == CONTROL);
                    control(ip)
                } else {
                    assert!(ip != idle || port == CHAT);
                    ensure!(port == CHAT);
                    chat(ip)
                }
            },
        );
        assert_eq!(rows.len(), 4);
        let state = |ip| {
            let d = rows.iter().find(|d| d.ip == ip).unwrap();
            (d.control_reachable, d.chat_reachable)
        };
        assert_eq!(state(vpn), (Some(true), Some(false)));
        assert_eq!(state(lan), (Some(false), Some(true)));
        assert_eq!(state(idle), (None, Some(true)));
        assert_eq!(state(legacy), (None, None));
        Ok(())
    }

    #[test]
    fn discovery_hint_is_transient_and_lan_only() {
        let own = Ipv4Addr::new(192, 168, 1, 1);
        let other = Ipv4Addr::new(192, 168, 1, 2);
        let saved = BTreeSet::from([Ipv4Addr::new(10, 0, 0, 2)]);
        let addresses = |hint: Option<Ipv4Addr>| {
            candidates(saved.clone(), &[own], hint.as_slice(), |ip| {
                ip.octets()[0] == 192
            })
        };
        let too_many: Vec<_> = (2..=33).map(|n| Ipv4Addr::new(192, 168, 1, n)).collect();
        assert_eq!(
            candidates(saved.clone(), &[own], &too_many, |_| true).len(),
            17
        );
        assert_eq!(
            candidates(
                saved.clone(),
                &[own],
                &[own, other, other, Ipv4Addr::BROADCAST],
                |_| true
            )
            .len(),
            2
        );
        let found = addresses(Some(other));
        assert!(found.contains(&other) && found.is_superset(&saved));
        for hint in [
            None,
            Some(own),
            Some(Ipv4Addr::LOCALHOST),
            Some(Ipv4Addr::new(10, 0, 0, 3)),
        ] {
            assert_eq!(addresses(hint), saved);
        }
    }

    #[test]
    fn individual_addresses_can_use_any_network() {
        let valid = parse(
            "10.1.2.3, 172.31.1.2，192.168.1.5\n10.1.2.3 100.64.10.20 1.1.1.1 172.32.1.2 169.254.1.1",
        )
        .unwrap();
        assert_eq!(valid.len(), 7);
        assert!(valid.contains(&Ipv4Addr::new(100, 64, 10, 20)));
        assert!(parse("").unwrap().is_empty());
        for bad in [
            "10.1.2.0/24",
            "localhost",
            "127.0.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "192.168.1.2:80",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(
            &(1..=17)
                .map(|i| format!("10.2.3.{i}"))
                .collect::<Vec<_>>()
                .join(",")
        )
        .is_err());
    }

    #[test]
    fn untrusted_reply_cannot_set_local_fields_or_change_service() -> Result<()> {
        let ip = Ipv4Addr::new(10, 1, 2, 3);
        let idle = br#"{"probe":"1","v":"3","ip":"1.1.1.1","expected":"spoof","trust_paused":"1","control_reachable":"1"}"#;
        let d = decode(ip, CHAT, idle)?;
        assert_eq!(d.ip, ip);
        assert!(d.idle && d.expected.is_none() && !d.trust_paused && d.control_reachable.is_none());
        assert!(decode(ip, CONTROL, idle).is_err());
        Ok(())
    }

    #[test]
    fn restart_waits_for_the_original_trusted_desktop_without_requiring_a_password() -> Result<()> {
        let id = "ab".repeat(32);
        let ip = Ipv4Addr::new(10, 1, 2, 3);
        let parse = |a: Announcement| decode(ip, CONTROL, &serde_json::to_vec(&a.0)?);
        let desktop = parse(Announcement::access(&id, false, true, true))?;
        assert!(bound_desktop(&desktop, &id));
        assert!(!bound_desktop(&desktop, &"cd".repeat(32)));
        let background =
            parse(Announcement::access(&id, false, true, false).without_trust_status())?;
        assert!(!bound_desktop(&background, &id));
        let password = parse(Announcement::access(&id, true, false, true))?;
        assert!(!bound_desktop(&password, &id));
        Ok(())
    }

    #[test]
    fn password_only_service_does_not_offer_desktop_trust_or_enrollment() -> Result<()> {
        let ip = Ipv4Addr::new(10, 1, 2, 3);
        for enrollment in [false, true] {
            let reply = Announcement::access(&"ab".repeat(32), true, false, enrollment)
                .without_trust_status();
            let d = decode(ip, CONTROL, &serde_json::to_vec(&reply.0)?)?;
            assert!(d.password && !d.trusted && !d.trust_status);
            assert_eq!(d.enroll_v2, enrollment);
        }
        Ok(())
    }

    #[test]
    fn queries_have_distinct_framing_and_leave_handshakes_intact() -> Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let worker = thread::spawn(move || -> Result<()> {
            let (s, _) = listener.accept()?;
            assert!(take_query(&s)?);
            let response = Announcement::access(&"ab".repeat(32), true, false, false);
            response.answer(&s)?;
            let (mut s, _) = listener.accept()?;
            assert!(!take_query(&s)?);
            let mut prefix = [0; 5];
            s.read_exact(&mut prefix)?;
            assert_eq!(&prefix, b"\0\0MRQ");
            Ok(())
        });
        let reply = query(Ipv4Addr::LOCALHOST, port, Instant::now() + TIMEOUT)?;
        assert!(reply.password);
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))?.write_all(b"\0\0MRQ")?;
        worker.join().unwrap()
    }
}

#[cfg(test)]
mod control_scope_tests {
    use super::*;
    #[test]
    fn default_and_saved_control_sources_accept_individual_ipv4_addresses() {
        let scope = ControlScope::default();
        for ip in [
            "10.10.1.20",
            "172.30.10.9",
            "192.168.50.1",
            "100.64.10.20",
            "169.254.1.1",
            "8.8.8.8",
            "172.32.0.1",
        ] {
            let ip = ip.parse().unwrap();
            assert!(scope.allows(ip));
            let saved = ControlScope(Some([ip].into()));
            saved.validate().unwrap();
            assert!(saved.allows(ip));
        }
        for ip in ["127.0.0.1", "0.0.0.0", "224.0.0.1", "255.255.255.255"] {
            let ip = ip.parse().unwrap();
            assert!(!scope.allows(ip));
            let bad = ControlScope(Some([ip].into()));
            assert!(bad.validate().is_err());
            assert!(!bad.allows(ip));
        }
    }
}
