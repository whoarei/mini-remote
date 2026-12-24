use super::*;

#[test]
fn legacy_greetings_request_upgrade_before_sending() {
    for version in [2, 3, 5] {
        let error = check_ready(&json!({"t":"ready","version":version}), CHAT_VERSION).unwrap_err();
        assert!(error.is::<UpgradeRequired>());
    }
    assert!(check_ready(&json!({"t":"ready","version":4}), CHAT_VERSION).is_ok());
    assert!(!check_ready(&json!({"t":"text"}), CHAT_VERSION)
        .unwrap_err()
        .is::<UpgradeRequired>());
}

#[test]
fn bounded_credit_pause_resume_and_cancel_in_flight() -> Result<()> {
    let root = tempfile::tempdir()?;
    let src = root.path().join("source");
    fs::write(&src, vec![7; 3 * WINDOW as usize])?;
    let mut a = Flow::new(true);
    let mut b = Flow::new(false);
    let emit = |_: Value| {};
    let offer = a.local(json!({"op":"file","path":src}), &emit)?.unwrap();
    let id = offer["id"].clone();
    b.peer(offer, &emit)?;
    assert!(!a.writable());
    let grant = b
        .local(json!({"op":"accept","id":id,"dir":root.path()}), &emit)?
        .unwrap();
    a.peer(grant, &emit)?;
    b.local(json!({"op":"pause","id":id}), &emit)?;
    // Even if all acknowledgements are delayed, exactly one full window
    // can be emitted. Paused receivers issue no additional credit.
    for _ in 0..WINDOW / CHUNK as u64 {
        let frame = next_frame(&mut a, &emit);
        assert_eq!(frame.len(), CHUNK + 17);
        assert!(b.receive(&frame, &emit)?.is_none());
    }
    assert!(!a.writable());
    let grant = b.local(json!({"op":"resume","id":id}), &emit)?.unwrap();
    assert_eq!(grant["offset"], WINDOW);
    a.peer(grant, &emit)?;
    let late = next_frame(&mut a, &emit);
    let cancel = b.local(json!({"op":"cancel","id":id}), &emit)?.unwrap();
    assert!(b.receive(&late, &emit)?.is_none());
    a.peer(cancel, &emit)?;
    assert!(!a.writable() && a.files.is_empty() && b.files.is_empty());
    assert_eq!(fs::read_dir(root.path())?.count(), 1);
    Ok(())
}

#[test]
fn reject_forged_credit_and_invalid_binary_lengths() -> Result<()> {
    let emit = |_: Value| {};
    let mut a = Flow::new(true);
    let offer = a
        .local(
            json!({"op":"file","name":"a","size":WINDOW,"blob":"test"}),
            &emit,
        )?
        .unwrap();
    let id = offer["id"].clone();
    let invalid = json!({"t":"window","id":id,"offset":CHUNK});
    assert_eq!(a.peer(invalid, &emit)?.unwrap()["t"], "cancel");
    assert!(a.receive(&[transfer::DATA; 16], &emit).is_err());
    let root = tempfile::tempdir()?;
    for n in [0, 1, 3, 34, 36] {
        let mut b = Flow::new(false);
        b.peer(json!({"t":"file","id":"3","name":"a","size":3}), &emit)?;
        b.local(json!({"op":"accept","id":"3","dir":root.path()}), &emit)?;
        let mut frame = final_frame("3", 0, b"abc");
        frame.resize(17 + n, 0);
        assert_eq!(b.receive(&frame, &emit)?.unwrap()["t"], "cancel");
        assert_eq!(fs::read_dir(root.path())?.count(), 0);
    }
    Ok(())
}

#[test]
fn virtual_file_batches_retain_order_across_windows() -> Result<()> {
    let src = vec![17; WINDOW as usize + CHUNK + 5];
    let root = tempfile::tempdir()?;
    let mut a = Flow::new(true);
    let mut b = Flow::new(false);
    let requests = RefCell::new(Vec::new());
    let emit = |e: Value| {
        if e["t"] == "read" {
            requests.borrow_mut().push(e)
        }
    };
    let offer = a
        .local(
            json!({"op":"file","name":"clip","size":src.len(),"blob":"f"}),
            &emit,
        )?
        .unwrap();
    let id = offer["id"].clone();
    b.peer(offer, &emit)?;
    a.peer(
        b.local(json!({"op":"accept","id":id,"dir":root.path()}), &emit)?
            .unwrap(),
        &emit,
    )?;
    let mut batches = 0;
    while !a.files.is_empty() {
        assert!(a.writable());
        match a.pump(&emit) {
            None => {
                let read = requests.borrow_mut().pop().unwrap();
                let offset = read["offset"].as_u64().unwrap() as usize;
                let n = read["length"].as_u64().unwrap() as usize;
                assert!(n <= transfer::BATCH);
                batches += 1;
                assert!(!a.writable());
                assert!(a
                    .supply(
                        id.as_str().unwrap(),
                        offset as u64,
                        src[offset..offset + n].to_vec(),
                        &emit
                    )
                    .is_none());
            }
            Some(Outbound::Data(frame)) => {
                if let Some(reply) = b.receive(&frame, &emit)? {
                    a.peer(reply, &emit)?;
                }
            }
            _ => panic!("unexpected cancellation"),
        }
    }
    assert_eq!(batches, src.len().div_ceil(transfer::BATCH));
    assert_eq!(fs::read(root.path().join("clip"))?, src);
    Ok(())
}

#[cfg(windows)]
mod android;

struct Endpoint {
    send: SyncSender<Event>,
    events: Receiver<Value>,
    worker: thread::JoinHandle<Result<()>>,
}

impl Endpoint {
    fn new(socket: TcpStream, caller: bool) -> Self {
        let (send, rx) = mpsc::sync_channel(32);
        let (notify, events) = mpsc::channel();
        let tx = send.clone();
        let worker = thread::spawn(move || {
            run(
                socket,
                caller,
                tx,
                rx,
                &|v| {
                    let _ = notify.send(v);
                },
                None,
                None,
            )
        });
        Self {
            send,
            events,
            worker,
        }
    }
    fn command(&self, request: Value) {
        self.send.send(Event::Local(request)).unwrap();
    }
    fn wait(&self, kind: &str) -> Value {
        loop {
            let e = self
                .events
                .recv_timeout(Duration::from_secs(15))
                .expect("missing transfer event");
            if e["t"] == kind {
                return e;
            }
            assert!(
                matches!(e["t"].as_str(), Some("started" | "progress")),
                "{e}"
            );
        }
    }
}

fn sockets() -> Result<(TcpStream, TcpStream)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let a = TcpStream::connect(listener.local_addr()?)?;
    Ok((a, listener.accept()?.0))
}

#[test]
fn simultaneous_transfers_share_the_encrypted_chat() -> Result<()> {
    let (left, right) = sockets()?;
    let a = Endpoint::new(left, true);
    let b = Endpoint::new(right, false);
    let root = tempfile::tempdir()?;
    let dest = tempfile::tempdir()?;
    a.wait("ready");
    b.wait("ready");
    for (from, to, name, byte) in [(&a, &b, "left", 42), (&b, &a, "right", 45)] {
        let path = root.path().join(name);
        fs::write(&path, vec![byte; WINDOW as usize + 1])?;
        from.command(json!({"op":"file","path":path}));
        from.wait("file");
        assert_eq!(to.wait("file")["name"], name);
    }
    a.command(json!({"op":"accept","id":"2","dir":dest.path()}));
    b.command(json!({"op":"accept","id":"3","dir":dest.path()}));
    for side in [&a, &b] {
        side.wait("done");
        side.wait("done");
    }
    for name in ["left", "right"] {
        assert_eq!(
            fs::read(root.path().join(name))?,
            fs::read(dest.path().join(name))?
        );
    }
    a.command(json!({"op":"close"}));
    a.worker.join().unwrap()?;
    b.worker.join().unwrap()?;
    Ok(())
}

// Optional repeatable throughput check. Delay only the reverse direction so
// acknowledgements arrive 20 ms later without serializing the forward data.
#[test]
#[ignore = "run in release mode with --ignored --nocapture"]
fn loopback_throughput() -> Result<()> {
    for delay in [0, 20] {
        let (left, mut right) = sockets()?;
        if delay > 0 {
            let (mut relay, endpoint) = sockets()?;
            let mut forward = right.try_clone()?;
            let mut output = relay.try_clone()?;
            relay.set_nodelay(true)?;
            right.set_nodelay(true)?;
            thread::spawn(move || {
                let _ = std::io::copy(&mut forward, &mut output);
                let _ = output.shutdown(Shutdown::Write);
            });
            let (tx, rx) = mpsc::sync_channel::<(Instant, Vec<u8>)>(64);
            thread::spawn(move || {
                while let Ok(frame) = read_frame(&mut relay) {
                    if tx
                        .send((Instant::now() + Duration::from_millis(delay), frame))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            thread::spawn(move || {
                for (due, frame) in rx {
                    thread::sleep(due.saturating_duration_since(Instant::now()));
                    if send_frame(&mut right, &frame).is_err() {
                        break;
                    }
                }
            });
            right = endpoint;
        }
        let a = Endpoint::new(left, true);
        let b = Endpoint::new(right, false);
        a.wait("ready");
        b.wait("ready");
        let root = tempfile::tempdir()?;
        let dest = tempfile::tempdir()?;
        let path = root.path().join("sample");
        const MIB: usize = 64;
        fs::write(&path, vec![42; MIB * 1024 * 1024])?;
        a.command(json!({"op":"file","path":path}));
        a.wait("file");
        let offer = b.wait("file");
        let start = Instant::now();
        b.command(json!({"op":"accept","id":offer["id"],"dir":dest.path()}));
        b.wait("done");
        a.wait("done");
        let elapsed = start.elapsed().as_secs_f64();
        println!(
            "Encrypted file: {MIB} MiB, added RTT {delay} ms, {elapsed:.3} s, {:.2} MiB/s",
            MIB as f64 / elapsed
        );
        assert_eq!(
            fs::metadata(dest.path().join("sample"))?.len(),
            offer["size"]
        );
        a.command(json!({"op":"close"}));
        a.worker.join().unwrap()?;
        b.worker.join().unwrap()?;
    }
    Ok(())
}
