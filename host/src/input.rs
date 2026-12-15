//! One physical desktop, with separate ownership of held keys and buttons.
use anyhow::Result;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};

type Control = (bool, u16);
static OWNERS: Mutex<BTreeMap<Control, usize>> = Mutex::new(BTreeMap::new());

// Block remote clicks/keystrokes while the local user decides on a request.
pub static PAUSED: Mutex<bool> = Mutex::new(false);

#[derive(Default)]
pub struct Held(BTreeSet<Control>);
impl Held {
    pub fn toggle(
        &mut self,
        control: Control,
        down: bool,
        inject: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        if self.0.contains(&control) == down {
            return Ok(());
        }
        let mut owners = OWNERS.lock().unwrap();
        if down {
            if !owners.contains_key(&control) {
                inject()?;
            }
            *owners.entry(control).or_default() += 1;
            self.0.insert(control);
        } else {
            self.0.remove(&control);
            let count = owners.get_mut(&control).unwrap();
            *count -= 1;
            if *count == 0 {
                owners.remove(&control);
                inject()?;
            }
        }
        Ok(())
    }
    pub fn controls(&self) -> BTreeSet<Control> {
        self.0.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_only_after_last_owner() -> Result<()> {
        let (mut a, mut b) = (Held::default(), Held::default());
        for key in [(true, 29), (false, 1)] {
            let mut events = vec![];
            for (owner, down) in [
                (0, true),
                (0, true),
                (1, true),
                (0, false),
                (0, false),
                (1, false),
            ] {
                let held = if owner == 0 { &mut a } else { &mut b };
                held.toggle(key, down, || {
                    events.push((owner, down));
                    Ok(())
                })?;
            }
            assert_eq!(events, [(0, true), (1, false)]);
        }
        Ok(())
    }
}
