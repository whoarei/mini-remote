//! Opt-in emulator peer. Bind only host loopback and use a fresh test identity.
use super::*;

#[test]
#[ignore = "run android/test.ps1 with an isolated emulator"]
fn android_roundtrip() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // Run in a dedicated test process, never mutate another test's user profile.
    ensure!(std::env::var("MINI_REMOTE_TEST_PEER").as_deref() == Ok("1"));
    std::env::set_var("LOCALAPPDATA", dir.path());
    crate::storage::initialize()?;
    let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 58422))?;
    server.set_nonblocking(true)?;
    let accept = || -> Result<Endpoint> {
        let started = Instant::now();
        loop {
            if let Ok((s, _)) = server.accept() {
                s.set_nonblocking(false)?;
                return Ok(Endpoint::new(s, false));
            }
            ensure!(
                started.elapsed() < Duration::from_secs(150),
                "emulator timed out"
            );
            thread::sleep(Duration::from_millis(25));
        }
    };
    println!("ANDROID_PEER_READY");
    // The Android controller must interrupt the pending approval read. A
    // cancelled request must never occupy the host's 45 second prompt window.
    let cancelled = accept()?;
    cancelled.wait("control_request");
    let shown = Instant::now();
    while !cancelled.worker.is_finished() {
        ensure!(
            shown.elapsed() < Duration::from_secs(2),
            "cancel did not reach the host"
        );
        thread::sleep(Duration::from_millis(10));
    }
    cancelled.worker.join().unwrap()?;
    println!("CANCELLED_AFTER_MS {}", shown.elapsed().as_millis());
    let approval = accept()?;
    approval.wait("control_request");
    let last_prompt = Instant::now();
    approval.command(json!({"op":"close"}));
    approval.worker.join().unwrap()?;
    let endpoint = accept()?;
    ensure!(endpoint.wait("ready")["peer"].is_string());
    assert_eq!(endpoint.wait("text")["text"], "来自 Android");
    endpoint.command(json!({"op":"text","text":"来自 Windows"}));
    endpoint.wait("text");
    let offer = endpoint.wait("file");
    let second = endpoint.wait("file");
    let destination = tempfile::tempdir()?;
    endpoint.command(json!({"op":"accept","id":offer["id"],"dir":destination.path()}));
    let saved = endpoint.wait("done");
    let file = Path::new(saved["path"].as_str().unwrap());
    let data = std::fs::read(file)?;
    ensure!(data.len() == 1_048_613 && data.iter().enumerate().all(|(i, b)| *b == (i % 251) as u8));
    endpoint.command(json!({"op":"accept","id":second["id"],"dir":destination.path()}));
    let batch = endpoint.wait("done");
    let other = std::fs::read(batch["path"].as_str().unwrap())?;
    ensure!(other.len() == data.len() * 8 && other.chunks(data.len()).all(|part| part == data));
    for event in ["cancel", "done"] {
        endpoint.command(json!({"op":"file","path":file}));
        endpoint.wait("file");
        endpoint.wait(event);
    }
    endpoint.command(json!({"op":"close"}));
    endpoint.worker.join().unwrap()?;

    // The production prompt limiter requires three seconds between requests.
    let control = TcpListener::bind((Ipv4Addr::LOCALHOST, 58421))?;
    control.set_nonblocking(true)?;
    let confirmation = accept()?;
    let request = confirmation.wait("control_request");
    ensure!(last_prompt.elapsed() >= Duration::from_secs(3));
    let ticket = crate::watch::token();
    confirmation.command(json!({"op":"permit_control","key":ticket}));
    confirmation.worker.join().unwrap()?;
    let started = Instant::now();
    loop {
        if let Ok((stream, _)) = control.accept() {
            stream.set_nonblocking(false)?;
            let link = request::accept(stream, &ticket, request["peer"].as_str().unwrap())?;
            ensure!(link.identity().is_some());
            return Ok(());
        }
        ensure!(started.elapsed() < Duration::from_secs(6));
        thread::sleep(Duration::from_millis(15));
    }
}
