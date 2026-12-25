use super::*;

#[test]
fn mobile_connection_codes_are_only_address_and_identity() -> Result<()> {
    let device = id(&[0x23; 32]);
    let public = format!("mini-remote:identity:1:{}", "23".repeat(32));
    assert_eq!(read_connection_code(&public)?, (None, device.clone()));
    let code = format!("mini-remote:connect:1:192.168.1.9:{device}");
    assert_eq!(
        read_connection_code(&code)?,
        (Some("192.168.1.9".parse()?), device)
    );
    assert!(!qr_png(&code)?.is_empty());
    for bad in [
        code.replace("192.168.1.9", "127.0.0.1"),
        code.replace("mr1-", "mr2-"),
        format!("{code}:secret"),
        public.replace(":1:", ":2:"),
        "https://localhost".into(),
    ] {
        assert!(read_connection_code(&bad).is_err());
    }
    Ok(())
}
use std::{sync::mpsc, thread};
#[cfg(windows)]
#[test]
fn machine_identity_survives_without_a_profile_and_keeps_only_selected_pins() -> Result<()> {
    // Run in a fresh process. No service snapshot or test environment can
    // affect an unrelated test or a developer's real desktop credentials.
    if std::env::var_os("MINI_TEST_PROFILELESS").is_none() {
        let tmp = tempfile::tempdir()?;
        let status=std::process::Command::new(std::env::current_exe()?)
            .args(["--exact","identity::tests::machine_identity_survives_without_a_profile_and_keeps_only_selected_pins"])
            .env("MINI_TEST_PROFILELESS","1").env("LOCALAPPDATA",tmp.path()).status()?;
        ensure!(status.success());
        return Ok(());
    }
    let owner = initialize()?;
    let host = "aa".repeat(32);
    let active = "bb".repeat(32);
    let other = "cc".repeat(32);
    let first = relation(&host, &active, true)?;
    let second = relation(&host, &other, true)?;
    let peer = id(&[8; 32]);
    with(&local()?, false, true, |v| {
        for rel in [&first, &second] {
            v.links.insert(
                rel.clone(),
                Link {
                    peer: peer.clone(),
                    committed: true,
                },
            );
        }
        v.mark(&peer, "binding")
    })?;
    let empty = service_snapshot(&host, &[])?;
    ensure!(empty["links"].as_object().unwrap().is_empty());
    ensure!(empty["verified"].as_object().unwrap().is_empty());
    let value = service_snapshot(&host, &[active])?;
    ensure!(value["links"].as_object().unwrap().len() == 1);
    use_service_snapshot(value)?;
    std::env::remove_var("LOCALAPPDATA");
    assert_eq!(current()?, owner);
    assert_eq!(pinned(&first)?, Some(peer.clone()));
    assert_eq!(pinned(&second)?, None);
    assert!(unverify(&peer).is_err());
    Ok(())
}
#[test]
fn concurrent_start_corruption_and_loss() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("identity");
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let p = path.clone();
            thread::spawn(move || with(&p, true, false, |v| Ok(v.owner.clone())))
        })
        .collect();
    let owner = workers
        .into_iter()
        .map(|w| w.join().unwrap().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(owner.len(), 1);
    let file = path.join("device.bin");
    fs::write(&file, b"corrupt")?;
    assert!(with(&path, true, false, |_| Ok(())).is_err());
    assert_eq!(fs::read(&file)?, b"corrupt");
    fs::remove_file(&file)?;
    assert!(with(&path, true, false, |_| Ok(())).is_err());
    assert!(!file.exists());
    Ok(())
}
#[test]
fn proofs_bind_both_roles_channel_and_target() -> Result<()> {
    let root = tempfile::tempdir()?;
    let a = root.path().join("a/identity");
    let b = root.path().join("b/identity");
    let first = with(&a, true, false, |v| Ok(v.owner.clone()))?;
    let second = with(&b, true, false, |v| Ok(v.owner.clone()))?;
    let exchange = |expected: &str, hash: u8, tag: &'static [u8]| {
        let (at, br) = mpsc::channel::<Vec<u8>>();
        let (bt, ar) = mpsc::channel::<Vec<u8>>();
        let b = b.clone();
        let worker = thread::spawn(move || {
            authenticate_at(&b, false, &[hash; 32], tag, "", move |data| {
                bt.send(data.to_vec())?;
                Ok(br.recv()?)
            })
        });
        let client = authenticate_at(&a, true, &[7; 32], b"chat", expected, move |data| {
            at.send(data.to_vec())?;
            Ok(ar.recv()?)
        });
        (client, worker.join().unwrap())
    };
    let (caller, server) = exchange(&second, 7, b"chat");
    let caller = caller?;
    assert_eq!(caller.id, second);
    assert_eq!(server?.id, first);
    assert!(!caller.verified);
    assert!(exchange(&first, 7, b"chat").0.is_err());
    assert!(exchange(&second, 8, b"chat").0.is_err());
    assert!(exchange(&second, 7, b"watch").0.is_err());
    let key = SigningKey::from_bytes(&[1; 32]);
    let sig = proof(&key, 1, &[7; 32]);
    assert!(check(&key.verifying_key(), 0, &[7; 32], &sig).is_err());
    assert!(check(&key.verifying_key(), 1, &[8; 32], &sig).is_err());
    Ok(())
}

#[test]
fn interrupted_rebuild_and_explicit_verification() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path().join("identity");
    let peer = id(&[7; 32]);
    let old = with(&dir, true, true, |v| {
        v.mark(&peer, "binding")?;
        v.links.insert(
            "in/test".into(),
            Link {
                peer: peer.clone(),
                committed: true,
            },
        );
        v.rotate = true;
        Ok(v.owner.clone())
    })?;
    let anchor = home.path().join("identity-id");
    publish(&anchor, format!("{old}\n{}", id(&[8; 32])).as_bytes(), true)?;
    assert!(with(&dir, false, false, |_| Ok(())).is_err());
    let next = with(&dir, true, true, |v| {
        assert_ne!(old, v.owner);
        assert!(v.verified.is_empty());
        assert!(v.mark(&peer, "binding").is_err());
        v.mark(&peer, "code")?;
        assert!(v.suspended.is_empty());
        Ok(v.owner.clone())
    })?;
    assert_eq!(fs::read_to_string(anchor)?, next);
    with(&dir, true, false, |v| {
        assert_eq!(v.owner, next);
        Ok(())
    })
}
