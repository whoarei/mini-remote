//! Observe hardware activity while hosting a controller. XTest also changes
//! the shared pointer, so polling its position cannot identify local users.
use anyhow::{ensure, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::{
        xinput::{self as xi, Device, DeviceType, XIEventMask as Mask},
        Event,
    },
    rust_connection::RustConnection,
};

const GRACE: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Activity {
    moved: Option<Instant>,
    paused: bool,
    buttons: BTreeSet<(u16, u32)>,
}
impl Activity {
    fn flags(&self, now: Instant) -> (bool, bool) {
        let recent = self
            .moved
            .is_some_and(|t| now.saturating_duration_since(t) < GRACE);
        (recent || !self.buttons.is_empty(), self.paused)
    }
}

#[derive(Default)]
struct Motion {
    start: Option<Instant>,
    delta: [f64; 2],
    absolute: bool,
    last: [Option<f64>; 2],
}
impl Motion {
    fn sample(&mut self, now: Instant, mask: u32, axes: &[xi::Fp3232]) -> bool {
        if self
            .start
            .is_none_or(|t| now.duration_since(t) > Duration::from_millis(160))
        {
            self.start = Some(now);
            self.delta = [0.; 2];
        }
        let mut values = axes.iter();
        for axis in 0..2 {
            if mask & (1 << axis) == 0 {
                continue;
            }
            let Some(v) = values.next() else { break };
            let value = f64::from(v.integral) + f64::from(v.frac) / 4294967296.;
            self.delta[axis] += if self.absolute {
                self.last[axis].replace(value).map_or(0., |old| value - old)
            } else {
                value
            };
        }
        if self.delta[0].abs() + self.delta[1].abs() >= 6. {
            self.start = None;
            return true;
        }
        false
    }
}

struct Observer {
    x: RustConnection,
    devices: BTreeMap<u16, Motion>,
}
impl Observer {
    fn open() -> Result<Self> {
        let (x, n) = x11rb::connect(None)?;
        let root = x.setup().roots[n].root;
        let v = xi::xi_query_version(&x, 2, 1)?.reply()?;
        ensure!((v.major_version, v.minor_version) >= (2, 1));
        let events = Mask::RAW_KEY_PRESS
            | Mask::RAW_KEY_RELEASE
            | Mask::RAW_MOTION
            | Mask::RAW_BUTTON_PRESS
            | Mask::RAW_BUTTON_RELEASE;
        xi::xi_select_events(
            &x,
            root,
            &[
                xi::EventMask {
                    deviceid: Device::ALL_MASTER.into(),
                    mask: vec![events],
                },
                xi::EventMask {
                    deviceid: Device::ALL.into(),
                    mask: vec![Mask::HIERARCHY],
                },
            ],
        )?
        .check()?;
        let mut observer = Self {
            x,
            devices: BTreeMap::new(),
        };
        observer.refresh()?;
        Ok(observer)
    }
    fn refresh(&mut self) -> Result<()> {
        let info = xi::xi_query_device(&self.x, Device::ALL)?.reply()?;
        self.devices.clear();
        for d in info.infos {
            if !d.enabled
                || !matches!(
                    d.type_,
                    DeviceType::SLAVE_POINTER | DeviceType::SLAVE_KEYBOARD
                )
                || String::from_utf8_lossy(&d.name)
                    .to_ascii_uppercase()
                    .contains("XTEST")
            {
                continue;
            }
            let absolute = d.classes.iter().any(|c| {
                c.data
                    .as_valuator()
                    .is_some_and(|v| v.number == 0 && v.mode == xi::ValuatorMode::ABSOLUTE)
            });
            self.devices.insert(
                d.deviceid,
                Motion {
                    absolute,
                    ..Default::default()
                },
            );
        }
        Ok(())
    }
    fn poll(&mut self, state: &mut Activity, now: Instant) -> Result<()> {
        for _ in 0..256 {
            let Some(event) = self.x.poll_for_event()? else {
                break;
            };
            match event {
                Event::XinputHierarchy(_) => {
                    self.refresh()?;
                    state
                        .buttons
                        .retain(|(id, _)| self.devices.contains_key(id));
                }
                Event::XinputRawKeyPress(e) | Event::XinputRawKeyRelease(e)
                    if self.devices.contains_key(&e.sourceid) =>
                {
                    state.moved = Some(now)
                }
                Event::XinputRawButtonPress(e) if self.devices.contains_key(&e.sourceid) => {
                    state.buttons.insert((e.sourceid, e.detail));
                    state.moved = Some(now);
                }
                Event::XinputRawButtonRelease(e) if self.devices.contains_key(&e.sourceid) => {
                    state.buttons.remove(&(e.sourceid, e.detail));
                    state.moved = Some(now);
                }
                Event::XinputRawMotion(e) => {
                    if let Some(m) = self.devices.get_mut(&e.sourceid) {
                        if m.sample(
                            now,
                            e.valuator_mask.first().copied().unwrap_or(0),
                            &e.axisvalues_raw,
                        ) {
                            state.moved = Some(now);
                        }
                    }
                }
                _ => (),
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Local {
    users: usize,
    observer: Option<Observer>,
    state: Activity,
}
static LOCAL: LazyLock<Mutex<Local>> = LazyLock::new(Default::default);
pub struct Monitor;
impl Monitor {
    pub fn start() -> Self {
        let mut local = LOCAL.lock().unwrap();
        if local.users == 0 {
            local.observer = Observer::open().ok();
            if local.observer.is_none() {
                mini_core::telemetry::log("physical_input_unavailable", serde_json::json!({}));
            }
        }
        local.users += 1;
        Self
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        let mut local = LOCAL.lock().unwrap();
        local.users -= 1;
        if local.users == 0 {
            local.observer = None;
            local.state.buttons.clear();
        }
    }
}

pub fn command(action: &str) {
    let mut local = LOCAL.lock().unwrap();
    match action {
        "PAUSE" => local.state.paused = true,
        "RESUME" => local.state.paused = false,
        "RECLAIM" => (),
        _ => return,
    }
    local.state.moved = Some(Instant::now());
}
pub fn priority() -> (bool, bool) {
    let now = Instant::now();
    let mut local = LOCAL.lock().unwrap();
    let Local {
        observer, state, ..
    } = &mut *local;
    if observer
        .as_mut()
        .is_some_and(|m| m.poll(state, now).is_err())
    {
        *observer = None;
        state.buttons.clear();
        mini_core::telemetry::log("physical_input_unavailable", serde_json::json!({}));
    }
    state.flags(now)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jitter_drag_and_local_timeout() {
        let t = Instant::now();
        let mut m = Motion::default();
        let x = |integral| [xi::Fp3232 { integral, frac: 0 }];
        assert!(!m.sample(t, 1, &x(2)));
        assert!(!m.sample(t, 1, &x(-2)));
        assert!(!m.sample(t, 1, &x(5)));
        assert!(!m.sample(t + Duration::from_millis(200), 1, &x(2)));
        assert!(m.sample(t + Duration::from_millis(210), 1, &x(4)));
        let mut state = Activity {
            moved: Some(t),
            ..Default::default()
        };
        assert!(state.flags(t + Duration::from_millis(2999)).0);
        assert!(!state.flags(t + GRACE).0);
        state.buttons.insert((2, 1));
        assert!(state.flags(t + GRACE).0);
    }
    #[test]
    #[ignore = "only run in isolated Xvfb"]
    fn xtest_does_not_reclaim() -> Result<()> {
        ensure!(
            std::env::var("MINI_XVFB_TEST").as_deref() == Ok("1")
                && std::env::var("DISPLAY")?.starts_with(':')
                && !std::env::var("DISPLAY")?.starts_with(":0"),
            "run under xvfb-run -a with MINI_XVFB_TEST=1"
        );
        let mut observer = Observer::open()?;
        let mut state = Activity::default();
        let (x, n) = x11rb::connect(None)?;
        for (event, code) in [(6, 0), (4, 1), (5, 1), (2, 38), (3, 38)] {
            x11rb::protocol::xtest::fake_input(
                &x,
                event,
                code,
                0,
                x.setup().roots[n].root,
                113,
                87,
                0,
            )?
            .check()?;
        }
        observer.poll(&mut state, Instant::now())?;
        assert_eq!(state.flags(Instant::now()), (false, false));

        // Positive control: classify the lab keyboard as hardware in this
        // observer only. Otherwise a broken subscription would also pass.
        let devices = xi::xi_query_device(&x, Device::ALL)?.reply()?;
        let keyboard = devices
            .infos
            .iter()
            .find(|d| {
                d.type_ == DeviceType::SLAVE_KEYBOARD
                    && String::from_utf8_lossy(&d.name).contains("XTEST")
            })
            .expect("Xvfb XTEST keyboard");
        assert!(observer
            .devices
            .insert(keyboard.deviceid, Motion::default())
            .is_none());
        for event in [2, 3] {
            x11rb::protocol::xtest::fake_input(&x, event, 38, 0, x.setup().roots[n].root, 0, 0, 0)?
                .check()?;
        }
        observer.poll(&mut state, Instant::now())?;
        assert!(state.flags(Instant::now()).0);
        Ok(())
    }
}
