use super::*;
fn fixture() -> Result<(tempfile::TempDir, Paths)> {
    let t = tempfile::tempdir()?;
    let p = Paths {
        root: t.path().join("store"),
        config: t.path().join("cfg"),
        cache: t.path().join("cache"),
    };
    private_dir(&p.config.join("trusted"))?;
    Ok((t, p))
}
#[test]
fn migration_is_idempotent_and_never_imports_authority() -> Result<()> {
    let (_t, p) = fixture()?;
    let id = "a".repeat(64);
    let alias = format!("alias:{id}");
    for name in ["access.json", "host-access.bin", &format!("trusted/{id}")] {
        fs::write(p.config.join(name), b"private-still-paused")?;
    }
    fs::write(p.config.join("device-name"), "")?;
    fs::write(p.config.join("main-window.json"), "{")?;
    let mut db = p.open()?;
    for _ in 0..2 {
        p.migrate(&mut db)?;
        websync(
            &p,
            &mut db,
            &json!({&alias:"研发","theme":"dark","password":"never"}),
            false,
        )?;
    }
    assert_eq!(get(&db, "device-name")?, Some(json!("")));
    assert_eq!(get(&db, "password")?, None);
    assert_eq!(
        db.query_row("SELECT alias FROM devices", [], |r| r.get::<_, String>(0))?,
        "研发"
    );
    fs::write(p.config.join("main-window.json"), r#"{"x":120}"#)?;
    fs::write(p.config.join("device-name"), "书房")?;
    p.migrate(&mut db)?;
    assert_eq!(get(&db, "main-window.json")?, Some(json!({"x":120})));
    assert_eq!(get(&db, "device-name")?, Some(json!("书房")));
    set(&db, "device-name", &json!("新名称"))?;
    p.migrate(&mut db)?;
    assert_eq!(get(&db, "device-name")?, Some(json!("新名称")));
    for name in ["access.json", "host-access.bin", &format!("trusted/{id}")] {
        assert_eq!(fs::read(p.config.join(name))?, b"private-still-paused");
        assert!(!p.root.join("backups/migration").join(name).exists());
    }
    assert_eq!(
        fs::read(p.root.join("backups/migration/main-window.json"))?,
        b"{"
    );
    drop(db);
    assert!(!String::from_utf8_lossy(&fs::read(p.db())?).contains("private-still-paused"));
    Ok(())
}
#[test]
fn future_database_and_interrupted_writes() -> Result<()> {
    let (_t, p) = fixture()?;
    let mut db = p.open()?;
    set(&db, "theme", &json!("dark"))?;
    {
        let tx = db.transaction()?;
        set(&tx, "theme", &json!("light"))?;
    }
    assert_eq!(get(&db, "theme")?, Some(json!("dark")));
    db.execute_batch("PRAGMA user_version=99;")?;
    assert!(p.open().is_err());
    Ok(())
}

#[test]
fn clipboard_follows_control_unless_switched_off() -> Result<()> {
    let (_temp, p) = fixture()?;
    let db = p.open()?;
    assert!(clipboard_setting(&db)?);
    let mut options = file_settings(&db)?;
    assert_eq!(
        options,
        ClipboardOptions {
            files: true,
            auto_download: false
        }
    );
    assert_eq!(options.wire(true, true), "ON");
    options.auto_download = true;
    assert_eq!(options.wire(true, true), "AUTO");
    assert_eq!(options.wire(true, false), "ON");
    options.files = false;
    assert_eq!(options.wire(true, true), "TEXT");
    assert_eq!(options.wire(false, true), "OFF");
    set(&db, "clipboard_options", &json!(options))?;
    assert_eq!(file_settings(&p.open()?)?, options);
    for enabled in [false, true, false] {
        set(&db, "clipboard_sharing", &json!(enabled))?;
        assert_eq!(clipboard_setting(&p.open()?)?, enabled);
    }
    Ok(())
}

#[test]
fn encrypted_backup_merges_preferences_only() -> Result<()> {
    let (t, p) = fixture()?;
    let mut db = p.open()?;
    let path = t.path().join("备份.mrbak");
    let mut q = json!({"op":"export","path":path,"password":"测试密码12345678"});
    set(&db, "device-name", &json!("升级测试"))?;
    websync(
        &p,
        &mut db,
        &json!({"mainZoom":"120","adaptiveBitrate":"false"}),
        true,
    )?;
    set(&db, "audio.json", &json!({"enabled":true}))?;
    set(&db, "clipboard_sharing", &json!(true))?;
    set(
        &db,
        "clipboard_options",
        &json!({"files":true,"auto_download":true}),
    )?;
    assert_eq!(get(&p.open()?, "clipboard_sharing")?, Some(json!(true)));
    set(&db, "receive_directory", &json!("/unsafe"))?;
    let id = "f".repeat(64);
    manage::action(
        &p,
        &mut db,
        &json!({"op":"organize","device":{"id":id,"alias":"书房","group":"家","favorite":true}}),
    )?;
    manage::action(&p, &mut db, &q)?;
    assert!(manage::action(&p, &mut db, &q).is_err());
    assert!(!String::from_utf8_lossy(&fs::read(&path)?).contains("升级测试"));
    db.execute_batch("DELETE FROM settings; DELETE FROM devices;")?;
    q["op"] = json!("restore");
    let mut bad = q.clone();
    bad["password"] = json!("wrong-password");
    assert!(manage::action(&p, &mut db, &bad).is_err());
    assert!(get(&db, "device-name")?.is_none());
    manage::action(&p, &mut db, &q)?;
    assert_eq!(get(&db, "device-name")?, Some(json!("升级测试")));
    assert_eq!(websync(&p, &mut db, &json!({}), false)?["mainZoom"], "120");
    assert_eq!(get(&db, "adaptiveBitrate")?, Some(json!("false")));
    assert!(get(&db, "clipboard_sharing")?.is_none());
    assert!(get(&db, "clipboard_options")?.is_none());
    assert_eq!(get(&db, &format!("alias:{id}"))?, Some(json!("书房")));
    assert!(get(&db, "audio.json")?.is_none() && get(&db, "receive_directory")?.is_none());
    assert!(fs::read_dir(p.config.join("trusted"))?.next().is_none());
    let snapshot = manage::backup(&p, &db)?;
    set(&db, "device-name", &json!("另一台"))?;
    manage::action(
        &p,
        &mut db,
        &json!({"op":"restore_snapshot","name":snapshot.file_name().unwrap().to_str()}),
    )?;
    assert_eq!(get(&db, "device-name")?, Some(json!("升级测试")));
    for _ in 0..4 {
        manage::backup(&p, &db)?;
    }
    assert_eq!(fs::read_dir(p.root.join("backups/automatic"))?.count(), 3);
    Ok(())
}

#[test]
fn history_restart_isolation_retention_and_full_restore() -> Result<()> {
    let (t, p) = fixture()?;
    let mut db = p.open()?;
    let text = "confidential text 4271";
    let image = b"encrypted image content";
    let row = json!({"session":"room-A","ip":"192.168.1.7","text":text});
    history::save(&p, "chat", row.clone(), None)?;
    history::save(
        &p,
        "chat",
        json!({"session":"room-B","ip":"192.168.1.7","name":"picture.png"}),
        Some(image),
    )?;
    history::save(&p, "connection", row.clone(), None)?;
    history::save(&p, "transfer", row.clone(), None)?;
    drop(db);
    assert!(!String::from_utf8_lossy(&fs::read(p.db())?).contains(text));
    db = p.open()?;
    let all = json!({"op":"history_list"});
    let items = history::action(&p, &mut db, &all)?;
    assert_eq!(items.as_array().unwrap().len(), 2);
    assert_eq!(
        history::action(
            &p,
            &mut db,
            &json!({"op":"history_list","search":"CONFIDENTIAL","session":"room-A"})
        )?[0]["data"]["text"],
        text
    );
    assert_eq!(
        history::action(
            &p,
            &mut db,
            &json!({"op":"history_list","session":"room-B","search":text})
        )?,
        json!([])
    );
    let file = t.path().join("full.mrbak");
    let mut q = json!({"op":"export","full":true,"password":"abcdefgh123","path":file});
    manage::action(&p, &mut db, &q)?;
    let (_other, p2) = fixture()?;
    let mut dest = p2.open()?;
    q["op"] = json!("restore");
    for _ in 0..2 {
        manage::action(&p2, &mut dest, &q)?;
    }
    assert_eq!(history::archive(&p2, &dest)?, history::archive(&p, &db)?);
    assert_ne!(
        fs::read(p.config.join("history.key"))?,
        fs::read(p2.config.join("history.key"))?
    );
    history::action(
        &p,
        &mut db,
        &json!({"op":"history_set","policy":{"chat":false,"connection":true,"transfer":true,"days":7}}),
    )?;
    history::save(&p, "chat", row.clone(), None)?;
    history::save(&p, "transfer", row, None)?;
    assert_eq!(
        history::action(&p, &mut db, &all)?
            .as_array()
            .unwrap()
            .len(),
        3
    );
    db.execute("UPDATE history SET stamp=0 WHERE kind='transfer'", [])?;
    history::expire(&p, &mut db, true)?;
    history::action(&p, &mut db, &json!({"op":"history_clear","kind":"chat"}))?;
    assert_eq!(history::action(&p, &mut db, &all)?, json!([]));
    assert_eq!(fs::read_dir(p.root.join("media/images"))?.count(), 0);
    Ok(())
}

/// Test-only handoff: run Windows export, Linux round trip, Windows verify.
/// The directory holds only synthetic, password-protected fixtures.
#[ignore = "requires both Windows and Linux test executables"]
#[test]
fn portable_round_trip() -> Result<()> {
    let base = PathBuf::from(std::env::var_os("MINI_STORAGE_LAB").context("set MINI_STORAGE_LAB")?);
    ensure!(base.is_absolute() && base.is_dir());
    let (_tmp, p) = fixture()?;
    let mut db = p.open()?;
    let password = "example-测试-2026";
    let win = base.join("windows.mrbak");
    let linux = base.join("linux.mrbak");
    let id = "b".repeat(64);
    if cfg!(windows) && !win.exists() {
        set(&db, "device-name", &json!("书房"))?;
        set(&db, "theme", &json!("dark"))?;
        set(&db, "accent", &json!("#abc123"))?;
        set(&db, "viewer.json", &json!({"volume":42}))?;
        set(&db, &format!("alias:{id}"), &json!("实验室"))?;
        history::save(&p, "chat", json!({"text":"跨平台消息"}), None)?;
        manage::action(
            &p,
            &mut db,
            &json!({"op":"export","full":true,"password":password,"path":win}),
        )?;
        return Ok(());
    }
    let input = if cfg!(windows) { &linux } else { &win };
    manage::action(
        &p,
        &mut db,
        &json!({"op":"restore","full":true,"password":password,"path":input}),
    )?;
    assert_eq!(get(&db, "device-name")?, Some(json!("书房")));
    assert_eq!(get(&db, &format!("alias:{id}"))?, Some(json!("实验室")));
    assert_eq!(history::archive(&p, &db)?[0]["data"]["text"], "跨平台消息");
    assert!(get(&db, "viewer.json")?.is_none());
    assert_eq!(fs::read_dir(p.config.join("trusted"))?.count(), 0);
    assert!(!p.config.join("access.json").exists() && !p.config.join("host-access.bin").exists());
    if cfg!(windows) {
        assert_eq!(get(&db, "theme")?, Some(json!("light")));
        assert_eq!(get(&db, "accent")?, Some(json!("#abc123")));
    } else {
        assert_eq!(get(&db, "appearance")?, Some(json!("dark #abc123")));
        set(&db, "appearance", &json!("light #abc123"))?;
        manage::action(
            &p,
            &mut db,
            &json!({"op":"export","full":true,"password":password,"path":linux}),
        )?;
    }
    Ok(())
}

#[test]
fn upgrade_from_v2_keeps_aliases_and_legacy_history() -> Result<()> {
    let (_home, p) = fixture()?;
    private_dir(&p.root.join("data"))?;
    let db = Connection::open(p.db())?;
    db.execute_batch(include_str!("schema.sql"))?;
    db.execute_batch(include_str!("history.sql"))?;
    let legacy = "c".repeat(64);
    set(&db, &format!("alias:{legacy}"), &json!("原有备注"))?;
    let payload = vec![8u8; 40];
    db.execute(
        "INSERT INTO history VALUES('old','chat',123,?,0)",
        [&payload],
    )?;
    drop(db);
    for _ in 0..2 {
        let db = p.open()?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?,
            3
        );
        assert_eq!(
            db.query_row("SELECT alias FROM devices", [], |r| r.get::<_, String>(0))?,
            "原有备注"
        );
        assert_eq!(
            db.query_row("SELECT sealed FROM history", [], |r| r.get::<_, Vec<u8>>(0))?,
            payload
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM peer_profiles", [], |r| r
                .get::<_, u32>(0))?,
            0
        );
    }
    assert_eq!(fs::read_dir(p.root.join("backups/automatic"))?.count(), 1);
    Ok(())
}
