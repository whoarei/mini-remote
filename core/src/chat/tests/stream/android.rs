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
                started.elapsed() < Duration::from_secs(55),
                "emulator timed out"
            );
            thread::sleep(Duration::from_millis(25));
        }
    };
    println!("ANDROID_PEER_READY");
    let approval = accept()?;
    approval.wait("control_request");
    approval.command(json!({"op":"close"}));
    approval.worker.join().unwrap()?;
    let endpoint = accept()?;
    ensure!(endpoint.wait("ready")["peer"].is_string());
    assert_eq!(endpoint.wait("text")["text"], "来自 Android");
    endpoint.command(json!({"op":"text","text":"来自 Windows"}));
    endpoint.wait("text");
    let offer = endpoint.wait("file");
    let destination = tempfile::tempdir()?;
    endpoint.command(json!({"op":"accept","id":offer["id"],"dir":destination.path()}));
    let saved = endpoint.wait("done");
    let file = Path::new(saved["path"].as_str().unwrap());
    let data = std::fs::read(file)?;
    ensure!(data.len() == 1_048_613 && data.iter().enumerate().all(|(i, b)| *b == (i % 251) as u8));
    for event in ["cancel", "done"] {
        endpoint.command(json!({"op":"file","path":file}));
        endpoint.wait("file");
        endpoint.wait(event);
    }
    endpoint.command(json!({"op":"close"}));
    endpoint.worker.join().unwrap()
}
