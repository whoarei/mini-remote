use super::*;

fn output(id: u32, crtc: u32, mode: u32) -> Output {
    Output {
        id,
        crtc,
        stamp: 1,
        mode: ModeInfo {
            id: mode,
            ..timing(DisplayMode {
                w: 1280,
                h: 720,
                hz: 60,
            })
            .unwrap()
        },
        available: vec![],
        modes: vec![],
        ours: false,
    }
}

fn trial() -> Trial {
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    Trial {
        _exclusive: TEST_LOCK.lock().unwrap(),
        before: output(10, 20, 30),
        after: 31,
        created: false,
        version: 4,
        phase: Phase::WaitingForFrame,
    }
}

#[test]
fn confirm_once_on_the_new_frame_and_never_extend_the_lease() {
    let mut state = State {
        trial: Some(trial()),
        ..State::default()
    };
    let now = Instant::now();
    let t = state.trial.as_mut().unwrap();
    assert!(t.restore_due(None, now));
    assert!(t.restore_due(Some(5), now));
    assert!(!t.restore_due(Some(4), now + CONFIRM));
    t.acknowledge(now);
    t.acknowledge(now + Duration::from_secs(10));
    assert!(!t.restore_due(Some(4), now + Duration::from_secs(14)));
    assert!(t.restore_due(Some(4), now + CONFIRM));
    assert!(!state.can_decide(8, 4));
    state.sent = Some((8, Some(dimensions(&output(10, 20, 31).mode)), true));
    assert!(!state.can_decide(7, 4));
    assert!(!state.can_decide(8, 3));
    assert!(state.can_decide(8, 4));
    let t = state.trial.as_mut().unwrap();
    t.phase = Phase::Restoring(now + Duration::from_millis(250));
    t.acknowledge(now);
    assert!(!t.restore_due(None, now));
    assert!(t.restore_due(Some(4), now + Duration::from_millis(250)));
    assert!(!state.can_decide(8, 4));
}

#[test]
fn transient_probe_errors_keep_rollback_but_local_changes_win() {
    for takeover in [
        None,
        Some(output(11, 20, 31)),
        Some(output(10, 21, 31)),
        Some(output(10, 20, 32)),
    ] {
        let mut state = State {
            trial: Some(trial()),
            ..State::default()
        };
        assert!(state
            .observe(Err(anyhow::anyhow!("stale timestamp")))
            .is_err());
        assert!(state.trial.is_some());
        assert!(state
            .observe(Ok(Some(output(10, 20, 31))))
            .unwrap()
            .is_some());
        assert!(state.trial.is_some());
        state.observe(Ok(takeover)).unwrap();
        assert!(state.trial.is_none());
    }
}

#[test]
fn only_the_headless_holder_can_mark_a_connected_output_virtual() -> Result<()> {
    let drm = std::env::temp_dir().join(format!("mini-display-{}", std::process::id()));
    fs::create_dir(&drm)?;
    let hdmi = drm.join("card0-HDMI-A-1");
    fs::create_dir(&hdmi)?;
    fs::write(hdmi.join("status"), "disconnected\n")?;
    fs::write(hdmi.join("enabled"), "enabled\n")?;
    assert!(connector(&drm).is_err());
    fs::write(hdmi.join("edid"), [])?;
    assert_eq!(connector(&drm)?, Connector::Retained);
    fs::write(hdmi.join("status"), "connected\n")?;
    assert_eq!(connector(&drm)?, Connector::External);
    let holder = fs::File::open(hdmi.join("status"))?;
    assert_eq!(
        unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    assert_eq!(connector(&drm)?, Connector::Forced);
    fs::write(hdmi.join("edid"), [0; 128])?;
    assert_eq!(connector(&drm)?, Connector::External);
    fs::write(hdmi.join("edid"), [])?;
    let dp = drm.join("card0-DP-1");
    fs::create_dir(&dp)?;
    fs::write(dp.join("enabled"), "disabled")?;
    fs::write(dp.join("status"), "unknown")?;
    assert!(connector(&drm).is_err());
    fs::write(dp.join("status"), "connected")?;
    assert_eq!(connector(&drm)?, Connector::External);
    fs::remove_dir_all(drm)?;
    Ok(())
}

#[test]
#[ignore = "requires a private 3840x2160 Xvfb server"]
fn xvfb_mode_transactions() -> Result<()> {
    ensure!(std::env::var("MINI_XVFB_DISPLAY_TEST").as_deref() == Ok("1"));
    let drm = std::env::temp_dir().join(format!("mini-xvfb-{}", std::process::id()));
    fs::create_dir(&drm)?;
    let hdmi = drm.join("card0-HDMI-A-1");
    fs::create_dir(&hdmi)?;
    fs::write(hdmi.join("status"), "connected")?;
    fs::write(hdmi.join("enabled"), "enabled")?;
    fs::write(hdmi.join("edid"), [])?;
    let holder = fs::File::open(hdmi.join("status"))?;
    ensure!(unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0);
    let open = || -> Result<Desktop> {
        let mut desktop = Desktop::open()?;
        desktop.output.xvfb_drm = Some(drm.clone());
        Ok(desktop)
    };
    let verify = |d: &Desktop, mode: DisplayMode| -> Result<()> {
        assert_eq!(dimensions(&d.virtual_output()?.mode), mode);
        let g = d.x.get_geometry(d.root)?.reply()?;
        assert_eq!((g.width, g.height), (mode.w, mode.h));
        Ok(())
    };
    let mut d = open()?;
    let initial = dimensions(&d.virtual_output()?.mode);
    ensure!((initial.w, initial.h) == (3840, 2160));
    let small = DisplayMode {
        w: 1280,
        h: 720,
        hz: 60,
    };
    let large = DisplayMode {
        w: 3840,
        h: 2160,
        hz: 30,
    };
    let custom = DisplayMode {
        w: 2304,
        h: 1440,
        hz: 60,
    };
    assert!(d.try_output(small, 1, || None::<()>).is_err());
    verify(&d, initial)?;
    d.try_output(small, 1, || Some(()))?;
    verify(&d, small)?;
    assert!(!d.decide_output(2, 1, true));
    assert!(d.output.trial.is_some());
    d.acknowledge_output();
    d.output.sent = Some((2, Some(small), true));
    assert!(!d.decide_output(2, 1, true));
    assert!(d.output.trial.is_none());

    d.try_output(large, 1, || Some(()))?;
    verify(&d, large)?;
    let temporary = d.virtual_output()?.mode.id;
    d.acknowledge_output();
    d.output.trial.as_mut().unwrap().phase = Phase::Confirm(Instant::now());
    fs::remove_file(hdmi.join("edid"))?;
    assert!(!d.check_trial(|_| true));
    assert!(matches!(
        d.output.trial.as_ref().unwrap().phase,
        Phase::Restoring(_)
    ));
    fs::write(hdmi.join("edid"), [])?;
    d.output.trial.as_mut().unwrap().phase = Phase::Restoring(Instant::now());
    assert!(d.check_trial(|_| true));
    verify(&d, small)?;
    assert!(!d.virtual_output()?.modes.iter().any(|m| m.id == temporary));

    let refresh = DisplayMode { hz: 30, ..small };
    d.try_output(refresh, 1, || Some(()))?;
    verify(&d, refresh)?;
    assert!(d.check_trial(|_| false));
    verify(&d, small)?;
    d.try_output(custom, 1, || Some(()))?;
    d.acknowledge_output();
    d.output.sent = Some((3, Some(custom), true));
    assert!(!d.decide_output(2, 1, false));
    verify(&d, custom)?;
    assert!(d.decide_output(3, 1, false));
    verify(&d, small)?;

    let mut other = open()?;
    d.try_output(large, 1, || Some(()))?;
    assert!(other.try_output(custom, 2, || Some(())).is_err());
    drop(d);
    verify(&other, small)?;
    other.try_output(custom, 2, || Some(()))?;
    fs::write(hdmi.join("edid"), [1; 128])?;
    assert!(!other.rollback_output());
    assert!(other.output.trial.is_none());
    fs::write(hdmi.join("edid"), [])?;
    verify(&other, custom)?;
    fs::remove_dir_all(drm)?;
    Ok(())
}

#[test]
#[ignore = "dedicated RK3588 seat with no monitor or concurrent operator"]
fn rk3588_output_and_capture() -> Result<()> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    ensure!(std::env::var("MINI_RK_DISPLAY_TEST").as_deref() == Ok("1"));
    let mut d = Desktop::open()?;
    let initial = dimensions(&d.virtual_output()?.mode);
    for (w, h, hz) in [
        (1280, 720, 60),
        (1280, 720, 30),
        (1920, 1080, 30),
        (2560, 1440, 60),
        (2304, 1440, 60),
        (3840, 2160, 30),
    ] {
        let requested = DisplayMode { w, h, hz };
        if requested == initial {
            continue;
        }
        d.try_output(requested, 1, || Some(()))?;
        std::thread::sleep(Duration::from_millis(450));
        ensure!(dimensions(&d.virtual_output()?.mode) == requested);
        let mut sock = UnixStream::connect("/run/mini-remote/capture.sock")?;
        sock.set_read_timeout(Some(Duration::from_secs(4)))?;
        let (w, h) = (u32::from(w), u32::from(h));
        for value in [0u32, 0, w, h, w, h, 30, 16, 1] {
            sock.write_all(&value.to_le_bytes())?;
        }
        for i in 0..3 {
            let mut n = [0; 4];
            sock.read_exact(&mut n)?;
            let size = u32::from_le_bytes(n) as usize;
            ensure!((1..=mini_core::MAX_VIDEO).contains(&size));
            let mut data = vec![0; size];
            sock.read_exact(&mut data)?;
            ensure!(i != 0 || mini_core::keyframe(&data, true));
        }
        drop(sock);
        ensure!(d.rollback_output());
        ensure!(dimensions(&d.virtual_output()?.mode) == initial);
    }
    Ok(())
}
#[test]
fn timings_keep_exact_pixels_and_refresh() {
    for (w, h, hz) in [
        (1280, 720, 60),
        (1920, 1080, 30),
        (3840, 2160, 30),
        (2304, 1440, 60),
        (1602, 902, 30),
    ] {
        let mode = DisplayMode { w, h, hz };
        let t = timing(mode).unwrap();
        assert_eq!(dimensions(&t), mode);
        assert!(t.hsync_end < t.htotal && t.vsync_end < t.vtotal);
    }
    for (w, h, hz) in [
        (1281, 720, 60),
        (3840, 2160, 60),
        (4000, 3000, 60),
        (800, 600, 0),
    ] {
        assert!(timing(DisplayMode { w, h, hz }).is_err());
    }
}
