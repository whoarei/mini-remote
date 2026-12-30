//! A rejected Windows input is local to that event. Losing the desktop or
//! the console channel still ends the session.
use crate::input::Held;
use anyhow::{bail, Result};
use mini_core::telemetry::log;
use serde_json::json;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Event {
    Move(i32, i32),
    Key(u16, bool),
    Button(u16, bool),
    Wheel(u16),
}

#[derive(Debug)]
pub(super) enum Failure {
    Rejected,
    Unavailable,
}

pub(super) struct Input<F = fn(Event) -> Result<(), Failure>> {
    send: F,
    held: Held,
    release_pending: bool,
    last_report: Option<Instant>,
}

impl<F: FnMut(Event) -> Result<(), Failure>> Input<F> {
    pub(super) fn held(&self) -> bool {
        !self.held.is_empty()
    }
    pub(super) fn left_held(&self) -> bool {
        self.held.has_button(1)
    }
    pub(super) fn new(send: F) -> Self {
        Self {
            send,
            held: Held::default(),
            release_pending: false,
            last_report: None,
        }
    }

    fn send_once(&mut self, event: Event) -> Result<(), Failure> {
        let send = &mut self.send;
        match event {
            Event::Key(code, down) => self.held.toggle((true, code), down, || send(event)),
            Event::Button(code, down) => self.held.toggle((false, code), down, || send(event)),
            _ => send(event),
        }
    }

    fn report_rejection(&mut self, event: Event) {
        if self
            .last_report
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
        {
            return;
        }
        self.last_report = Some(Instant::now());
        let kind = match event {
            Event::Key(..) => "key",
            Event::Move(..) => "pointer",
            Event::Button(..) => "button",
            Event::Wheel(..) => "wheel",
        };
        log("input_rejected", json!({"kind":kind}));
    }

    // Only retry releases of controls actually held by this connection.
    // Never queue a press, click or scroll for a later foreground window.
    pub(super) fn release(&mut self) -> Result<()> {
        self.release_pending = false;
        for (key, code) in self.held.controls() {
            let up = if key {
                Event::Key(code, false)
            } else {
                Event::Button(code, false)
            };
            if let Err(reason) = self.send_once(up) {
                self.release_pending = true;
                match reason {
                    Failure::Rejected => self.report_rejection(up),
                    Failure::Unavailable => bail!("input desktop or channel unavailable"),
                }
            }
        }
        Ok(())
    }

    pub(super) fn dispatch(&mut self, event: Event) -> Result<bool> {
        if self.release_pending {
            self.release()?;
            if self.release_pending {
                return Ok(false);
            }
        }
        match self.send_once(event) {
            Ok(()) => Ok(true),
            Err(Failure::Unavailable) => bail!("input desktop or channel unavailable"),
            Err(Failure::Rejected) => {
                self.report_rejection(event);
                self.release()?;
                Ok(false)
            }
        }
    }

    pub(super) fn mouse(
        &mut self,
        target: (i32, i32),
        button: u8,
        down: bool,
    ) -> Result<Option<(i32, i32)>> {
        if (1..=3).contains(&button) && !down && !self.held.has_button(button) {
            return Ok(None);
        }
        // If positioning failed, a click would land at the old cursor location.
        if !self.dispatch(Event::Move(target.0, target.1))? {
            return Ok(None);
        }
        match button {
            1..=3 => {
                self.dispatch(Event::Button(button.into(), down))?;
            }
            4..=7 => {
                self.dispatch(Event::Wheel(button.into()))?;
            }
            _ => {}
        }
        Ok(Some(target))
    }
}

#[cfg(test)]
mod tests;
