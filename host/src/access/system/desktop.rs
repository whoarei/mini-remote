//! Interactive side. Never opens a listener or receives network handles.
use super::{bridge::*, *};
use crate::text::{Copied, FreshCopy};
use mini_core::files::Scope;
use mini_core::{identity, storage::history::ConnectionLog, valid_text, TextOp};
use std::sync::mpsc::{self, TryRecvError};

struct Audio {
    display: u32,
    sender: mini_core::audio::Sender,
}

struct Worker {
    pipe: Pipe,
    host: Option<String>,
    owner: String,
    clipboard: bool,
    clipboard_files: bool,
    tcp_files: bool,
    copy: Option<(u64, u64, FreshCopy, Option<Scope>)>,
    files: BTreeMap<u64, crate::files::Host>,
    audio: BTreeMap<u64, Audio>,
    history: BTreeMap<u64, ConnectionLog>,
}

impl Worker {
    fn pin(&self, key: &str, peer: Option<String>, commit: Option<bool>) -> Result<()> {
        let host = self.host.as_ref().context("no policy")?;
        let relation = identity::relation(host, key, true)?;
        let pinned = identity::pinned(&relation)?;
        ensure!(pinned.is_none() || pinned == peer);
        if let Some(commit) = commit {
            identity::link_inbound(&self.owner, &peer.context("no peer")?, host, key, commit)?;
        }
        Ok(())
    }
    fn text(&self, op: TextOp, value: String) -> Option<String> {
        if !active() || crate::input::editing() {
            return None;
        }
        match op {
            TextOp::Input => crate::text::type_text(&value).then(String::new),
            TextOp::Pull if self.clipboard && value.is_empty() => crate::clipboard_read(),
            TextOp::Paste if self.clipboard => crate::text::paste(&value).then(String::new),
            TextOp::Push if self.clipboard && valid_text(&value) => {
                crate::clipboard_write(&value).then(String::new)
            }
            _ => None,
        }
    }
    fn receive(&mut self, event: Notice) -> Result<bool> {
        match event {
            Notice::DriverPage { .. } => {
                if active() && !crate::input::editing() {
                    crate::windows::request_driver_page();
                }
            }
            Notice::Status(line) if line == "FILE_TCP 1" => {
                self.tcp_files = true;
            }
            Notice::Status(line) if line == "FILE_READ 1" && self.tcp_files => {
                self.pipe.write(&Command::Action(line))?;
            }
            Notice::Status(line) => {
                ensure!(!line.contains(['\r', '\n']));
                if let Some(id) = line.strip_prefix("LEFT ") {
                    let id: u64 = id.parse()?;
                    if self.copy.as_ref().is_some_and(|(user, ..)| *user == id) {
                        self.copy = None;
                    }
                    self.audio.remove(&id);
                    self.files.remove(&id);
                    self.history.remove(&id);
                }
                println!("{line}");
            }
            Notice::Pin {
                serial,
                key,
                identity,
                commit,
            } => {
                let result = if self.pin(&key, identity, commit).is_ok() {
                    "PINNED"
                } else {
                    "DENIED"
                };
                self.pipe
                    .write(&Command::Action(format!("{result} {serial}")))?;
            }
            Notice::Files(user, packet, point) => {
                if !self.tcp_files {
                    self.pipe
                        .write(&Command::Files(user, packet.scope.cancel(true)))?;
                } else if self.clipboard_files && active() && !crate::input::editing() {
                    ensure!(self.files.contains_key(&user) || self.files.len() < MAX_PEERS);
                    let host = self.files.entry(user).or_default();
                    if let Some(reply) = host.receive(packet, user, point) {
                        self.pipe.write(&Command::Files(user, reply))?;
                    }
                } else {
                    self.files.remove(&user);
                }
            }
            Notice::Text {
                user,
                serial,
                op,
                value,
                files,
                ..
            } => {
                if op == TextOp::Copy
                    && self.clipboard
                    && value.is_empty()
                    && active()
                    && !crate::input::editing()
                    && self.copy.is_none()
                {
                    if let Some(copy) = crate::text::FreshCopy::start() {
                        self.copy = Some((
                            user,
                            serial,
                            copy,
                            files.filter(|_| self.tcp_files && self.clipboard_files),
                        ));
                        return Ok(true);
                    }
                }
                let reply = self.text(op, value);
                self.pipe.write(&Command::Text(user, serial, reply))?;
            }
            Notice::Audio {
                user,
                display,
                mode,
                volume,
            } => {
                ensure!(self.audio.contains_key(&user) || self.audio.len() < MAX_PEERS);
                let audio = self.audio.entry(user).or_insert_with(|| Audio {
                    display,
                    sender: Default::default(),
                });
                audio.display = display;
                audio.sender.select(mode, volume);
            }
            Notice::History(user, remote, id) => {
                ensure!(self.history.len() < MAX_PEERS);
                self.history
                    .insert(user, ConnectionLog::start(remote, false, id));
            }
            Notice::End => return Ok(false),
        }
        Ok(true)
    }
    fn run(&mut self) -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(32);
        thread::spawn(move || {
            while let Ok(line) = input() {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut heartbeat = Instant::now();
        while active() {
            for _ in 0..32 {
                let line = match rx.try_recv() {
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        log("desktop_agent_exit", json!({"reason":"parent_closed"}));
                        return Ok(());
                    }
                    Ok(line) => line,
                };
                let cmd = line.trim();
                if let Some(arg) = cmd.strip_prefix("CLIPBOARD ") {
                    self.clipboard = matches!(arg, "ON" | "TEXT");
                    self.clipboard_files = arg == "ON";
                    if !self.clipboard {
                        self.copy = None;
                    }
                    if !self.clipboard_files {
                        self.files.clear();
                        if let Some((_, _, _, scope)) = &mut self.copy {
                            *scope = None;
                        }
                    }
                    self.pipe.write(&Command::Action(cmd.to_owned()))?;
                    continue;
                }
                if let Some(raw) = cmd.strip_prefix("POLICY ") {
                    self.pipe
                        .write(&Command::Refresh(serde_json::from_str(raw)?))?;
                    continue;
                }
                self.pipe.write(&Command::Action(cmd.to_owned()))?;
                if matches!(cmd, "STOP" | "DISCONNECT_ALL" | "DETACH" | "UPDATE_STOP") {
                    log("desktop_agent_exit", json!({"reason":"local_stop"}));
                    // Wait for service-side revocation before reporting a local stop.
                    let start = Instant::now();
                    while start.elapsed() < Duration::from_secs(1)
                        && self.pipe.read::<Notice>().is_ok()
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    return Ok(());
                }
            }
            if heartbeat.elapsed() > Duration::from_millis(400) {
                self.pipe.write(&Command::Alive)?;
                heartbeat = Instant::now();
            }
            for _ in 0..64 {
                let Some(event) = self.pipe.read::<Notice>()? else {
                    break;
                };
                if !self
                    .receive(event)
                    .inspect_err(|_| log("desktop_notice_failed", json!({})))?
                {
                    log("desktop_agent_exit", json!({"reason":"service_end"}));
                    return Ok(());
                }
            }
            if let Some((user, serial, copy, scope)) = &self.copy {
                if let std::task::Poll::Ready(value) = copy.poll(scope.is_some()) {
                    match (value, scope) {
                        (Some(Copied::Files(paths)), Some(scope)) => {
                            if !self.files.entry(*user).or_default().copy(*scope, paths) {
                                self.pipe.write(&Command::Text(*user, *serial, None))?;
                            }
                        }
                        (Some(Copied::Text(value)), _) => {
                            self.pipe
                                .write(&Command::Text(*user, *serial, Some(value)))?
                        }
                        _ => self.pipe.write(&Command::Text(*user, *serial, None))?,
                    }
                    self.copy = None;
                }
            }
            if !self.clipboard_files || !active() || crate::input::editing() {
                self.files.clear();
            }
            for (&user, host) in &mut self.files {
                for _ in 0..16 {
                    let Some(packet) = host.next() else { break };
                    self.pipe.write(&Command::Files(user, packet))?;
                }
            }
            self.files.retain(|_, host| host.scope().is_some());
            for (&user, audio) in &mut self.audio {
                audio.sender.emit(
                    audio.display,
                    |msg| self.pipe.write(&Command::Sound(user, msg)).is_ok(),
                    |packet| {
                        let _ = self.pipe.write(&Command::Packet(user, packet));
                    },
                );
            }
            thread::sleep(Duration::from_millis(if !self.files.is_empty() {
                2
            } else if self.audio.is_empty() {
                18
            } else {
                8
            }));
        }
        log(
            "desktop_agent_exit",
            json!({"reason":"desktop_unavailable"}),
        );
        Ok(())
    }
}

pub fn desktop(ip: Ipv4Addr) -> Result<()> {
    let local = mini_core::desktop::local();
    ensure!(active() && local.addresses.contains(&ip));
    let owner = identity::current()?;
    let (host, mode) = match std::env::args().nth(3).as_deref() {
        Some("--access") => {
            let policy = Policy::load()?;
            let host = policy.keys.context("missing host")?.public;
            (
                Some(host.clone()),
                Mode::Standby {
                    host,
                    permissions: policy.permissions.context("missing permissions")?,
                    password: policy.password,
                },
            )
        }
        Some("--request") => {
            let ApprovedRequest { remote, expected } = serde_json::from_str(&input()?)?;
            ensure!(direct::allowed(remote) && identity::valid(&expected));
            (None, Mode::Once { remote, expected })
        }
        _ => anyhow::bail!("invalid interactive mode"),
    };
    let pipe = Pipe::connect()?;
    ensure!(active());
    pipe.write(&Intro {
        ip,
        owner: owner.clone(),
        name: local.name,
        mode,
    })?;
    // The registration schema is strict on old services. Negotiate the
    // binary pipe separately so text and input keep working across upgrades.
    pipe.write(&Command::Action("FILE_TCP 1".into()))?;
    pipe.write(&Command::Action("VIRTUAL_DRIVER 1".into()))?;
    log("desktop_agent_ready", json!({}));
    Worker {
        pipe,
        host,
        owner,
        clipboard: false,
        clipboard_files: false,
        tcp_files: false,
        copy: None,
        files: BTreeMap::new(),
        audio: BTreeMap::new(),
        history: BTreeMap::new(),
    }
    .run()
}
