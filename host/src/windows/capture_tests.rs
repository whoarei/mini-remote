use super::{parse_frame_times, Desktop};
use crate::shared::{Subscription, Update};
use anyhow::Result;
use mini_core::{keyframe, Quality, VideoOptions};
use std::time::{Duration, Instant};

#[test]
fn timing_replies_accept_legacy_and_extended_desktop_agents() {
    let fields = [87u32, 28125, 9250, 1, 84, 3, 11, 0x887a0026];
    let bytes: Vec<_> = fields.iter().flat_map(|x| x.to_le_bytes()).collect();
    assert_eq!(parse_frame_times(&bytes), Some((fields, true)));
    assert_eq!(
        parse_frame_times(&bytes[..12]),
        Some(([87, 28125, 9250, 0, 0, 0, 0, 0], false))
    );
    for n in [0, 1, 4, 11, 13, 16, 31] {
        assert!(parse_frame_times(&bytes[..n]).is_none());
    }
}

// Exercise the real Rust producer, shared history and C++ encoder, including a
// second subscriber and a refresh on an idle desktop. No network or frame files.
#[test]
#[ignore = "reads the local unlocked desktop, run build/verify.ps1 -DesktopCapture explicitly"]
fn live_desktop_capture() -> Result<()> {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    extern "system" {
        fn WaitForSingleObject(handle: RawHandle, ms: u32) -> u32;
    }
    assert!(!crate::unattended() && super::available());
    let desktop = Desktop::open()?;
    let list = &desktop.list;
    let primary = list.iter().find(|d| d.primary).unwrap();
    for (native, fps) in [(true, 60), (false, 60), (true, 30), (true, 15), (true, 60)] {
        let options = VideoOptions::picture(native, fps, true);
        let dims = options.size(primary.w, primary.h, false);
        let quality = Quality::recommended(dims.0, dims.1);
        let join = |id| Subscription::join(list, primary.id, id, quality, false, options);
        let mut viewers = vec![join(1)?];
        let mut frames = [0, 0];
        let mut wakes = 0;
        let mut formats = [0, 0];
        let start = Instant::now();
        let mut last = [start, start];
        let mut requested = false;
        let mut refreshed = false;
        let mut maximum = Duration::ZERO;
        while start.elapsed() < Duration::from_secs(6) {
            if viewers.len() == 1 && start.elapsed() >= Duration::from_secs(2) {
                viewers.push(join(2)?);
                last[1] = Instant::now();
            }
            if !requested && start.elapsed() >= Duration::from_secs(4) {
                viewers[0].refresh()?;
                requested = true;
            }
            for (i, viewer) in viewers.iter_mut().enumerate() {
                match viewer.poll()? {
                    Update::Format {
                        w, h, hevc, format, ..
                    } => {
                        assert_eq!((w, h), dims);
                        assert!(!hevc);
                        assert_eq!(format.fps, fps);
                        formats[i] += 1;
                    }
                    Update::Frame(bytes, hevc) => {
                        assert!(!hevc && !bytes.is_empty());
                        if frames[i] == 0 {
                            assert!(keyframe(&bytes, false));
                        }
                        if requested && i == 0 && !refreshed {
                            refreshed = keyframe(&bytes, false);
                        }
                        maximum = maximum.max(last[i].elapsed());
                        last[i] = Instant::now();
                        frames[i] += 1;
                    }
                    Update::Wait => {}
                }
                assert!(last[i].elapsed() < Duration::from_millis(800));
            }
            let event = viewers[0].ready.handle().unwrap();
            if let Some(second) = viewers.get(1) {
                assert_eq!(
                    event.as_raw_handle(),
                    second.ready.handle().unwrap().as_raw_handle()
                );
            }
            match unsafe { WaitForSingleObject(event.as_raw_handle(), 3) } {
                0 => wakes += 1,
                258 => {} // WAIT_TIMEOUT
                code => panic!("frame event wait failed: {code}"),
            }
        }
        assert!(wakes > 0);
        assert_eq!(formats, [1, 1]);
        assert!(frames[0] > 12 && frames[1] > 8 && refreshed);
        eprintln!(
            "Desktop {dims:?} @ {fps}, frames {frames:?}, {wakes} wakes, longest gap {} ms",
            maximum.as_millis()
        );
    }
    Ok(())
}
