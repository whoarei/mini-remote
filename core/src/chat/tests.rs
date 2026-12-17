use super::*;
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
        let mut c = handshake(listener.accept().unwrap().0, false).unwrap();
        let frame = read_frame(&mut c.socket).unwrap();
        assert!(!frame.windows(6).any(|w| w == b"secret"));
        assert_eq!(c.decode(&frame).unwrap()["text"], "secret");
        assert!(c.decode(&frame).is_err());
    });
    let mut c = handshake(TcpStream::connect(endpoint).unwrap(), true).unwrap();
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
        let join =
            thread::spawn(move || run(socket, caller, tx2, rx, &|v| notify.send(v).unwrap()));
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
    for size in [0, 1, CHUNK, CHUNK * 2 + 13] {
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
        let pull = b
            .local(json!({"op":"accept","id":id,"dir":dest.path()}), &|_| {})
            .unwrap()
            .unwrap();
        a.local(json!({"op":"pause","id":id}), &|_| {}).unwrap();
        assert!(a.peer(pull, &|_| {}).unwrap().is_none());
        let mut chunk = a
            .local(json!({"op":"resume","id":id}), &|_| {})
            .unwrap()
            .unwrap();
        loop {
            let answer = b.peer(chunk, &|_| {}).unwrap().unwrap();
            if answer["t"] == "done" {
                a.peer(answer, &|_| {}).unwrap();
                break;
            }
            chunk = a.peer(answer, &|_| {}).unwrap().unwrap();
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
        "collision",
        "before_accept",
        "wrong_offset",
        "race",
    ] {
        let mut f = Flow::new(false);
        let path = root.path().join("note");
        let id = "3";
        f.peer(json!({"t":"file","id":id,"name":"note","size":3}), &|_| {})
            .unwrap();
        if action == "collision" {
            fs::write(&path, "keep").unwrap()
        }
        if !matches!(action, "refuse" | "before_accept") {
            f.local(json!({"op":"accept","id":id,"dir":root.path()}), &|_| {})
                .unwrap();
        }
        if action == "race" {
            fs::write(&path, "keep").unwrap()
        }
        match action {
            "cancel" | "refuse" => {
                f.local(json!({"op":"cancel","id":id}), &|_| {}).unwrap();
            }
            "disconnect" | "collision" => {}
            _ => {
                let bad = json!({"t":"chunk","id":id,"offset":if action=="wrong_offset"{2}else{0},
      "data":"YWJj","hash":if action=="corrupt"{String::new()}else{hex::encode(Sha256::digest(b"abc"))}});
                assert_eq!(f.peer(bad, &|_| {}).unwrap().unwrap()["t"], "cancel");
            }
        }
        drop(f);
        if matches!(action, "collision" | "race") {
            assert_eq!(fs::read(&path).unwrap(), b"keep");
            fs::remove_file(path).unwrap();
        }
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
    let pull = receiver.peer(offer, &emit).unwrap().unwrap();
    assert_eq!(pull["t"], "pull");
    let data = sender.peer(pull, &emit).unwrap().unwrap();
    let ack = receiver.peer(data, &emit).unwrap().unwrap();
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
    assert_eq!(events.borrow().last().unwrap()["t"], "error");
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
        let pull = recipient.peer(offer, &|_| {}).unwrap().unwrap();
        assert!(sender.peer(pull, &|_| {}).unwrap().is_none());
        let chunk = sender
            .local(
                json!({"op":"data","id":id,"data":BASE64_STANDARD.encode(data)}),
                &|_| {},
            )
            .unwrap()
            .unwrap();
        let ack = recipient.peer(chunk, &|_| {}).unwrap().unwrap();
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
    let chunk = json!({"t":"chunk","id":id,"offset":0,"data":BASE64_STANDARD.encode(data),"hash":hex::encode(Sha256::digest(data))});
    let reply = f
        .peer(chunk, &|e| assert_ne!(e["t"], "done"))
        .unwrap()
        .unwrap();
    assert_eq!(reply["t"], "cancel");
    f.local(json!({"op":"preview","id":id}), &|e| {
        assert_eq!(e["t"], "error")
    })
    .unwrap();
}
#[test]
fn no_empty_file_ack_before_pull_or_duplicate_pull() {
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
        let pull = json!({"t":"pull","id":id,"offset":0});
        let invalid = if premature {
            json!({"t":"done","id":id})
        } else {
            f.peer(pull.clone(), &|_| {}).unwrap();
            f.local(json!({"op":"data","id":id,"data":""}), &|_| {})
                .unwrap();
            pull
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
