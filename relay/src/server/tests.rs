use super::*;
use crate::Registration;
use std::sync::atomic::AtomicBool;

struct Lab {
    hosts: [Host; 2],
    running: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Lab {
    fn start() -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr()?.port());
        let hosts = [Host::generate(addr)?, Host::generate(addr)?];
        let server = Relay::new(hosts.clone())?;
        let running = Arc::new(AtomicBool::new(true));
        let live = running.clone();
        let worker = thread::spawn(move || {
            while let Ok((socket, _)) = listener.accept() {
                if !live.load(Ordering::Acquire) {
                    break;
                }
                server.dispatch(socket);
            }
        });
        Ok(Self {
            hosts,
            running,
            worker: Some(worker),
        })
    }
}
impl Drop for Lab {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        let _ = TcpStream::connect(self.hosts[0].address());
        self.worker.take().unwrap().join().unwrap();
    }
}
#[track_caller]
fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(start.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn code_type_syntax_and_route_separation() -> Result<()> {
    let host = Host::generate("192.0.2.1:47324".parse()?)?;
    let viewer = host.join();
    assert!(host.code().parse::<Host>()?.join().code() == viewer.code());
    assert!(viewer.code().parse::<Join>()?.route() == viewer.route());
    assert!(host.code().parse::<Join>().is_err());
    assert!(viewer.code().parse::<Host>().is_err());
    assert!(Relay::new([host.clone(), host.clone()]).is_err());
    for invalid in [
        "0.0.0.0:47324",
        "224.0.0.1:1",
        "10.1.1.1:0",
        "[::1]:47324",
        "127.0.0.1:99999",
    ] {
        let value = host.code().replace("192.0.2.1:47324", invalid);
        let error = value.parse::<Host>().err().unwrap();
        assert!(!error.to_string().contains(&value));
    }
    assert!(format!("{HOST_PREFIX}192.0.2.1:1:{}", "A".repeat(43))
        .parse::<Host>()
        .is_err());
    assert!(format!("{} ", host.code()).parse::<Host>().is_err());
    Ok(())
}

#[test]
fn isolated_pairs_transfer_both_ways_and_disconnect_independently() -> Result<()> {
    let lab = Lab::start()?;
    let [host, other] = &lab.hosts;
    assert!(!host.online()?);
    let mut slot = None;
    Registration::update(&mut slot, Some(host), &[Ipv4Addr::LOCALHOST]);
    let listener = slot.as_ref().unwrap();
    let online = || until(|| host.online().ok().filter(|v| *v));
    online();
    assert!(other.join().connect(|_| Ok(())).is_err());
    assert!(host.online()?);
    let mut peers = Vec::new();
    for _ in 0..3 {
        let viewer = host.join().connect(|_| Ok(()))?;
        let server = until(|| listener.accept());
        peers.push((server, viewer));
        online();
    }
    drop(slot);
    for (i, (mut server, mut viewer)) in peers.into_iter().enumerate() {
        let frame = vec![i as u8; 256 * 1024];
        thread::scope(|threads| -> Result<()> {
            let sender = threads.spawn(|| server.write_all(&frame));
            let mut data = vec![0; frame.len()];
            viewer.read_exact(&mut data)?;
            ensure!(frame == data);
            sender.join().unwrap()?;
            Ok(())
        })?;
        viewer.write_all(b"ack")?;
        let mut ack = [0; 3];
        server.read_exact(&mut ack)?;
        assert_eq!(&ack, b"ack");
        drop(server);
        assert!(!matches!(viewer.read(&mut ack), Ok(1..)));
    }
    Ok(())
}

#[test]
fn server_rejects_unknown_key_role_confusion_and_replayed_proof() -> Result<()> {
    let lab = Lab::start()?;
    let host = &lab.hosts[0];
    let join = host.join();
    let mut wrong = connect(host.addr, None)?;
    assert!(authenticate(&mut wrong, HOST, join.route(), &join.key).is_err());
    assert!(Host::generate(host.addr)?.online().is_err());
    let mut hello = [0; HELLO_LEN];
    hello[..4].copy_from_slice(MAGIC);
    hello[4] = HOST;
    hello[5..21].copy_from_slice(&join.route());
    let open = || -> Result<(TcpStream, [u8; 64])> {
        let mut socket = connect(host.addr, None)?;
        socket.write_all(&hello)?;
        let mut response = [0; 64];
        socket.read_exact(&mut response)?;
        Ok((socket, response))
    };
    let (mut a, reply) = open()?;
    let proof = mac(&host.key, b"client", &[&hello, &reply[..32]])
        .finalize()
        .into_bytes();
    a.write_all(&proof)?;
    assert_eq!(byte(&mut a)?, WAIT);
    let (mut b, next) = open()?;
    assert_ne!(reply[..32], next[..32]);
    b.write_all(&proof)?;
    assert!(byte(&mut b).is_err());
    let mut duplicate = connect(host.addr, None)?;
    authenticate(&mut duplicate, HOST, join.route(), &host.key)?;
    assert_eq!(byte(&mut duplicate)?, BUSY);
    assert!(host.online()?);
    Ok(())
}

#[test]
fn admission_caps_recover_when_permits_drop() {
    let count = Arc::default();
    let p = Permit::take(&count, 1).unwrap();
    assert!(Permit::take(&count, 1).is_none());
    drop(p);
    assert!(Permit::take(&count, 1).is_some());
}

#[test]
fn closing_registration_removes_the_route_and_allows_fresh_registration() -> Result<()> {
    let lab = Lab::start()?;
    let host = &lab.hosts[0];
    let mut slot = None;
    for _ in 0..2 {
        Registration::update(&mut slot, Some(host), &[Ipv4Addr::LOCALHOST]);
        until(|| host.online().ok().filter(|v| *v));
        Registration::update(&mut slot, None, &[]);
        until(|| host.online().ok().filter(|v| !*v));
        assert!(host.join().connect(|_| Ok(())).is_err());
    }
    Ok(())
}

#[test]
fn full_room_rejects_extra_viewer_and_recovers_when_one_leaves() -> Result<()> {
    let lab = Lab::start()?;
    let host = &lab.hosts[0];
    let mut slot = None;
    Registration::update(&mut slot, Some(host), &[Ipv4Addr::LOCALHOST]);
    let parked = slot.as_ref().unwrap();
    let online = || until(|| host.online().ok().filter(|v| *v));
    let mut pairs = Vec::new();
    for _ in 0..MAX_SESSIONS {
        online();
        let viewer = host.join().connect(|_| Ok(()))?;
        let socket = until(|| parked.accept());
        pairs.push((socket, viewer));
    }
    online();
    let rejected = host.join().connect(|_| Ok(())).unwrap_err();
    assert!(rejected
        .downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == io::ErrorKind::NotConnected));
    assert!(parked.accept().is_none());
    for (i, (s, _)) in pairs.iter_mut().enumerate() {
        s.write_all(&[i as u8])?;
    }
    for (i, (_, viewer)) in pairs.iter_mut().enumerate() {
        assert_eq!(byte(viewer)?, i as u8);
    }
    pairs.pop();
    online();
    let _viewer = host.join().connect(|_| Ok(()))?;
    let _socket = until(|| parked.accept());
    Ok(())
}
