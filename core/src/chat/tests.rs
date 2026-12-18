use super::*;
use sha2::{Digest, Sha256};
use transfer::{CHUNK, WINDOW};
mod stream;

fn next_frame(flow: &mut Flow, emit: &dyn Fn(Value)) -> Vec<u8> {
    match flow.pump(emit) {
        Some(Outbound::Data(frame)) => frame,
        _ => panic!("expected binary data"),
    }
}

fn final_frame(id: &str, offset: u64, data: &[u8]) -> Vec<u8> {
    let mut frame = vec![transfer::DATA];
    frame.extend_from_slice(&id.parse::<u64>().unwrap().to_be_bytes());
    frame.extend_from_slice(&offset.to_be_bytes());
    frame.extend_from_slice(data);
    frame.extend_from_slice(&Sha256::digest(data));
    frame
}

use std::{cell::RefCell, fs};
#[test]
fn reject_unsafe_names() {
    for name in [
        "",
        "..",
        "../bad",
        "x/y",
        "a\\b",
        "C:evil",
        "bad.txt:ads",
        "foo. ",
        "CON.txt",
        "lpt1",
        "com².txt",
        "abc\u{202e}txt",
    ] {
        assert!(!valid_name(name), "{name}");
    }
    assert!(valid_name("仓库 · 文档 1.pdf"));
    assert!(Job::new("huge".into(), MAX_SIZE + 1, false).is_err());
    let mut f = Flow::new(true);
    assert!(f
        .peer(json!({"t":"screen","id":"1","screen":1}), &|_| panic!())
        .is_err());
}
#[test]
fn encrypted_roundtrip_and_replay() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let mut c = handshake(listener.accept().unwrap().0, false, None).unwrap();
        let frame = read_frame(&mut c.socket).unwrap();
        assert!(!frame.windows(6).any(|w| w == b"secret"));
        assert_eq!(c.decode(&frame).unwrap()["text"], "secret");
        assert!(c.decode(&frame).is_err());
    });
    let mut c = handshake(TcpStream::connect(endpoint).unwrap(), true, None).unwrap();
    c.send(json!({"t":"text","text":"secret"})).unwrap();
    worker.join().unwrap();
}
#[test]
fn socket_pair_direct_chat_and_disconnect() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let socket = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let side = |socket, caller| {
        let (tx, rx) = mpsc::sync_channel(32);
        let (notify, events) = mpsc::channel();
        let tx2 = tx.clone();
        let join = thread::spawn(move || {
            run(
                socket,
                caller,
                tx2,
                rx,
                &|v| notify.send(v).unwrap(),
                None,
                None,
            )
        });
        (tx, events, join)
    };
    let (a, ar, aj) = side(socket, true);
    let (b, br, bj) = side(listener.accept().unwrap().0, false);
    let receive = |rx: &Receiver<Value>| rx.recv_timeout(Duration::from_secs(3)).unwrap();
    for rx in [&ar, &br] {
        assert_eq!(receive(rx)["t"], "ready")
    }
    for (tx, src, dest) in [(&a, &ar, &br), (&b, &br, &ar)] {
        tx.send(Event::Local(
            json!({"op":"text","text":"你好\nhttps://example.org"}),
        ))
        .unwrap();
        let sent = receive(src);
        let got = receive(dest);
        assert_eq!(sent["text"], got["text"]);
        assert_eq!(got["out"], false);
    }
    a.send(Event::Local(json!({"op":"close"}))).unwrap();
    aj.join().unwrap().unwrap();
    bj.join().unwrap().unwrap();
}
#[test]
fn chunked_file_pause_resume_and_zero_bytes() {
    for size in [0, 1, CHUNK, CHUNK * 2 + 13, 2 * WINDOW as usize + 11] {
        let src = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let name = "测试文件.txt";
        let path = src.path().join(name);
        let bytes = vec![42u8; size];
        fs::write(&path, &bytes).unwrap();
        let mut a = Flow::new(true);
        let mut b = Flow::new(false);
        let out = a
            .local(json!({"op":"file","path":path}), &|_| {})
            .unwrap()
            .unwrap();
        assert!(out.get("path").is_none());
        let id = out["id"].clone();
        b.peer(out, &|_| {}).unwrap();
        assert_eq!(dest.path().read_dir().unwrap().count(), 0);
        let grant = b
            .local(json!({"op":"accept","id":id,"dir":dest.path()}), &|_| {})
            .unwrap()
            .unwrap();
        a.local(json!({"op":"pause","id":id}), &|_| {}).unwrap();
        assert!(a.peer(grant, &|_| {}).unwrap().is_none());
        assert!(!a.writable());
        a.local(json!({"op":"resume","id":id}), &|_| {}).unwrap();
        while !a.files.is_empty() {
            let frame = next_frame(&mut a, &|_| {});
            if let Some(answer) = b.receive(&frame, &|_| {}).unwrap() {
                a.peer(answer, &|_| {}).unwrap();
            }
        }
        assert_eq!(fs::read(dest.path().join(name)).unwrap(), bytes);
        assert!(a.files.is_empty() && b.files.is_empty());
    }
}
#[test]
fn corrupt_cancelled_and_unaccepted_files_leave_nothing() {
    let root = tempfile::tempdir().unwrap();
    for action in [
        "corrupt",
        "cancel",
        "refuse",
        "disconnect",
        "before_accept",
        "wrong_offset",
    ] {
        let mut f = Flow::new(false);
        let path = root.path().join("note");
        let id = "3";
        f.peer(json!({"t":"file","id":id,"name":"note","size":3}), &|_| {})
            .unwrap();
        if !matches!(action, "refuse" | "before_accept") {
            f.local(json!({"op":"accept","id":id,"dir":root.path()}), &|_| {})
                .unwrap();
        }
        match action {
            "cancel" | "refuse" => {
                f.local(json!({"op":"cancel","id":id}), &|_| {}).unwrap();
            }
            "disconnect" => {}
            _ => {
                let mut bad = final_frame(id, if action == "wrong_offset" { 2 } else { 0 }, b"abc");
                if action == "corrupt" {
                    *bad.last_mut().unwrap() ^= 1;
                }
                assert_eq!(f.receive(&bad, &|_| {}).unwrap().unwrap()["t"], "cancel");
            }
        }
        drop(f);
        assert!(!path.exists());
        assert_eq!(root.path().read_dir().unwrap().count(), 0, "{action}");
    }
}
#[test]
fn inline_image_is_automatic_and_only_saved_on_request() {
    let src = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let path = src.path().join("chat.png");
    image::RgbaImage::from_pixel(12, 10, image::Rgba([12, 54, 200, 255]))
        .save(&path)
        .unwrap();
    let mut sender = Flow::new(true);
    let mut receiver = Flow::new(false);
    let events = RefCell::new(Vec::new());
    let emit = |v| events.borrow_mut().push(v);
    let offer = sender
        .local(json!({"op":"file","path":path}), &emit)
        .unwrap()
        .unwrap();
    let id = offer["id"].clone();
    assert_eq!(offer["image"], true);
    let grant = receiver.peer(offer, &emit).unwrap().unwrap();
    assert_eq!(grant["t"], "window");
    sender.peer(grant, &emit).unwrap();
    let data = next_frame(&mut sender, &emit);
    let ack = receiver.receive(&data, &emit).unwrap().unwrap();
    sender.peer(ack, &emit).unwrap();
    assert_eq!(
        events
            .borrow()
            .iter()
            .filter(|e| e["picture"].is_string())
            .count(),
        2
    );
    assert_eq!(dest.path().read_dir().unwrap().count(), 0);
    receiver
        .local(json!({"op":"preview","id":id}), &emit)
        .unwrap();
    assert_eq!(events.borrow().last().unwrap()["t"], "preview");
    let save = json!({"op":"save_image","id":id,"dir":dest.path()});
    receiver.local(save.clone(), &emit).unwrap();
    assert_eq!(
        fs::read(dest.path().join("chat.png")).unwrap(),
        fs::read(path).unwrap()
    );
    receiver.local(save, &emit).unwrap();
    assert_eq!(events.borrow().last().unwrap()["name"], "chat (1).png");
    receiver
        .local(
            json!({"op":"save_image","id":id,"dir":dest.path(),"name":"原图"}),
            &emit,
        )
        .unwrap();
    assert_eq!(events.borrow().last().unwrap()["name"], "原图.png");
    assert_eq!(
        fs::read(dest.path().join("原图.png")).unwrap(),
        fs::read(dest.path().join("chat.png")).unwrap()
    );
    receiver
        .local(json!({"op":"copy_image","id":id}), &emit)
        .unwrap();
    let events = events.borrow();
    let copied = events.last().unwrap();
    assert_eq!(copied["t"], "copy_image");
    assert!(BASE64_STANDARD
        .decode(copied["data"].as_str().unwrap())
        .unwrap()
        .starts_with(b"\x89PNG"));
}
#[test]
fn rename_and_collisions_are_local_atomic_and_retryable() {
    let dir = tempfile::tempdir().unwrap();
    let mut flow = Flow::new(false);
    let events = RefCell::new(Vec::new());
    let emit = |e: Value| events.borrow_mut().push(e);
    let original = dir.path().join("报告.pdf");
    for id in ["3", "5"] {
        flow.peer(
            json!({"t":"file","id":id,"name":"old.pdf","size":3,"dir":dir.path(),"source":"fake"}),
            &emit,
        )
        .unwrap();
        assert!(events.borrow().last().unwrap().get("source").is_none());
        for bad in ["../other.pdf", "CON.pdf", "x.exe", "bad/ok.pdf", ""] {
            let req = json!({"op":"accept","id":id,"dir":dir.path(),"name":bad});
            assert!(flow.local(req, &emit).unwrap().is_none());
            assert_eq!(events.borrow().last().unwrap()["retry"], true);
        }
        let request = json!({"op":"accept","id":id,"dir":dir.path(),"name":"报告.pdf"});
        let grant = flow.local(request.clone(), &emit).unwrap().unwrap();
        assert_eq!(grant, json!({"t":"window","id":id,"offset":0}));
        assert!(flow.local(request, &emit).unwrap().is_none());
        assert!(!original.exists());
    }
    fs::write(&original, "keep").unwrap();
    for (i, id) in ["5", "3"].into_iter().enumerate() {
        let chunk = final_frame(id, 0, b"abc");
        assert_eq!(
            flow.receive(&chunk, &emit).unwrap().unwrap(),
            json!({"t":"done","id":id})
        );
        let name = format!("报告 ({}).pdf", i + 1);
        let events = events.borrow();
        let event = events.last().unwrap();
        assert_eq!(event["name"], name);
        assert_eq!(fs::read(event["path"].as_str().unwrap()).unwrap(), b"abc");
    }
    assert_eq!(fs::read(&original).unwrap(), b"keep");
    let copy = storage::copy(
        &json!({"source":original,"id":"5","size":4,"dir":dir.path(),"name":"报告.pdf"}),
    )
    .unwrap();
    assert_eq!(copy["name"], "报告 (3).pdf");
    assert_eq!(fs::read(copy["path"].as_str().unwrap()).unwrap(), b"keep");
    assert_eq!(dir.path().read_dir().unwrap().count(), 4);
}
#[test]
fn browser_images_use_the_same_direct_path_and_ignore_misleading_extensions() {
    let mut sender = Flow::new(true);
    let mut recipient = Flow::new(false);
    let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        10,
        8,
        image::Rgb([15, 90, 160]),
    ));
    for ext in ["png", "jpg", "webp", "gif", "bmp"] {
        let name = format!("test.{ext}");
        let mut buf = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut buf, image::ImageFormat::from_path(&name).unwrap())
            .unwrap();
        let data = buf.into_inner();
        let request = json!({"op":"file","name":name,"size":data.len(),"blob":"local",
            "head":BASE64_STANDARD.encode(&data[..16])});
        let offer = sender.local(request, &|_| {}).unwrap().unwrap();
        assert_eq!(offer["image"], true, "{ext}");
        let id = offer["id"].clone();
        let grant = recipient.peer(offer, &|_| {}).unwrap().unwrap();
        assert!(sender.peer(grant, &|_| {}).unwrap().is_none());
        assert!(sender.pump(&|e| assert_eq!(e["t"], "read")).is_none());
        sender.supply(id.as_str().unwrap(), 0, data, &|_| panic!());
        let chunk = next_frame(&mut sender, &|_| {});
        let ack = recipient.receive(&chunk, &|_| {}).unwrap().unwrap();
        assert_eq!(ack["t"], "done", "{ext}");
        sender.peer(ack, &|_| {}).unwrap();
    }
    let fake = json!({"op":"file","name":"note.png","size":4,"blob":"local","head":BASE64_STANDARD.encode(b"note")});
    let regular = sender.local(fake, &|_| {}).unwrap().unwrap();
    assert_eq!(regular["image"], false);
    assert!(recipient.peer(regular, &|_| {}).unwrap().is_none());
}
#[test]
fn fake_or_oversized_images_cannot_be_saved_automatically() {
    let mut f = Flow::new(false);
    let data = b"\x89PNG\r\n\x1a\nnot a PNG";
    let offer = |id: &str, name: &str, size: u64| json!({"t":"file","id":id,"name":name,"size":size,"image":true});
    for v in [
        offer("1", "x.exe", 9),
        offer("3", "huge.png", photos::MAX_IMAGE + 1),
    ] {
        assert_eq!(f.peer(v, &|_| panic!()).unwrap().unwrap()["t"], "cancel");
    }
    let id = "5";
    f.peer(offer(id, "bad.png", data.len() as u64), &|_| {})
        .unwrap();
    let chunk = final_frame(id, 0, data);
    let reply = f
        .receive(&chunk, &|e| assert_ne!(e["t"], "done"))
        .unwrap()
        .unwrap();
    assert_eq!(reply["t"], "cancel");
    f.local(json!({"op":"preview","id":id}), &|e| {
        assert_eq!(e["t"], "error")
    })
    .unwrap();
}
#[test]
fn no_empty_file_ack_before_accept_or_duplicate_window() {
    for premature in [true, false] {
        let mut f = Flow::new(true);
        let offer = f
            .local(
                json!({"op":"file","blob":"local","name":"empty","size":0}),
                &|_| {},
            )
            .unwrap()
            .unwrap();
        let id = offer["id"].clone();
        let grant = json!({"t":"window","id":id,"offset":0});
        let invalid = if premature {
            json!({"t":"done","id":id})
        } else {
            f.peer(grant.clone(), &|_| {}).unwrap();
            next_frame(&mut f, &|_| {});
            grant
        };
        assert_eq!(f.peer(invalid, &|_| {}).unwrap().unwrap()["t"], "cancel");
    }
}
#[test]
fn screen_ticket_requires_matching_accepted_invitation() {
    let mut a = Flow::new(true);
    let mut b = Flow::new(false);
    let seen = RefCell::new(Vec::new());
    let emit = |v| seen.borrow_mut().push(v);
    let offer = a
        .local(json!({"op":"screen","screen":2}), &emit)
        .unwrap()
        .unwrap();
    let id = offer["id"].clone();
    b.peer(offer, &emit).unwrap();
    let fake = json!({"t":"ticket","id":id,"key":crate::watch::token()});
    b.peer(fake, &|_| panic!()).unwrap();
    let answer = b
        .local(json!({"op":"answer","id":id,"yes":true}), &emit)
        .unwrap()
        .unwrap();
    a.peer(answer, &emit).unwrap();
    let key = crate::watch::token();
    let ticket = a
        .local(json!({"op":"ticket","id":id,"key":key}), &emit)
        .unwrap()
        .unwrap();
    b.peer(ticket.clone(), &emit).unwrap();
    b.peer(ticket, &|_| panic!()).unwrap();
    assert_eq!(seen.borrow().last().unwrap()["key"], key);
}

// build/test-identity-bridge.py supplies a loopback-only relay and a disposable
// profile. The remote endpoint uses the actual GTK mini-host conversation flow.
#[ignore = "requires a separately isolated ARM64 worker and a temporary user directory"]
#[test]
fn platform_bridge() -> Result<()> {
    let root = crate::desktop::config_dir()?;
    ensure!(root.join(".identity-lab").is_file());
    let port = std::env::var("MINI_IDENTITY_PORT")?.parse::<u16>()?;
    crate::storage::initialize()?;
    let local = crate::identity::current()?;
    let mut expected = String::new();
    for i in 0..2 {
        let socket = TcpStream::connect(("127.0.0.1", port))?;
        let mut conn = handshake(socket, true, Some(&expected))?;
        let peer = conn.peer.as_ref().unwrap();
        assert_ne!(local, peer.id);
        assert!(!peer.verified);
        expected = peer.id.clone();
        conn.send(json!({"t":"text","text":format!("Windows 测试 {i}")}))?;
        let frame = read_frame(&mut conn.socket)?;
        let answer = conn.decode(&frame)?;
        assert_eq!(answer["text"], format!("Deepin 测试 {i}"));
    }
    Ok(())
}
