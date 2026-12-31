use super::*;

// Use the actual software capture graph, with a different solid color in
// each virtual rectangle. Only run on a disposable X server.
fn verify_pixels(d: &Desktop) -> Result<()> {
    use x11rb::{
        connection::Connection,
        protocol::xproto::{CreateGCAux, Rectangle},
    };
    if std::env::var("MINI_XVFB_CAPTURE_TEST").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut views = vec![];
    for (i, screen) in d.record()?.screens.into_iter().flatten().enumerate() {
        let gc = d.x.generate_id()?;
        d.x.create_gc(
            gc,
            d.root,
            &CreateGCAux::new().foreground([0xff0000, 0x00ff00, 0x0000ff][i]),
        )?
        .check()?;
        let (x, y, w, h) = (screen.x, screen.y, screen.mode.w, screen.mode.h);
        d.x.poly_fill_rectangle(
            d.root,
            gc,
            &[Rectangle {
                x,
                y,
                width: w,
                height: h,
            }],
        )?
        .check()?;
        d.x.free_gc(gc)?.check()?;
        views.push((x, y, w, h));
    }
    ensure!(views.len() == 3);
    let status = std::process::Command::new("python3")
        .args([
            "-B",
            "../build/test-virtual-capture.py",
            &serde_json::to_string(&views)?,
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()?;
    ensure!(status.success());
    Ok(())
}

#[test]
#[ignore = "requires a private 3840x2160 Xvfb server"]
fn xvfb_virtual_lifecycle() -> Result<()> {
    ensure!(std::env::var("MINI_XVFB_DISPLAY_TEST").as_deref() == Ok("1"));
    let drm = std::env::temp_dir().join(format!("mini-virtual-test-{}", std::process::id()));
    let hdmi = drm.join("card0-HDMI-A-1");
    fs::create_dir_all(&hdmi)?;
    fs::write(hdmi.join("status"), "connected")?;
    fs::write(hdmi.join("enabled"), "enabled")?;
    fs::write(hdmi.join("edid"), [])?;
    let holder = fs::File::open(hdmi.join("status"))?;
    holder.try_lock()?;
    let mut d = Desktop::open()?;
    d.output.xvfb_drm = Some(drm.clone());
    let initial = d.virtual_output()?;
    assert!(d.screen_status(1)?.lifecycle.keep);
    d.cleanup_virtual()?;
    d.mark_headless()?;
    let hd = DisplayMode {
        w: 1920,
        h: 1080,
        hz: 60,
    };
    d.try_output(hd, 1, || Some(()))?;
    d.acknowledge_output();
    d.output.sent = Some((2, Some(hd), true));
    assert!(!d.decide_output(2, 1, true));
    let base = d.screen_status(1)?;
    let hd_mode = d.virtual_output()?.mode.id;
    assert!(base.scanout && !base.lifecycle.keep);
    d.set_retention(base, true)?;
    d.cleanup_virtual()?;
    assert_eq!(d.create_screen()?, 2);
    assert_eq!(d.create_screen()?, 3);
    assert!(d.create_screen().is_err());
    assert_eq!(d.screen_status(3)?.lifecycle.present, 7);
    assert!(d.destroy_screen(d.screen_status(1)?).is_err());
    d.cleanup_virtual()?;
    let kept = d.screen_status(1)?;
    assert!(kept.lifecycle.keep && kept.scanout);
    d.set_retention(kept, false)?;
    let target = d.screen_status(1)?;
    fs::write(hdmi.join("edid"), [1; 128])?;
    assert!(d.destroy_screen(target).is_err());
    d.cleanup_virtual()?;
    let original = d.monitors()?;
    assert_eq!(original.len(), 1);
    assert_eq!(d.screen_status(0)?, Snapshot::available());
    let a = Lease::open(&drm.join("session"))?;
    let b = Lease::open(&drm.join("session"))?;
    assert!(a.exclusive(|| panic!("shared lease")).is_err());
    d.output.xvfb_drm = None;
    for slot in 1..=3 {
        assert_eq!(d.create_screen()?, slot);
    }
    assert_eq!(d.monitors()?.len(), 4);
    verify_pixels(&d)?;
    assert!(!d.screen_status(1)?.lifecycle.can_create);
    assert!(d.create_screen().is_err());
    let unchanged = d.monitors()?;
    crate::virtual_screen::exercise_controls(&mut d, &a)?;
    assert!(d
        .set_screen_mode(
            d.screen_status(1)?,
            DisplayMode {
                w: 3840,
                h: 2160,
                hz: 30
            }
        )
        .is_err());
    assert_eq!(d.monitors()?, unchanged);
    let old = d.screen_status(2)?;
    d.destroy_screen(old)?;
    assert_eq!(d.screen_status(3)?.lifecycle.present, 5);
    assert_eq!(d.create_screen()?, 2);
    assert!(d.destroy_screen(old).is_err());
    let mode = DisplayMode {
        w: 1280,
        h: 720,
        hz: 30,
    };
    d.set_screen_mode(d.screen_status(3)?, mode)?;
    let changed = d.screen_status(3)?;
    assert_eq!(changed.mode, Some(mode));
    let m = d.monitors()?[usize::from(changed.lifecycle.display - 1)].clone();
    assert_eq!(Desktop::logical_rate(&m), Some(30));
    d.set_retention(changed, true)?;
    drop(a);
    assert_eq!(d.monitors()?.len(), 4);
    drop(b);
    assert_eq!(d.monitors()?.len(), 2);
    let kept = d.screen_status(3)?;
    assert_eq!(kept.lifecycle.present, 4);
    assert!(kept.lifecycle.keep);
    d.destroy_screen(kept)?;
    assert_eq!(d.monitors()?, original);
    assert_eq!(d.x.get_geometry(d.root)?.reply()?.width, 1920);
    let scanout = |d: &Desktop, mode, outputs: &[u32]| -> Result<()> {
        let stamp = randr::get_screen_resources_current(&d.x, d.root)?
            .reply()?
            .config_timestamp;
        ensure!(
            randr::set_crtc_config(
                &d.x,
                initial.crtc,
                x11rb::CURRENT_TIME,
                stamp,
                0,
                0,
                mode,
                randr::Rotation::ROTATE0,
                outputs
            )?
            .reply()?
            .status
                == randr::SetConfig::SUCCESS
        );
        Ok(())
    };
    d.output.xvfb_drm = Some(drm.clone());
    d.create_screen()?;
    d.create_screen()?;
    scanout(&d, 0, &[])?;
    assert!(d.monitors()?.is_empty());
    d.remove_orphan_extension()?;
    assert_eq!(d.record()?, Record::default());
    d.output.xvfb_drm = None;
    d.prepare_logical()?;
    assert_eq!(d.monitors()?.len(), 1);
    let only = d.screen_status(1)?;
    assert_eq!(only.lifecycle.kind, VirtualKind::Headless);
    d.set_screen_mode(only, mode)?;
    d.create_screen()?;
    d.create_screen()?;
    verify_pixels(&d)?;
    let first = d.screen_status(1)?;
    d.resize_root(3840, 2160)?;
    scanout(&d, hd_mode, &[initial.id])?;
    d.reconcile_virtual()?;
    assert_eq!(d.monitors()?.len(), 4);
    assert_eq!(d.screen_status(1)?.identity, first.identity);
    verify_pixels(&d)?;
    scanout(&d, 0, &[])?;
    d.reconcile_virtual()?;
    assert_eq!(d.monitors()?.len(), 3);
    assert_eq!(d.screen_status(1)?.identity, first.identity);
    d.destroy_screen(d.screen_status(3)?)?;
    d.destroy_screen(d.screen_status(1)?)?;
    assert_eq!(d.screen_status(2)?.lifecycle.kind, VirtualKind::Headless);
    d.destroy_screen(d.screen_status(2)?)?;
    assert!(d.monitors()?.is_empty());
    d.output.xvfb_drm = Some(drm.clone());
    fs::write(hdmi.join("edid"), [])?;
    d.resize_root(3840, 2160)?;
    scanout(&d, initial.mode.id, &[initial.id])?;
    d.mark_headless()?;
    d.cleanup_virtual()?;
    assert!(d.monitors()?.is_empty());
    fs::remove_dir_all(drm)?;
    Ok(())
}
