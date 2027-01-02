use super::*;
use crate::Msg;
use std::{fs, time::Duration};

const SCOPE: Scope = Scope {
    epoch: 7,
    id: 2,
    lease: 3,
    token: u64::MAX,
};

fn next(job: &Transfer) -> Update {
    job.output.recv_timeout(Duration::from_secs(5)).unwrap()
}
fn packet(job: &Transfer) -> Packet {
    loop {
        match next(job) {
            Update::Progress(p) => assert!(p.bytes <= p.size && p.percent() < 100),
            Update::Send(packet) => {
                if let Some(bytes) = packet.binary().unwrap() {
                    return Packet::from_binary(&bytes).unwrap();
                }
                let data = serde_json::to_vec(&Msg::Files { packet }).unwrap();
                assert!(data.len() <= 8192);
                let Msg::Files { packet } = serde_json::from_slice(&data).unwrap() else {
                    panic!()
                };
                return packet;
            }
            _ => panic!("unexpected transfer result"),
        }
    }
}

#[test]
fn binary_frames_are_scoped_bounded_and_not_json() -> Result<()> {
    let block = SCOPE.packet(Wire::Binary {
        frame: vec![DATA; MAX_FRAME - SCOPE_BYTES],
    });
    let raw = block.binary()?.unwrap();
    assert_eq!(raw.len(), MAX_FRAME);
    let decoded = Packet::from_binary(&raw)?;
    assert_eq!(decoded.scope, SCOPE);
    assert_eq!(decoded.binary()?.unwrap(), raw);
    assert!(serde_json::to_vec(&block).is_err());
    assert!(serde_json::from_str::<Wire>(r#"{"kind":"binary","frame":[0]}"#).is_err());
    assert!(Packet::from_binary(&raw[..SCOPE_BYTES + HEADER - 1]).is_err());
    let mut bad = raw.clone();
    bad[8..12].fill(0);
    assert!(Packet::from_binary(&bad).is_err());
    let mut bad = raw.clone();
    bad[SCOPE_BYTES] = 1;
    assert!(Packet::from_binary(&bad).is_err());
    let mut bad = raw;
    bad.push(0);
    assert!(Packet::from_binary(&bad).is_err());
    Ok(())
}

#[test]
fn tcp_grants_are_bounded_and_never_sent_as_json() -> Result<()> {
    let grant = SCOPE.packet(Wire::Grant {
        index: 2,
        offset: CHUNK as u64,
    });
    assert!(serde_json::to_vec(&grant).is_err());
    let mut data = grant.binary()?.unwrap();
    assert_eq!(data.len(), SCOPE_BYTES + HEADER);
    assert!(
        matches!(Packet::from_binary(&data)?.event, Wire::Grant{index:2,offset} if offset==CHUNK as u64)
    );
    data.push(0);
    assert!(Packet::from_binary(&data).is_err());
    Ok(())
}

#[test]
fn clipboard_reads_are_deferred_cached_and_revocable() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("sample.bin");
    let bytes = (0..CHUNK + 9).map(|i| i as u8).collect::<Vec<_>>();
    fs::write(&path, &bytes)?;
    let sender = Transfer::send(SCOPE, Mode::Copy, vec![path])?;
    let (receiver, selection) = Transfer::defer(packet(&sender))?;
    assert_eq!(
        selection.items(),
        &[("sample.bin".into(), bytes.len() as u64)]
    );
    assert_eq!(selection.read(0, bytes.len() as u64, &mut [0; 1])?, 0);
    assert!(selection.read(1, 0, &mut [0; 1]).is_err());
    assert!(receiver.output.try_recv().is_err());

    // Seek across a chunk boundary. Only the two touched blocks are needed.
    let files = selection.clone();
    let read = std::thread::spawn(move || {
        let mut buf = [0; 12];
        let n = files.read(0, CHUNK as u64 - 3, &mut buf).unwrap();
        assert_eq!(n, buf.len());
        buf
    });
    for offset in [0, CHUNK as u64] {
        let request = packet(&receiver);
        assert!(matches!(request.event, Wire::Read { index: 0, offset: at } if at == offset));
        assert!(serde_json::to_vec(&request).is_err());
        assert!(sender.push(request));
        assert!(receiver.push(packet(&sender)));
    }
    assert_eq!(read.join().unwrap(), bytes[CHUNK - 3..]);
    let mut repeated = [0; 6];
    assert_eq!(selection.read(0, CHUNK as u64, &mut repeated)?, 6);
    assert_eq!(repeated, bytes[CHUNK..CHUNK + 6]);
    assert!(receiver.output.try_recv().is_err());
    selection.revoke();
    assert!(selection.read(0, 0, &mut repeated).is_err());
    assert!(!selection.save());
    Ok(())
}

#[test]
fn clipboard_rejects_corrupted_block_before_returning_any_bytes() -> Result<()> {
    let offer = SCOPE.packet(Wire::Offer {
        mode: Mode::Copy,
        items: vec![("sample.bin".into(), 1)],
    });
    let (receiver, selection) = Transfer::defer(offer)?;
    let read = std::thread::spawn(move || {
        let mut buf = [42];
        assert!(selection.read(0, 0, &mut buf).is_err());
        assert_eq!(buf, [42]);
    });
    assert!(matches!(
        packet(&receiver).event,
        Wire::Read {
            index: 0,
            offset: 0
        }
    ));
    assert!(receiver.push(SCOPE.packet(Wire::Binary {
        frame: vec![0; HEADER + 1 + 32]
    })));
    read.join().unwrap();
    Ok(())
}

#[test]
fn cancel_binary_copy_does_not_commit_a_partial_file() -> Result<()> {
    let dest = tempfile::tempdir()?;
    let dir = dest.path().to_owned();
    let offer = SCOPE.packet(Wire::Offer {
        mode: Mode::Copy,
        items: vec![("copy".into(), WINDOW)],
    });
    let rx = Transfer::accept_in(offer, move || Ok(dir))?;
    assert!(matches!(packet(&rx).event, Wire::Grant { offset: 0, .. }));
    for i in 0..8_u64 {
        let mut frame = vec![0; HEADER + CHUNK];
        frame[9..HEADER].copy_from_slice(&(i * CHUNK as u64).to_be_bytes());
        assert!(rx.push(SCOPE.packet(Wire::Binary { frame })));
    }
    assert!(matches!(packet(&rx).event,Wire::Grant{offset,..} if offset==super::super::ACK));
    rx.shutdown();
    assert!(fs::read_dir(dest.path())?.next().is_none());
    Ok(())
}

#[test]
fn binary_paste_runs_across_windows_and_file_boundaries() -> Result<()> {
    let src = tempfile::tempdir()?;
    let dst = tempfile::tempdir()?;
    let mut paths = vec![];
    for (name, size) in [
        ("many", CHUNK * (MAX_IN_FLIGHT * 2 + 1) + 23),
        ("exact", CHUNK),
        ("empty", 0),
    ] {
        let path = src.path().join(name);
        fs::write(&path, vec![0x9b; size])?;
        paths.push(path);
    }
    let tx = Transfer::send(SCOPE, Mode::Paste, paths.clone())?;
    let dir = dst.path().to_owned();
    let rx = Transfer::accept_in(packet(&tx), move || Ok(dir))?;
    let mut blocks = 0;
    let mut peak = 0;
    let mut saved = None;
    let mut acknowledged = 0;
    let begin = Instant::now();
    while saved.is_none() {
        assert!(begin.elapsed() < Duration::from_secs(10));
        match rx.output.try_recv() {
            Ok(Update::Send(grant)) => {
                let Wire::Grant { offset, .. } = grant.event else {
                    panic!()
                };
                if offset == 0 {
                    blocks = 0;
                }
                acknowledged = offset;
                assert!(tx.push(grant));
            }
            Ok(Update::Saved(paths)) => saved = Some(paths),
            Ok(Update::Progress(_)) | Err(TryRecvError::Empty) => {}
            _ => panic!("receiver failed"),
        }
        match tx.output.try_recv() {
            Ok(Update::Send(block)) => {
                let bytes = block.binary()?.unwrap();
                assert!(bytes.len() <= MAX_FRAME);
                if blocks == 0 {
                    let mut late = Packet::from_binary(&bytes)?;
                    late.scope.token -= 1;
                    assert!(rx.push(late));
                }
                assert!(rx.push(Packet::from_binary(&bytes)?));
                blocks += 1;
                peak = peak.max(blocks * CHUNK as u64 - acknowledged);
            }
            Ok(Update::Progress(_)) | Err(TryRecvError::Empty) => {}
            _ => panic!("sender failed"),
        }
        std::thread::yield_now();
    }
    assert!(peak <= WINDOW);
    let saved = saved.unwrap();
    assert_eq!(saved.len(), paths.len());
    for (a, b) in paths.iter().zip(&saved) {
        assert_eq!(fs::read(a)?, fs::read(b)?);
    }
    assert!(tx.push(SCOPE.packet(Wire::Done { pasted: true })));
    assert!(matches!(next(&tx), Update::Finished { pasted: true }));
    Ok(())
}

#[test]
fn binary_rejects_wrong_lane_offset_and_digest() -> Result<()> {
    for kind in 0..3 {
        let dst = tempfile::tempdir()?;
        let dir = dst.path().to_owned();
        let offer = SCOPE.packet(Wire::Offer {
            mode: Mode::Copy,
            items: vec![("received".into(), 1)],
        });
        let rx = Transfer::accept_in(offer, move || Ok(dir))?;
        assert!(matches!(packet(&rx).event, Wire::Grant { offset: 0, .. }));
        let mut frame = vec![0; HEADER + 1 + 32];
        if kind == 1 {
            frame[HEADER - 1] = 1;
        }
        let event = if kind == 0 {
            Wire::Grant {
                index: 0,
                offset: 0,
            }
        } else {
            Wire::Binary { frame }
        };
        assert!(rx.push(SCOPE.packet(event)));
        assert!(matches!(next(&rx), Update::Stopped { failed: true }));
        assert!(fs::read_dir(dst.path())?.next().is_none());
    }
    Ok(())
}

#[test]
fn window_and_final_digest_across_file_boundaries() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("in");
    fs::create_dir(&dir)?;
    let bytes = vec![0xab; WINDOW as usize + 257];
    let file = tmp.path().join("报告.bin");
    let empty = tmp.path().join("空.txt");
    fs::write(&file, &bytes)?;
    fs::write(&empty, [])?;
    fs::write(dir.join("报告.bin"), b"keep")?;
    let sender = Transfer::send(SCOPE, Mode::Paste, vec![file, empty])?;
    let offer = packet(&sender);
    let dest = dir.clone();
    let receiver = Transfer::accept_in(offer, move || Ok(dest))?;
    assert!(sender.push(packet(&receiver)));
    for _ in 0..MAX_IN_FLIGHT {
        assert!(receiver.push(packet(&sender)));
    }
    assert!(sender
        .output
        .recv_timeout(Duration::from_millis(20))
        .is_err());
    assert!(sender.push(packet(&receiver)));
    assert!(receiver.push(packet(&sender)));
    loop {
        let grant = packet(&receiver);
        let second = matches!(grant.event, Wire::Grant { index: 1, .. });
        assert!(sender.push(grant));
        if second {
            break;
        }
    }
    assert!(receiver.push(packet(&sender)));
    let Update::Saved(paths) = next(&receiver) else {
        panic!()
    };
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0].file_name().unwrap(), "报告 (1).bin");
    assert_eq!(fs::read(&paths[0])?, bytes);
    assert!(fs::read(&paths[1])?.is_empty());
    assert_eq!(fs::read(dir.join("报告.bin"))?, b"keep");
    assert!(sender.push(SCOPE.packet(Wire::Done { pasted: true })));
    assert!(matches!(next(&sender), Update::Finished { pasted: true }));
    Ok(())
}

#[test]
fn positioned_transfer_uses_only_receiver_selected_folders() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let file = tmp.path().join("sample.txt");
    fs::write(&file, b"source bytes")?;
    for mode in [
        Mode::DropAt {
            screen: 2,
            x: 127,
            y: 65535,
        },
        Mode::DragOut,
    ] {
        let destination = tempfile::tempdir()?;
        let dir = destination.path().to_owned();
        let source = file.clone();
        let sender = if mode == Mode::DragOut {
            Transfer::drag_source(SCOPE, move || Ok(vec![source]))?
        } else {
            Transfer::send(SCOPE, mode, vec![source])?
        };
        let offer = packet(&sender);
        assert!(matches!(offer.event, Wire::Offer { mode: actual, .. } if actual == mode));
        assert!(!serde_json::to_string(&offer)?
            .contains(tmp.path().file_name().unwrap().to_str().unwrap()));
        let receiver = Transfer::accept_in(offer, move || Ok(dir))?;
        assert!(sender.push(packet(&receiver)));
        assert!(receiver.push(packet(&sender)));
        let Update::Saved(paths) = next(&receiver) else {
            panic!("expected a saved file");
        };
        assert_eq!(
            fs::canonicalize(&paths[0])?,
            fs::canonicalize(destination.path().join("sample.txt"))?
        );
        assert_eq!(fs::read(&paths[0])?, b"source bytes");
        assert_eq!(fs::read(&file)?, b"source bytes");
    }
    assert!(serde_json::from_str::<Wire>(r#"{"kind":"request_drag","path":"/other"}"#).is_err());
    Ok(())
}

#[test]
fn invalid_offers_and_stale_scopes() {
    assert!(!SCOPE.matches(8, 2, Some(3)));
    assert!(!SCOPE.matches(7, 1, Some(3)));
    assert!(!SCOPE.matches(7, 2, None));
    assert!(!SCOPE.matches(7, 2, Some(4)));
    for items in [
        vec![],
        vec![("x".to_owned(), 0); 17],
        vec![("../out".to_owned(), 1)],
        vec![(r"C:\example".to_string(), 1)],
        vec![("nul.jpg".to_owned(), 1)],
        vec![("max".to_owned(), crate::chat::MAX_SIZE + 1)],
    ] {
        let offer = SCOPE.packet(Wire::Offer {
            mode: Mode::Drop,
            items,
        });
        assert!(
            Transfer::accept_in(offer, || panic!("invalid offer accessed filesystem")).is_err()
        );
    }
}

#[test]
fn damaged_or_cancelled_download_never_commits() -> Result<()> {
    for cancel in [true, false] {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().to_owned();
        let offer = SCOPE.packet(Wire::Offer {
            mode: Mode::Copy,
            items: vec![("test".into(), 1)],
        });
        let receiver = Transfer::accept_in(offer, move || Ok(path))?;
        let grant = packet(&receiver);
        assert!(matches!(grant.event, Wire::Grant { offset: 0, .. }));
        let stale = Scope {
            epoch: SCOPE.epoch + 1,
            ..SCOPE
        };
        assert!(receiver.push(stale.cancel(false)));
        if !cancel {
            let frame = vec![0; HEADER + 1 + 32];
            assert!(receiver.push(SCOPE.packet(Wire::Binary { frame })));
            assert!(matches!(next(&receiver), Update::Stopped { failed: true }));
        }
        drop(receiver);
        let start = Instant::now();
        while fs::read_dir(tmp.path())?.next().is_some() {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(())
}
