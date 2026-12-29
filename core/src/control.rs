//! Negotiated separately from video epochs. A lease is scoped to one
//! authenticated connection, never a bearer token or permission to connect.
use serde::{Deserialize, Serialize};

#[cfg(any(windows, target_os = "linux"))]
pub mod direction;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// First click, consumed entirely by the viewer.
    Claim,
    /// Explicit toolbar action. Still subject to held keys and local priority.
    Take,
    Yield,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
pub enum Mode {
    Owner = 1,
    Free,
    Busy,
    Idle,
    Held,
    Local,
    Paused,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub version: u32,
    pub mode: Mode,
    /// Host-local connection number. Do not broadcast addresses or identities.
    pub owner: u64,
}

impl Status {
    pub fn initial(negotiated: bool, watch: bool) -> Self {
        Self {
            version: 0,
            mode: if negotiated || watch {
                Mode::Paused
            } else {
                Mode::Owner
            },
            owner: 0,
        }
    }
    pub fn owns(self) -> bool {
        self.mode == Mode::Owner
    }
    pub fn lease(self) -> Option<u32> {
        (self.version != 0).then_some(self.version)
    }
    pub fn allows(self, action: Action) -> bool {
        self.version != 0
            && match action {
                Action::Yield => self.owns(),
                Action::Claim => matches!(self.mode, Mode::Free | Mode::Idle),
                Action::Take => matches!(self.mode, Mode::Free | Mode::Idle | Mode::Busy),
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Msg;
    #[test]
    fn old_json_and_optional_input_lease() {
        let old = r#"{"t":"key","epoch":1,"id":1,"scan":29,"down":true}"#;
        let mut m = serde_json::from_str::<Msg>(old).unwrap();
        assert_eq!(serde_json::to_string(&m).unwrap(), old);
        if let Msg::Key { lease, .. } = &mut m {
            *lease = Some(9);
        }
        assert!(matches!(
            serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap(),
            Msg::Key { lease: Some(9), .. }
        ));
        assert!(Status::initial(false, false).owns());
        assert!(!Status::initial(true, false).owns());
        assert!(!Status::initial(false, true).owns());
    }
}
