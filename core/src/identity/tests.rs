use super::*;
use std::{sync::mpsc, thread};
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
