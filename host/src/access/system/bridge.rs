//! Versioned local messages between the service and the owner's interactive worker.
//! One reader/writer on each side, finite buffers, no socket or process handles.
use super::*;
use mini_core::{
    host_policy::{request_seed, APPROVAL_TTL, COMMIT_TTL},
    identity, Msg, TextOp,
};
use serde::Serialize;
use std::sync::mpsc::{self, Receiver, SyncSender};

extern "C" {
    fn win_bridge_poll() -> i32;
    fn win_bridge_attach() -> bool;
    fn win_bridge_read(bytes: *mut u8, cap: u32) -> i32;
    fn win_bridge_write(bytes: *const u8, len: u32) -> bool;
    fn win_bridge_close();
}

pub(super) const LIMIT: usize = 128 * 1024;
// A leading zero cannot start a JSON command. The only alternate record
// is a local peer id followed by the exact scoped TCP binary block.
pub(super) trait PipeMessage: serde::de::DeserializeOwned + Serialize {
    fn file(&self) -> Option<(u64, &mini_core::files::Packet)> {
        None
    }
    fn from_file(_: u64, _: mini_core::files::Packet) -> Result<Self> {
        anyhow::bail!("unexpected file before desktop registration")
    }
    fn encode(&self) -> Result<Vec<u8>> {
        if let Some((id, packet)) = self.file() {
            if let Some(block) = packet.binary()? {
                let mut data = Vec::with_capacity(9 + block.len());
                data.push(0);
                data.extend_from_slice(&id.to_be_bytes());
                data.extend(block);
                return Ok(data);
            }
        }
        Ok(serde_json::to_vec(self)?)
    }
    fn decode(data: &[u8]) -> Result<Self> {
        if data.first() == Some(&0) {
            ensure!(data.len() > 9);
            return Self::from_file(
                u64::from_be_bytes(data[1..9].try_into()?),
                mini_core::files::Packet::from_binary(&data[9..])?,
            );
        }
        Ok(serde_json::from_slice(data)?)
    }
}
impl PipeMessage for Intro {}
impl PipeMessage for Notice {
    fn file(&self) -> Option<(u64, &mini_core::files::Packet)> {
        if let Self::Files(id, packet, None) = self {
            Some((*id, packet))
        } else {
            None
        }
    }
    fn from_file(id: u64, packet: mini_core::files::Packet) -> Result<Self> {
        Ok(Self::Files(id, packet, None))
    }
}
impl PipeMessage for Command {
    fn file(&self) -> Option<(u64, &mini_core::files::Packet)> {
        if let Self::Files(id, packet) = self {
            Some((*id, packet))
        } else {
            None
        }
    }
    fn from_file(id: u64, packet: mini_core::files::Packet) -> Result<Self> {
        Ok(Self::Files(id, packet))
    }
}
pub(super) struct Pipe(Vec<u8>);
fn pipe_failure(stage: &'static str) -> anyhow::Error {
    let error = std::io::Error::last_os_error();
    log(
        "desktop_pipe_failed",
        json!({"stage":stage,"win32":error.raw_os_error()}),
    );
    error.into()
}
impl Default for Pipe {
    fn default() -> Self {
        Self(vec![0; LIMIT])
    }
}
impl Pipe {
    pub fn connect() -> Result<Self> {
        if !unsafe { win_bridge_attach() } {
            log("desktop_pipe_failed", json!({"stage":"attach"}));
            anyhow::bail!("远控服务暂不可用");
        }
        Ok(Self::default())
    }
    pub fn read<T: PipeMessage>(&mut self) -> Result<Option<T>> {
        let n = unsafe { win_bridge_read(self.0.as_mut_ptr(), LIMIT as u32) };
        if n < 0 {
            return Err(pipe_failure("read"));
        }
        if n == 0 {
            return Ok(None);
        }
        let message = T::decode(&self.0[..n as usize]);
        self.0[..n as usize].fill(0);
        Ok(Some(message.inspect_err(|_| {
            log("desktop_pipe_failed", json!({"stage":"decode"}))
        })?))
    }
    pub fn write(&self, value: &impl PipeMessage) -> Result<()> {
        let data = value.encode()?;
        ensure!(data.len() <= LIMIT, "desktop pipe message too large");
        if !unsafe { win_bridge_write(data.as_ptr(), data.len() as u32) } {
            return Err(pipe_failure("write"));
        }
        Ok(())
    }
}
impl Drop for Pipe {
    fn drop(&mut self) {
        unsafe { win_bridge_close() }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Intro {
    pub ip: Ipv4Addr,
    pub owner: String,
    pub name: String,
    pub mode: Mode,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) enum Mode {
    Standby {
        host: String,
        permissions: Permissions,
        password: Option<PasswordFile>,
    },
    Once {
        remote: Ipv4Addr,
        expected: String,
    },
}

#[derive(Deserialize, Serialize)]
pub(super) enum Notice {
    Status(String),
    DriverPage {
        user: u64,
        version: u32,
    },
    Pin {
        serial: u64,
        key: String,
        identity: Option<String>,
        commit: Option<bool>,
    },
    Text {
        // Only the service-side outgoing queue uses this field.
        #[serde(skip)]
        version: u32,
        user: u64,
        serial: u64,
        op: TextOp,
        value: String,
        files: Option<mini_core::files::Scope>,
    },
    Files(
        u64,
        mini_core::files::Packet,
        #[serde(default, skip_serializing_if = "Option::is_none")] Option<(i32, i32)>,
    ),
    Audio {
        user: u64,
        display: u32,
        mode: String,
        volume: u8,
    },
    History(u64, Ipv4Addr, Option<(String, bool)>),
    End,
}
#[derive(Deserialize, Serialize)]
pub(super) enum Command {
    Alive,
    Action(String),
    Refresh(mini_core::host_policy::DesktopUpdate),
    Text(u64, u64, Option<String>),
    Files(u64, mini_core::files::Packet),
    Sound(u64, Msg),
    Packet(u64, Vec<u8>),
}

#[derive(Clone)]
pub(super) struct Once {
    pub local: Ipv4Addr,
    pub remote: Ipv4Addr,
    pub expected: String,
    pub ticket: String,
    pub until: Instant,
}

pub(crate) struct Ui {
    pub(crate) tcp_files: AtomicBool,
    pub(crate) file_reads: AtomicBool,
    driver_page: AtomicBool,
    pub(super) session: u32,
    pub(super) clipboard: AtomicBool,
    pub(super) clipboard_files: AtomicBool,
    pub(super) live: AtomicBool,
    pub(super) reviewing: AtomicBool,
    pub(super) events: SyncSender<Notice>,
    responses: Mutex<Receiver<String>>,
    pub(super) media: Mutex<BTreeMap<u64, super::media::Mailbox>>,
}
impl Ui {
    pub(crate) fn request_driver_page(&self, user: u64, version: u32) -> bool {
        self.active()
            && self.driver_page.load(Ordering::Acquire)
            && !self.reviewing.load(Ordering::Acquire)
            && crate::windows::interactive_session() == Some(self.session)
            && self
                .events
                .try_send(Notice::DriverPage { user, version })
                .is_ok()
    }
    pub(crate) fn history(&self, id: u64, remote: Ipv4Addr, peer: Option<(String, bool)>) {
        let _ = self.send(Notice::History(id, remote, peer));
    }
    pub fn active(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }
    pub(super) fn send(&self, event: Notice) -> Result<()> {
        ensure!(self.active());
        self.events.try_send(event).map_err(|_| {
            self.live.store(false, Ordering::Release);
            anyhow::anyhow!("desktop unavailable")
        })
    }
    pub(crate) fn status(&self, line: String) {
        let _ = self.send(Notice::Status(line));
    }
    fn ask(&self, event: Notice, id: u64, ttl: Duration) -> Result<String> {
        let rx = self.responses.lock().unwrap();
        let deadline = Instant::now() + ttl;
        self.send(event)?;
        while self.active() && Instant::now() < deadline {
            if let Ok(line) = rx.recv_timeout(Duration::from_millis(40)) {
                if let Some((verb, number)) = line.split_once(' ') {
                    if number.parse::<u64>().ok() == Some(id) {
                        ensure!(self.active() && Instant::now() < deadline);
                        return Ok(verb.into());
                    }
                }
            }
        }
        anyhow::bail!("desktop request expired")
    }
    pub fn pin(&self, key: &str, peer: Option<String>, commit: Option<bool>) -> Result<()> {
        let serial = request_seed();
        ensure!(
            self.ask(
                Notice::Pin {
                    serial,
                    key: key.into(),
                    identity: peer,
                    commit
                },
                serial,
                COMMIT_TTL
            )? == "PINNED"
        );
        Ok(())
    }
    pub fn approve(&self, remote: Ipv4Addr, key: &str, name: &str) -> Result<Approval> {
        let id = request_seed();
        let tag = mini_core::host_policy::fingerprint(key);
        let prompt = Notice::Status(format!("APPROVE bind_password {remote} {tag} {name} {id}"));
        self.reviewing.store(true, Ordering::Release);
        *crate::input::PAUSED.lock().unwrap() = true;
        let result = (|| match self.ask(prompt, id, APPROVAL_TTL)?.as_str() {
            "YES" => Ok(Approval::Once),
            "TRUST" => {
                let save = Notice::Status(format!("PERSIST {id} {key} {name}"));
                ensure!(self.ask(save, id, COMMIT_TTL)? == "SAVED");
                Ok(Approval::Trust)
            }
            _ => anyhow::bail!("approval denied"),
        })();
        *crate::input::PAUSED.lock().unwrap() = false;
        result
    }
}

pub(super) struct DesktopLink {
    pub ui: Arc<Ui>,
    pub policy: Option<Arc<Policy>>,
    pub once: Option<Once>,
    pub name: String,
    pub members: BTreeMap<u64, bool>,
    responses: SyncSender<String>,
    pub(super) events: Receiver<Notice>,
    heartbeat: Instant,
}
impl Drop for DesktopLink {
    fn drop(&mut self) {
        self.ui.live.store(false, Ordering::Release);
        self.ui.media.lock().unwrap().clear();
    }
}
impl DesktopLink {
    pub(super) fn new(
        hello: Intro,
        ip: Ipv4Addr,
        session: u32,
        machine: &Policy,
        owner: &str,
    ) -> Result<Self> {
        ensure!(
            session != 0
                && hello.ip == ip
                && hello.owner == owner
                && valid_device_name(&hello.name)
        );
        let (tx, events) = mpsc::sync_channel(128);
        let (responses, rx) = mpsc::sync_channel(32);
        let ui = Arc::new(Ui {
            tcp_files: AtomicBool::new(false),
            file_reads: AtomicBool::new(false),
            driver_page: AtomicBool::new(false),
            session,
            clipboard: AtomicBool::new(false),
            clipboard_files: AtomicBool::new(false),
            live: AtomicBool::new(true),
            reviewing: AtomicBool::new(false),
            events: tx,
            responses: Mutex::new(rx),
            media: Mutex::new(BTreeMap::new()),
        });
        let (policy, once) = match hello.mode {
            Mode::Standby {
                host,
                permissions,
                password,
            } => {
                let keys = machine.keys.as_ref().context("missing installed keys")?;
                ensure!(keys.public == host);
                let mut policy = Policy::machine(keys.clone(), permissions, password)?;
                policy.interactive = true;
                (Some(Arc::new(policy)), None)
            }
            Mode::Once { remote, expected } => {
                ensure!(identity::valid(&expected) && is_device_ipv4(remote));
                (
                    None,
                    Some(Once {
                        local: ip,
                        remote,
                        expected,
                        ticket: mini_core::watch::token(),
                        until: Instant::now() + Duration::from_secs(15),
                    }),
                )
            }
        };
        Ok(Self {
            ui,
            policy,
            once,
            name: hello.name,
            members: BTreeMap::new(),
            responses,
            events,
            heartbeat: Instant::now(),
        })
    }
    pub(super) fn command(&mut self, c: Command) -> Result<bool> {
        match c {
            Command::Alive => self.heartbeat = Instant::now(),
            Command::Refresh(update) => {
                let serial = update.serial;
                let policy = self.policy.as_mut().context("no desktop policy")?;
                Arc::make_mut(policy).refresh(update)?;
                self.ui.status(format!("POLICY_APPLIED {serial}"));
            }
            Command::Action(line) => {
                ensure!(line.len() <= 100);
                match line.as_str() {
                    "VIRTUAL_DRIVER 1" => self.ui.driver_page.store(true, Ordering::Release),
                    "FILE_TCP 1" => {
                        self.ui.status("FILE_TCP 1".into());
                        // Only a new agent will acknowledge the extra binary record type.
                        self.ui.status("FILE_READ 1".into());
                        self.ui.tcp_files.store(true, Ordering::Release);
                    }
                    "FILE_READ 1" if self.ui.tcp_files.load(Ordering::Acquire) => {
                        self.ui.file_reads.store(true, Ordering::Release);
                    }
                    "CLIPBOARD ON" | "CLIPBOARD TEXT" | "CLIPBOARD OFF" => {
                        self.ui
                            .clipboard_files
                            .store(line == "CLIPBOARD ON", Ordering::Release);
                        self.ui
                            .clipboard
                            .store(line != "CLIPBOARD OFF", Ordering::Release);
                    }
                    "DISCONNECT_ALL" => {
                        for id in self.members.keys() {
                            disconnect(*id);
                        }
                        return Ok(false);
                    }
                    "DETACH" => return Ok(false),
                    "CLOSE_WINDOW" if self.once.is_some() && self.members.is_empty() => {
                        return Ok(false)
                    }
                    "CLOSE_WINDOW" => {}
                    _ => {
                        if let Some(id) = line.strip_prefix("DISCONNECT ") {
                            let id = id.parse()?;
                            if self.members.contains_key(&id) {
                                disconnect(id);
                            }
                        } else {
                            self.responses
                                .try_send(line)
                                .map_err(|_| anyhow::anyhow!("too many replies"))?;
                        }
                    }
                }
            }
            data => self.ui.receive_media(data)?,
        }
        Ok(true)
    }
    pub fn present(&mut self, sessions: &[Session]) {
        for session in sessions {
            let id = session.id;
            let connected = self.members.entry(id).or_insert_with(|| {
                self.ui.status(session.controller.admitted(id));
                false
            });
            if !*connected && session.control.connected.load(Ordering::Acquire) {
                self.ui.status(format!("CONNECTED {id}"));
                *connected = true;
            }
        }
    }
    pub fn left(&mut self, id: u64) {
        self.ui.media.lock().unwrap().remove(&id);
        if self.members.remove(&id).is_some() {
            self.ui.status(format!("LEFT {id}"));
            if self.members.is_empty() {
                if self.once.is_some() {
                    let _ = self.ui.send(Notice::End);
                } else {
                    self.ui.status("READY".into());
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Bridge {
    pub last_file: Option<Instant>,
    pipe: Option<Pipe>,
    pub link: Option<DesktopLink>,
    waiting: Option<Instant>,
    retry: Option<Instant>,
    pub stopped: BTreeSet<u64>,
}
impl Bridge {
    pub fn validate_desktop(&mut self, ui: &Arc<Ui>, session: Option<u32>) -> Result<()> {
        // The console may have locked during authentication. Retire only the
        // registration used by this handshake. Never retry its credentials
        // under a different policy or tear down a newer registration.
        ensure!(self.link.as_ref().is_some_and(|d| Arc::ptr_eq(&d.ui, ui)));
        if session != Some(ui.session) || !self.connected(ui) {
            self.close();
            log("desktop_registration_expired", json!({}));
            anyhow::bail!("interactive desktop changed");
        }
        Ok(())
    }

    pub(super) fn connected(&self, ui: &Ui) -> bool {
        ui.active() && unsafe { win_bridge_poll() } == ui.session as i32
    }
    pub fn close(&mut self) {
        self.link = None;
        self.waiting = None;
        self.pipe.take();
    }
    pub fn poll(&mut self, bound: &[Ipv4Addr], policy: &Policy, owner: &str, sessions: &[Session]) {
        if self.retry.is_some_and(|t| t > Instant::now()) {
            return;
        }
        let mut phase = "console";
        if self
            .step(bound, policy, owner, sessions, &mut phase)
            .is_err()
        {
            if let Some(link) = &self.link {
                log(
                    "desktop_link_failed",
                    json!({"stage":phase,"heartbeat_ms":link.heartbeat.elapsed().as_millis(),"members":link.members.len()}),
                );
            }
            self.close();
            self.retry = Some(Instant::now() + Duration::from_millis(80));
        }
    }
    fn step(
        &mut self,
        bound: &[Ipv4Addr],
        policy: &Policy,
        owner: &str,
        sessions: &[Session],
        phase: &mut &'static str,
    ) -> Result<()> {
        let pipe = self.pipe.get_or_insert_with(Pipe::default);
        let session = unsafe { win_bridge_poll() };
        if session == -4 {
            *phase = "pipe_probe";
            return Err(pipe_failure("probe"));
        }
        if session == -2 {
            *phase = "client_session";
        } else if session == -3 {
            *phase = "console_changed";
        }
        ensure!(session >= 0);
        if session == 0 {
            return Ok(());
        }
        if self.link.is_none() {
            *phase = "registration";
            let Some(hello) = pipe.read::<Intro>()? else {
                ensure!(
                    self.waiting.get_or_insert_with(Instant::now).elapsed()
                        < Duration::from_secs(3)
                );
                return Ok(());
            };
            let ip = hello.ip;
            ensure!(bound.contains(&ip));
            let mut link = DesktopLink::new(hello, ip, session as u32, policy, owner)?;
            if let Some(once) = &link.once {
                ensure!(sessions.is_empty());
                link.ui.status(format!("REQUEST_READY {}", once.ticket));
            } else if sessions.is_empty() {
                link.ui.status("READY".into());
            } else {
                link.present(sessions);
            }
            self.link = Some(link);
            log("desktop_registered", json!({"members":sessions.len()}));
        }
        let link = self.link.as_mut().unwrap();
        *phase = "registration_state";
        ensure!(link.ui.active() && link.ui.session == session as u32);
        if let Some(once) = &link.once {
            if link.members.is_empty() && Instant::now() >= once.until {
                pipe.write(&Notice::End)?;
                self.close();
                return Ok(());
            }
        }
        *phase = "command";
        for _ in 0..128 {
            let Some(cmd) = pipe.read::<Command>()? else {
                break;
            };
            if matches!(cmd, Command::Files(..)) {
                self.last_file = Some(Instant::now());
            }
            // Stopping to edit settings does not revoke a trusted device.
            if matches!(&cmd, Command::Action(line) if line == "UPDATE_STOP") {
                for id in link.members.keys() {
                    if let Some(control) = crate::access::CONTROLS.lock().unwrap().get(id) {
                        control
                            .restarting
                            .store(true, std::sync::atomic::Ordering::Release);
                    }
                }
            }
            if matches!(&cmd, Command::Action(line) if line == "STOP" || line == "UPDATE_STOP") {
                self.stopped.extend(link.members.keys().copied());
                self.close();
                return Ok(());
            }
            if !link.command(cmd)? {
                self.close();
                return Ok(());
            }
        }
        *phase = "heartbeat";
        ensure!(link.heartbeat.elapsed() < Duration::from_secs(3));
        *phase = "notice";
        for _ in 0..128 {
            let Ok(event) = link.events.try_recv() else {
                break;
            };
            if let Notice::DriverPage { user, version } = &event {
                if link.members.get(user) != Some(&true)
                    || !crate::control::pending_text_allowed(*user, *version)
                    || !link.ui.active()
                    || link.ui.reviewing.load(Ordering::Acquire)
                    || crate::windows::interactive_session() != Some(link.ui.session)
                {
                    continue;
                }
            }
            if let Notice::Text {
                user,
                version,
                serial,
                ..
            } = &event
            {
                if !crate::control::pending_text_allowed(*user, *version) {
                    link.ui.receive_media(Command::Text(*user, *serial, None))?;
                    continue;
                }
            }
            if let Notice::Files(user, packet, _) = &event {
                self.last_file = Some(Instant::now());
                if !matches!(packet.event, mini_core::files::Wire::Cancel { .. })
                    && (!link.ui.clipboard_files.load(Ordering::Acquire)
                        || !crate::control::pending_text_allowed(*user, packet.scope.lease))
                {
                    continue;
                }
            }
            pipe.write(&event)?;
            if matches!(event, Notice::End) {
                self.close();
                break;
            }
        }
        Ok(())
    }
}
