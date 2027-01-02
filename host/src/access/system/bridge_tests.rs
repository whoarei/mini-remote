use super::*;
use bridge::{Command, Intro, Mode, Notice, PipeMessage};
use std::io::{Read, Write};

const OWNER: &str = "test-owner";
const IP: Ipv4Addr = Ipv4Addr::new(192, 168, 5, 7);

struct Gate(bool);
impl PolicySource for Gate {
    fn live(&self) -> bool {
        true
    }
    fn permitted(&self) -> Result<MachineAccess> {
        Ok(MachineAccess {
            password: self.0,
            ..Default::default()
        })
    }
    fn suspend(&self, _: &str) -> Result<()> {
        unreachable!()
    }
}

fn machine() -> Result<Arc<Policy>> {
    Ok(Arc::new(Policy::machine(
        Keys::new()?,
        Permissions::default(),
        Some(PasswordFile::register("machine-only")?),
    )?))
}
fn intro(policy: &Policy, password: Option<PasswordFile>) -> Intro {
    Intro {
        ip: IP,
        owner: OWNER.into(),
        name: "Office".into(),
        mode: Mode::Standby {
            host: policy.keys.as_ref().unwrap().public.clone(),
            permissions: Permissions::default(),
            password,
        },
    }
}
fn service(machine: Arc<Policy>) -> Service {
    Service::new(
        Default::default(),
        Default::default(),
        machine,
        OWNER.into(),
    )
}
fn attach(service: &mut Service, password: Option<PasswordFile>) -> Result<Arc<Ui>> {
    let m = &service.machine;
    let d = DesktopLink::new(intro(m, password), IP, 3, m, OWNER)?;
    let ui = d.ui.clone();
    service.bridge.link = Some(d);
    Ok(ui)
}

#[test]
fn binary_desktop_pipe_preserves_scope_and_rejects_unregistered_payload() -> Result<()> {
    use mini_core::files::{Scope, Wire, MAX_FRAME};
    let scope = Scope {
        epoch: 2,
        id: 3,
        lease: 5,
        token: u64::MAX,
    };
    let packet = scope.packet(Wire::Binary {
        frame: vec![0; MAX_FRAME - 20],
    });
    let data = Notice::Files(11, packet, None).encode()?;
    assert_eq!(data.len(), 9 + MAX_FRAME);
    assert!(Intro::decode(&data).is_err());
    assert!(Notice::decode(&data[..8]).is_err());
    let Notice::Files(11, packet, None) = Notice::decode(&data)? else {
        panic!()
    };
    assert_eq!(packet.scope, scope);
    assert_eq!(Command::Files(11, packet).encode()?, data);
    let Command::Files(11, packet) = Command::decode(&data)? else {
        panic!()
    };
    assert_eq!(packet.scope, scope);
    let ack = scope.packet(Wire::Grant {
        index: 0,
        offset: 32768,
    });
    let bytes = Command::Files(11, ack).encode()?;
    assert!(
        matches!(Notice::decode(&bytes)?, Notice::Files(11,p,None) if p.scope==scope && matches!(p.event,Wire::Grant{index:0,offset:32768}))
    );
    Ok(())
}

#[test]
fn file_tcp_requires_desktop_capability_after_registration() -> Result<()> {
    let model = machine()?;
    let mut link = DesktopLink::new(intro(&model, model.password.clone()), IP, 3, &model, OWNER)?;
    assert!(!link.ui.tcp_files.load(Ordering::Acquire));
    assert!(link.command(Command::Action("FILE_TCP 1".into()))?);
    assert!(link.ui.tcp_files.load(Ordering::Acquire));
    assert!(matches!(link.events.try_recv()?,Notice::Status(s) if s=="FILE_TCP 1"));
    assert!(!link.ui.file_reads.load(Ordering::Acquire));
    assert!(matches!(link.events.try_recv()?,Notice::Status(s) if s=="FILE_READ 1"));
    assert!(link.command(Command::Action("FILE_READ 1".into()))?);
    assert!(link.ui.file_reads.load(Ordering::Acquire));
    Ok(())
}

#[test]
fn desktop_drop_point_is_local_and_legacy_packets_keep_their_shape() -> Result<()> {
    let scope = mini_core::files::Scope {
        epoch: 2,
        id: 1,
        lease: 3,
        token: 4,
    };
    let old = serde_json::json!({"Files":[7,scope.cancel(false)]});
    let notice: Notice = serde_json::from_value(old.clone())?;
    assert!(matches!(notice, Notice::Files(7, _, None)));
    assert_eq!(serde_json::to_value(notice)?, old);
    let point = Notice::Files(
        7,
        scope.packet(mini_core::files::Wire::RequestDrag {}),
        Some((-720, 330)),
    );
    let wire = serde_json::to_value(point)?;
    assert!(wire["Files"][1].get("point").is_none());
    assert!(matches!(
        serde_json::from_value(wire)?,
        Notice::Files(7, _, Some((-720, 330)))
    ));
    Ok(())
}

#[test]
fn one_time_desktop_approval_accepts_routed_ipv4_peers() -> Result<()> {
    let m = machine()?;
    let expected = format!("mr1-{}", "ab".repeat(32));
    let open = |remote| {
        let mut hello = intro(&m, None);
        hello.mode = Mode::Once {
            remote,
            expected: expected.clone(),
        };
        DesktopLink::new(hello, IP, 3, &m, OWNER)
    };
    for remote in [
        Ipv4Addr::new(100, 64, 10, 20),
        Ipv4Addr::new(203, 0, 113, 7),
    ] {
        let desktop = open(remote)?;
        let once = desktop.once.as_ref().unwrap();
        assert_eq!(once.remote, remote);
        assert_eq!(once.expected, expected);
        assert!(desktop.policy.is_none());
    }
    assert!(open(Ipv4Addr::LOCALHOST).is_err());
    Ok(())
}

#[test]
fn desktop_grants_are_scoped_to_owner_host_interface_and_connection() -> Result<()> {
    let m = machine()?;
    let hello = || intro(&m, m.password.clone());
    let mut wrong = hello();
    wrong.owner = "other-account".into();
    assert!(DesktopLink::new(wrong, IP, 3, &m, OWNER).is_err());
    assert!(DesktopLink::new(hello(), IP, 0, &m, OWNER).is_err());
    assert!(DesktopLink::new(hello(), Ipv4Addr::LOCALHOST, 3, &m, OWNER).is_err());
    let mut wrong = hello();
    if let Mode::Standby { host, .. } = &mut wrong.mode {
        *host = Keys::new()?.public;
    }
    assert!(DesktopLink::new(wrong, IP, 3, &m, OWNER).is_err());
    let mut service = service(m.clone());
    let ui = attach(&mut service, m.password.clone())?;
    let none = MachineAccess::default();
    assert!(capabilities(&m, &none, service.bridge.link.as_ref()).is_some());
    let auth = service.auth();
    service.bridge.link = None;
    assert!(!ui.active());
    assert!(capabilities(&m, &none, None).is_none());
    let other = attach(&mut service, m.password.clone())?;
    assert!(!Arc::ptr_eq(auth.ui.as_ref().unwrap(), &other));
    let (c, s) = pair()?;
    assert!(auth.verify(&Gate(true), s, IP).is_err());
    drop(c);
    assert!(other.active());
    Ok(())
}

fn pair() -> Result<(TcpStream, TcpStream)> {
    let bound = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let client = TcpStream::connect(bound.local_addr()?)?;
    Ok((client, bound.accept()?.0))
}
fn login(service: &Service, pass: &str, permit: bool) -> Result<Verified> {
    login_from(service, pass, permit, IP)
}
fn login_from(service: &Service, pass: &str, permit: bool, remote: Ipv4Addr) -> Result<Verified> {
    let (c, s) = pair()?;
    let auth = service.auth();
    thread::scope(|scope| {
        let worker = scope.spawn(move || auth.verify(&Gate(permit), s, remote));
        let result = password_login(c, pass);
        let answer = worker.join().unwrap();
        assert_eq!(result.is_ok(), answer.is_ok());
        answer
    })
}

#[test]
fn locking_expires_tray_but_next_login_uses_only_machine_grants() -> Result<()> {
    let m = machine()?;
    let mut srv = service(m.clone());
    let ui = attach(&mut srv, Some(PasswordFile::register("desktop-only")?))?;
    let old = login(&srv, "desktop-only", true)?;
    assert!(!old.machine && old.controller.ui.is_some());
    assert!(srv.bridge.validate_desktop(&ui, None).is_err());
    assert!(!ui.active() && srv.bridge.link.is_none());
    assert!(!srv.retains(&Gate(true).permitted()?, "password", false, Some(&ui)));
    // Independent sources keep the password rate limiter from masking a
    // policy denial. The original source still has its normal cooldown.
    let peer = |n| Ipv4Addr::new(192, 168, 5, n);
    assert!(login_from(&srv, "desktop-only", true, peer(8)).is_err());
    assert!(login_from(&srv, "machine-only", false, peer(9)).is_err());
    let verified = login_from(&srv, "machine-only", true, peer(10))?;
    assert!(verified.machine && verified.controller.ui.is_none());

    // A delayed failure for the old UI must not remove the unlocked tray.
    let fresh = attach(&mut srv, m.password.clone())?;
    assert!(srv.bridge.validate_desktop(&ui, None).is_err());
    assert!(fresh.active());
    let current = login_from(&srv, "machine-only", true, peer(11))?;
    assert!(current.machine && current.controller.ui.is_some());
    assert!(srv.bridge.validate_desktop(&fresh, Some(4)).is_err());
    assert!(!fresh.active());
    Ok(())
}

#[test]
fn same_password_requires_matching_machine_registration_and_live_permission() -> Result<()> {
    let m = machine()?;
    let mut active = service(m.clone());
    attach(&mut active, m.password.clone())?;
    assert!(login(&active, "machine-only", true)?.machine);
    let mut narrowed = service(m.clone());
    attach(&mut narrowed, m.password.clone())?;
    assert!(!login(&narrowed, "machine-only", false)?.machine);
    let mut changed = service(m.clone());
    attach(&mut changed, Some(PasswordFile::register("machine-only")?))?;
    assert!(!login(&changed, "machine-only", true)?.machine);
    let background = service(m);
    assert!(login(&background, "machine-only", true)?.machine);
    Ok(())
}

#[test]
fn refresh_replaces_logins_and_revokes_only_affected_desktop_grants() -> Result<()> {
    let m = machine()?;
    let mut srv = service(m.clone());
    let ui = attach(&mut srv, m.password.clone())?;
    let old = srv.auth().desktop.unwrap();
    let a = Keys::new()?.public;
    let b = Keys::new()?.public;
    let mut permissions = Permissions::default();
    permissions.grant(&a, "A")?;
    permissions.grant(&b, "B")?;
    let refresh = |serial, permissions, password| {
        Command::Refresh(mini_core::host_policy::DesktopUpdate {
            serial,
            permissions,
            password,
            host: m.keys.as_ref().unwrap().public.clone(),
            locked_methods: None,
        })
    };
    let d = srv.bridge.link.as_mut().unwrap();
    d.command(refresh(
        83,
        permissions.clone(),
        Some(PasswordFile::register("replacement")?),
    ))?;
    assert!(matches!(d.events.try_recv()?, Notice::Status(s) if s=="POLICY_APPLIED 83"));
    assert!(!Arc::ptr_eq(&old, d.policy.as_ref().unwrap()));
    assert!(!login(&srv, "replacement", false)?.machine);
    // Test the old login after the per-source throttle window.
    thread::sleep(Duration::from_secs(1));
    assert!(login(&srv, "machine-only", false).is_err());
    let none = MachineAccess::default();
    assert!(srv.retains(&none, &a, false, Some(&ui)));
    permissions.suspend(&a);
    srv.bridge
        .link
        .as_mut()
        .unwrap()
        .command(refresh(84, permissions, None))?;
    assert!(!srv.retains(&none, &a, false, Some(&ui)));
    assert!(srv.retains(&none, &b, false, Some(&ui)));
    assert!(srv.retains(&none, "password", false, Some(&ui)));
    assert!(!srv.bridge.link.as_ref().unwrap().allows("password"));
    Ok(())
}

#[test]
fn queries_stay_on_same_service_listener_during_approval_and_tray_restarts() -> Result<()> {
    let m = machine()?;
    let mut srv = service(m.clone());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let address = listener.local_addr()?;
    let host = &m.keys.as_ref().unwrap().public;
    srv.listener = Some(Listener {
        socket: Endpoint::Bound(listener),
        announcement: Announcement::access(host, true, false, false),
        discovery: None,
    });
    let mut last = None;
    for i in 0..16 {
        if i % 2 == 0 {
            last = Some(attach(&mut srv, m.password.clone())?);
        } else {
            srv.bridge.link = None;
            assert!(!last.as_ref().unwrap().active());
        }
        srv.advertised = capabilities(&m, &Gate(true).permitted()?, srv.bridge.link.as_ref());
        let mut c = TcpStream::connect(address)?;
        c.set_read_timeout(Some(Duration::from_secs(1)))?;
        c.write_all(&[direct::QUERY])?;
        c.shutdown(std::net::Shutdown::Write)?;
        let (socket, _) = srv.listener.as_ref().unwrap().socket.accept()?;
        srv.queue.push((socket, IP, Instant::now()));
        assert!(srv.consume(false).is_none());
        let mut reply = Vec::new();
        c.read_to_end(&mut reply)?;
        assert_eq!(&reply[..4], b"MRP1");
        let fields: serde_json::Value = serde_json::from_slice(&reply[6..])?;
        assert_eq!(fields["password"], "1");
        assert!(srv
            .bridge
            .link
            .as_ref()
            .is_none_or(|d| d.events.try_recv().is_err()));
    }
    Ok(())
}

#[test]
fn only_exact_approval_and_persistence_acknowledgements_can_grant_trust() -> Result<()> {
    let m = machine()?;
    let mut srv = service(m.clone());
    let ui = attach(&mut srv, m.password.clone())?;
    let key = Keys::new()?.public;
    let desktop = srv.bridge.link.as_mut().unwrap();
    thread::scope(|threads| -> Result<()> {
        let worker = threads.spawn(|| ui.approve(IP, &key, "Office"));
        let Notice::Status(prompt) = desktop.events.recv_timeout(Duration::from_secs(2))? else {
            anyhow::bail!("expected desktop request")
        };
        assert!(prompt.starts_with("APPROVE bind_password "));
        let id = prompt.split_whitespace().last().unwrap();
        desktop.command(Command::Action("TRUST 999999999999999".into()))?;
        desktop.command(Command::Action(format!("TRUST {id}")))?;
        let Notice::Status(persist) = desktop.events.recv_timeout(Duration::from_secs(2))? else {
            anyhow::bail!("expected desktop request")
        };
        assert_eq!(persist, format!("PERSIST {id} {key} Office"));
        assert!(!worker.is_finished());
        desktop.command(Command::Action(format!("SAVED {id}")))?;
        assert_eq!(worker.join().unwrap()?, Approval::Trust);
        Ok(())
    })?;
    Ok(())
}

#[test]
fn tray_detach_does_not_upgrade_or_revoke_machine_sessions() -> Result<()> {
    let m = machine()?;
    let mut srv = service(m.clone());
    let grant = Gate(true).permitted()?;
    let ui = attach(&mut srv, m.password.clone())?;
    assert!(srv.retains(&grant, "password", false, Some(&ui)));
    assert!(srv.retains(&grant, "password", true, Some(&ui)));
    assert!(!srv.retains(&MachineAccess::default(), "password", true, Some(&ui)));
    srv.bridge.close();
    assert!(!srv.retains(&grant, "password", false, Some(&ui)));
    assert!(srv.retains(&grant, "password", true, Some(&ui)));
    assert!(srv.retains(&grant, "password", true, None));
    let new_ui = attach(&mut srv, m.password.clone())?;
    assert!(!srv.retains(&grant, "password", false, Some(&ui)));
    assert!(srv.retains(&grant, "password", false, Some(&new_ui)));
    assert!(!srv.retains(&grant, "request", false, Some(&new_ui)));
    assert!(!srv.retains(&grant, "request", true, Some(&new_ui)));
    Ok(())
}

fn clipboard_control(ui: Option<Arc<Ui>>) -> Control {
    Control {
        display_lease: Default::default(),
        login: None,
        handoff: Mutex::new(Handoff::Streaming),
        ui,
        clipboard_ui: Mutex::new(None),
        admission: desktop_state(),
        lock_allowed: AtomicBool::new(true),
        cancelled: AtomicBool::new(false),
        restarting: AtomicBool::new(false),
        connected: AtomicBool::new(true),
        signaling: Mutex::new(None),
    }
}

#[test]
fn clipboard_recovery_requires_both_registrations_and_a_live_machine_grant() -> Result<()> {
    let m = machine()?;
    let mut srv = service(m.clone());
    let original = attach(&mut srv, m.password.clone())?;
    let control = clipboard_control(Some(original.clone()));
    let allowed = Gate(true).permitted()?;
    let refresh = |control: &Control, srv: &Service, allowed: &MachineAccess, console| {
        control.refresh_clipboard("password", &m, allowed, srv.bridge.link.as_ref(), |_| {
            console
        });
        control.clipboard_ui.lock().unwrap().clone()
    };
    original.tcp_files.store(true, Ordering::Release);
    assert!(refresh(&control, &srv, &allowed, true).is_none());
    srv.bridge.close();
    assert!(!original.active());
    let replacement = attach(&mut srv, m.password.clone())?;
    replacement.clipboard.store(true, Ordering::Release);
    assert!(refresh(&control, &srv, &allowed, true).is_none());
    original.clipboard.store(true, Ordering::Release);
    assert!(refresh(&control, &srv, &allowed, true).is_none());
    replacement.tcp_files.store(true, Ordering::Release);
    assert!(refresh(&control, &srv, &allowed, false).is_none());
    let background = clipboard_control(None);
    assert!(refresh(&background, &srv, &allowed, true).is_none());
    for flag in [&control.lock_allowed, &control.connected] {
        flag.store(false, Ordering::Release);
        assert!(refresh(&control, &srv, &allowed, true).is_none());
        flag.store(true, Ordering::Release);
    }
    assert!(Arc::ptr_eq(
        &refresh(&control, &srv, &allowed, true).unwrap(),
        &replacement
    ));
    assert!(Arc::ptr_eq(control.ui.as_ref().unwrap(), &original));
    assert!(refresh(&control, &srv, &MachineAccess::default(), true).is_none());
    replacement.clipboard.store(false, Ordering::Release);
    assert!(refresh(&control, &srv, &allowed, true).is_none());
    replacement.clipboard.store(true, Ordering::Release);
    assert!(refresh(&control, &srv, &allowed, true).is_some());
    srv.bridge.close();
    assert!(refresh(&control, &srv, &allowed, true).is_none());
    let other = DesktopLink::new(intro(&m, m.password.clone()), IP, 7, &m, OWNER)?;
    other.ui.clipboard.store(true, Ordering::Release);
    other.ui.tcp_files.store(true, Ordering::Release);
    srv.bridge.link = Some(other);
    assert!(refresh(&control, &srv, &allowed, true).is_none());
    let changed = attach(&mut srv, Some(PasswordFile::register("machine-only")?))?;
    changed.clipboard.store(true, Ordering::Release);
    changed.tcp_files.store(true, Ordering::Release);
    assert!(refresh(&control, &srv, &allowed, true).is_none());
    let third = attach(&mut srv, m.password.clone())?;
    third.clipboard.store(true, Ordering::Release);
    third.tcp_files.store(true, Ordering::Release);
    assert!(Arc::ptr_eq(
        &refresh(&control, &srv, &allowed, true).unwrap(),
        &third
    ));
    control.cancelled.store(true, Ordering::Release);
    assert!(refresh(&control, &srv, &allowed, true).is_none());
    Ok(())
}

#[test]
fn clipboard_recovery_rechecks_the_exact_trusted_device() -> Result<()> {
    let host = Keys::new()?;
    let key = Keys::new()?.public;
    let mut grants = Permissions::default();
    grants.grant(&key, "PC")?;
    let m = Policy::machine(host, grants.clone(), None)?;
    let make = || -> Result<DesktopLink> {
        let mut h = intro(&m, None);
        if let Mode::Standby { permissions, .. } = &mut h.mode {
            *permissions = grants.clone();
        }
        let d = DesktopLink::new(h, IP, 3, &m, OWNER)?;
        d.ui.clipboard.store(true, Ordering::Release);
        Ok(d)
    };
    let first = make()?;
    let control = clipboard_control(Some(first.ui.clone()));
    drop(first);
    let mut new = make()?;
    let allowed = MachineAccess {
        devices: [key.clone()].into(),
        password: false,
    };
    control.refresh_clipboard(&key, &m, &allowed, Some(&new), |_| true);
    assert!(control.clipboard_ui.lock().unwrap().is_some());
    Arc::make_mut(new.policy.as_mut().unwrap()).allowed.clear();
    control.refresh_clipboard(&key, &m, &allowed, Some(&new), |_| true);
    assert!(control.clipboard_ui.lock().unwrap().is_none());
    Ok(())
}

#[test]
fn live_media_follows_restarted_clipboard_only_and_discards_old_mailboxes() -> Result<()> {
    let m = machine()?;
    let allowed = Gate(true).permitted()?;
    let mut srv = service(m.clone());
    let original = attach(&mut srv, m.password.clone())?;
    original.clipboard.store(true, Ordering::Release);
    original.tcp_files.store(true, Ordering::Release);
    let control = clipboard_control(Some(original.clone()));
    let mut media = Media::new(original.clone(), 41, true);
    let mut notices = vec![];
    assert!(media.clipboard());
    for _ in 0..3 {
        let previous = srv.bridge.link.as_ref().unwrap().ui.clone();
        srv.bridge.close();
        assert!(!media.clipboard());
        assert!(previous.media.lock().unwrap().is_empty());
        control.refresh_clipboard("password", &m, &allowed, None, |_| unreachable!());
        assert!(!media.switch_clipboard(&control, true, |_| unreachable!())?);
        let fresh = attach(&mut srv, m.password.clone())?;
        let d = srv.bridge.link.as_mut().unwrap();
        d.command(Command::Action("FILE_TCP 1".into()))?;
        d.command(Command::Action("CLIPBOARD ON".into()))?;
        control.refresh_clipboard("password", &m, &allowed, Some(d), |_| true);
        assert!(media.switch_clipboard(&control, true, |m| {
            notices.push(m);
            Ok(())
        })?);
        assert!(media.clipboard());
        assert!(fresh.media.lock().unwrap().contains_key(&41));
        assert!(!media.switch_clipboard(&control, true, |_| unreachable!())?);
        assert!(control.connected.load(Ordering::Acquire));
        assert!(Arc::ptr_eq(control.ui.as_ref().unwrap(), &original));
    }
    assert!(
        matches!(notices.as_slice(),[mini_core::Msg::AudioState{devices,..}] if devices.is_empty())
    );
    Ok(())
}

#[test]
fn enrollment_uses_service_auth_and_can_only_approve_once_without_persistence() -> Result<()> {
    let m = machine()?;
    let mut srv = service(m.clone());
    attach(&mut srv, m.password.clone())?;
    let auth = srv.auth();
    let d = srv.bridge.link.as_mut().unwrap();
    let (c, s) = pair()?;
    let client = Keys::new()?;
    thread::scope(|scope| -> Result<()> {
        let worker = scope.spawn(move || auth.verify(&Gate(true), s, IP));
        let caller = scope.spawn(move || client.request_trust(c, "machine-only", "Office"));
        let Notice::Pin {
            serial,
            commit: None,
            ..
        } = d.events.recv_timeout(Duration::from_secs(6))?
        else {
            anyhow::bail!("missing pin check")
        };
        d.command(Command::Action(format!("PINNED {serial}")))?;
        let Notice::Status(prompt) = d.events.recv_timeout(Duration::from_secs(2))? else {
            anyhow::bail!("missing approval")
        };
        assert!(prompt.starts_with("APPROVE bind_password"));
        d.command(Command::Action(format!(
            "YES {}",
            prompt.split_whitespace().last().unwrap()
        )))?;
        let verified = worker.join().unwrap()?;
        assert!(!verified.machine && verified.grant.is_none());
        assert_eq!(verified.controller.method, "password");
        assert!(caller.join().unwrap()?.1.is_none());
        Ok(())
    })
}
