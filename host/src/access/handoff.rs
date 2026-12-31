//! Keep the service-owned WebRTC peer on its original thread while the new
//! seat owner hosts the desktop. A network client cannot initiate this path.
use super::*;
use crate::{Peer, Timeline};
use mini_core::{rtc::relay::Channel, Msg};
use std::{
    io::{Read, Write},
    os::unix::{
        io::{AsRawFd, FromRawFd},
        net::{UnixDatagram, UnixStream},
    },
    sync::OnceLock,
};

static ROUTE: OnceLock<UnixDatagram> = OnceLock::new();
static LEAVING: AtomicBool = AtomicBool::new(false);
static REVOKED: AtomicBool = AtomicBool::new(false);

pub(super) fn init(policy: &Policy) -> Result<()> {
    if let Ok(value) = std::env::var("MINI_REMOTE_HANDOFF_FD") {
        let fd: i32 = value.parse()?;
        ensure!(fd >= 3 && !policy.legacy_greeter());
        // Private socketpair inherited from the service, never a peer address.
        let route = unsafe { UnixDatagram::from_raw_fd(fd) };
        route.set_nonblocking(true)?;
        ensure!(ROUTE.set(route).is_ok());
    }
    Ok(())
}
pub(super) fn detach() -> bool {
    ROUTE.get().is_some() && !LEAVING.swap(true, Ordering::AcqRel)
}
pub(crate) fn leaving() -> bool {
    LEAVING.load(Ordering::Acquire)
}
pub(super) fn revoke() {
    REVOKED.store(true, Ordering::Release);
}

#[derive(Clone, serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Origin {
    #[serde(default)]
    relay: Option<String>,
    local: Ipv4Addr,
    remote: Ipv4Addr,
    host: String,
    device: Option<String>,
    pub(super) method: String,
    registration: Option<String>,
}

fn registration(policy: &Policy, method: &str) -> Result<Option<String>> {
    if method == "password" {
        return Ok(Some(
            policy
                .password
                .as_ref()
                .context("password absent")?
                .registration_id()?,
        ));
    }
    ensure!(valid_key(method));
    Ok(None)
}

pub(super) fn origin(c: &Controller, local: Ipv4Addr, policy: &Policy) -> Result<Option<Origin>> {
    if ROUTE.get().is_none() {
        return Ok(None);
    }
    Ok(Some(Origin {
        relay: if c.relayed {
            Some(mini_core::relay::fingerprint(
                policy.relay.as_ref().context("no relay")?,
            ))
        } else {
            None
        },
        local,
        remote: c.remote,
        host: policy.keys.as_ref().context("host absent")?.public.clone(),
        device: c.device.clone(),
        method: c.method.clone(),
        registration: registration(policy, &c.method)?,
    }))
}

fn offer(socket: &UnixStream) -> Result<()> {
    let route = ROUTE.get().context("missing supervisor")?;
    let mut tag = b'H';
    let mut data = libc::iovec {
        iov_base: std::ptr::from_mut(&mut tag).cast(),
        iov_len: 1,
    };
    let mut control = [0usize; 8];
    // The datagram is atomic. Only this single endpoint is passed to the
    // supervisor, never the WebRTC socket or any of the service credentials.
    unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut data;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = libc::CMSG_SPACE(4) as _;
        let c = libc::CMSG_FIRSTHDR(&msg);
        (*c).cmsg_level = libc::SOL_SOCKET;
        (*c).cmsg_type = libc::SCM_RIGHTS;
        (*c).cmsg_len = libc::CMSG_LEN(4) as _;
        libc::CMSG_DATA(c)
            .cast::<i32>()
            .write_unaligned(socket.as_raw_fd());
        ensure!(libc::sendmsg(route.as_raw_fd(), &msg, libc::MSG_NOSIGNAL) == 1);
    }
    Ok(())
}

pub(crate) fn resume(
    peer: &Peer,
    origin: &Origin,
    control: &Control,
    mut time: Timeline,
    result: Result<()>,
) -> Result<()> {
    // X11 or the capture service can disappear just before logind notifies
    // the supervisor. Only its explicit command may authorize a transfer.
    let start = Instant::now();
    let mut ping = start;
    while !leaving() {
        if REVOKED.load(Ordering::Acquire) || start.elapsed() > Duration::from_millis(1500) {
            return result;
        }
        if !crate::wait_desktop(peer, &mut ping)? {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
    time.pause(peer)?;
    time.clipboard = peer.handoff_clipboard();
    let (mut socket, end) = UnixStream::pair()?;
    let trace = mini_core::telemetry::take_session();
    let hello = serde_json::to_vec(&(origin, time, &trace))?;
    if let Some(trace) = trace {
        mini_core::telemetry::session(trace);
    }
    ensure!(hello.len() <= 2048);
    socket.write_all(&(hello.len() as u16).to_le_bytes())?;
    socket.write_all(&hello)?;
    offer(&end)?;
    drop(end);
    let route = Channel::service(socket, time.clipboard)?;
    let mut attached = false;
    while !REVOKED.load(Ordering::Acquire) && !control.cancelled.load(Ordering::Acquire) {
        if !attached {
            ensure!(
                start.elapsed() < Duration::from_secs(40),
                "desktop handoff timed out"
            );
            if !crate::wait_desktop(peer, &mut ping)? {
                return Ok(());
            }
        } else {
            peer.pump()?;
            for _ in 0..32 {
                let Some(msg) = peer.receive()? else { break };
                match msg {
                    Msg::Text { request, .. } if !route.sharing() => {
                        crate::text::result(peer, request, "disabled", String::new())?
                    }
                    Msg::Files { .. } if !route.sharing() || !peer.files() => (),
                    Msg::AudioSelect { .. } => (),
                    Msg::Stop => {
                        route.control(&msg)?;
                        return Ok(());
                    }
                    _ => route.control(&msg)?,
                }
            }
        }
        for _ in 0..8 {
            if !route.forward(peer, &mut attached)? {
                break;
            }
        }
        peer.wait(3, Some(&route.ready));
    }
    Ok(())
}

pub(super) struct Attached {
    socket: UnixStream,
    time: Timeline,
    trace: Option<String>,
}
impl Attached {
    pub(super) fn run(
        mut self,
        id: u64,
        live: &Control,
        layout: Vec<mini_core::Display>,
    ) -> Result<()> {
        if let Some(trace) = self.trace {
            mini_core::telemetry::session(trace);
        }
        let mut peer = Peer::desktop(self.socket, self.time.clipboard)?;
        peer.cursor_shape = self.time.cursor_shape;
        peer.input_control = self.time.input_control;
        peer.video_modes = self.time.video_modes;
        peer.picture_controls = self.time.picture_controls;
        peer.virtual_display = self.time.virtual_display;
        peer.virtual_lifecycle = peer.virtual_display && self.time.virtual_lifecycle;
        let desktop = crate::open_desktop()?;
        crate::check_layout(&layout, &desktop.list, "handoff")?;
        ensure!(active() && !live.cancelled.load(Ordering::Acquire));
        let _held = mini_core::local_edit::Signal::Controller.hold()?;
        live.connected()?;
        println!("CONNECTED {id}");
        crate::stream(&peer, desktop, id, true, live, None, &mut self.time)
    }
}

impl Origin {
    pub(super) fn validate(&self, policy: &Policy) -> Result<()> {
        ensure!(policy.locked_methods.is_some() && policy.allows_locked_method(&self.method));
        ensure!(policy
            .keys
            .as_ref()
            .is_some_and(|keys| keys.public == self.host));
        if let Some(id) = &self.relay {
            let host = policy.relay.as_ref().context("relay unavailable")?;
            ensure!(
                policy.scope.0.is_none()
                    && *host.address().ip() == self.remote
                    && *id == mini_core::relay::fingerprint(host)
            );
        } else {
            ensure!(policy.scope.allows(self.remote));
        }
        ensure!(registration(policy, &self.method)? == self.registration);
        Ok(())
    }
}
pub(super) fn admit(
    mut socket: UnixStream,
    ips: &[Ipv4Addr],
    policy: &Policy,
    sessions: &mut Vec<Session>,
    next: &mut u64,
    desktop: DesktopState,
) -> Result<()> {
    ensure!(!desktop.transitioning && sessions.len() < MAX_PEERS);
    socket.set_read_timeout(Some(Duration::from_millis(250)))?;
    let mut len = [0; 2];
    socket.read_exact(&mut len)?;
    let size = u16::from_le_bytes(len) as usize;
    ensure!((1..=2048).contains(&size));
    let mut bytes = vec![0; size];
    socket.read_exact(&mut bytes)?;
    let (origin, time, trace): (Origin, Timeline, Option<String>) = serde_json::from_slice(&bytes)?;
    origin.validate(policy)?;
    ensure!(ips.contains(&origin.local));
    ensure!(time.input_control && time.epoch > 0 && time.epoch < u32::MAX);
    let mut controller = Controller::from_peer(
        origin.remote,
        origin.relay.is_some(),
        origin.device.clone(),
        origin.method.clone(),
    )?;
    let local = origin.local;
    controller.origin = Some(origin);
    ensure!(!sessions.iter().any(|s| s.controller.matches(&controller)));
    let layout = admission_layout()?;
    ensure!(active() && desktop_state() == desktop);
    *next += 1;
    sessions.push(Session::start(
        *next,
        controller,
        local,
        Connection::Desktop(Attached {
            socket,
            time,
            trace,
        }),
        layout,
        desktop,
        true,
    )?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mini_core::host_policy::Permissions;

    #[test]
    fn handoff_rechecks_the_original_method_and_current_desktop_grants() -> Result<()> {
        let key = Keys::new()?.public;
        let mut policy = Policy {
            keys: Some(Keys::new()?),
            password: Some(PasswordFile::register("login-test")?),
            permissions: Some(Permissions::default()),
            allowed: vec![key.clone()],
            locked_methods: Some(vec!["password".into(), key.clone()]),
            ..Default::default()
        };
        let mut origin = Origin {
            relay: None,
            local: Ipv4Addr::LOCALHOST,
            remote: Ipv4Addr::new(192, 0, 2, 3),
            host: policy.keys.as_ref().unwrap().public.clone(),
            device: None,
            method: "password".into(),
            registration: registration(&policy, "password")?,
        };
        origin.validate(&policy)?;
        policy.password = Some(PasswordFile::register("changed-login")?);
        assert!(origin.validate(&policy).is_err());
        origin.method = key.clone();
        origin.registration = None;
        origin.validate(&policy)?;
        policy.locked_methods = None;
        assert!(origin.validate(&policy).is_err());
        policy.locked_methods = Some(vec![key.clone()]);
        policy.allowed.clear();
        assert!(origin.validate(&policy).is_err());
        policy.allowed.push(key);
        policy.scope = direct::ControlScope(Some(Default::default()));
        assert!(origin.validate(&policy).is_err());
        policy.scope = Default::default();
        policy.keys = Some(Keys::new()?);
        assert!(origin.validate(&policy).is_err());
        Ok(())
    }
}
