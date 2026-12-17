//! A pending decision is scoped to one worker. A trust click alone never
//! writes a grant: the worker first has to accept this exact live request.
use anyhow::{ensure, Result};
use mini_core::{
    access::Approval,
    host_policy::{fingerprint, RequestKind, APPROVAL_TTL, COMMIT_TTL},
};
use std::time::Instant;

pub(super) struct Review {
    id: u64,
    binding: Option<(String, String)>,
    kind: RequestKind,
    sent: Option<&'static str>,
    started: Instant,
}

impl Review {
    pub fn parse(line: &str) -> Result<Self> {
        let parts: Vec<_> = line.splitn(5, ' ').collect();
        let (id, binding, kind) = match parts.as_slice() {
            ["APPROVE", "once", _, _, id] => (*id, None, RequestKind::Control),
            ["APPROVE", kind @ ("bind" | "bind_code" | "bind_password"), _, tag, rest] => {
                let Some((name, id)) = rest.rsplit_once(' ') else {
                    anyhow::bail!("missing name")
                };
                ensure!(mini_core::access::valid_device_name(name));
                ensure!(tag.len() == 16 && tag.bytes().all(|b| b.is_ascii_hexdigit()));
                (
                    id,
                    Some((tag.to_string(), name.to_string())),
                    RequestKind::from_method(kind)?,
                )
            }
            _ => anyhow::bail!("invalid approval"),
        };
        Ok(Self {
            id: id.parse()?,
            binding,
            kind,
            sent: None,
            started: Instant::now(),
        })
    }

    pub fn decision(&self, id: u64, allow: bool, trust: bool) -> Result<&'static str> {
        ensure!(self.id == id && self.sent.is_none() && self.started.elapsed() < APPROVAL_TTL);
        if !allow {
            return Ok("NO");
        }
        let action = self.kind.approve(if trust {
            Approval::Trust
        } else {
            Approval::Once
        })?;
        Ok(if action == Approval::Trust {
            "TRUST"
        } else {
            "YES"
        })
    }

    pub fn mark_sent(&mut self, command: &'static str) {
        self.sent = Some(command);
        self.started = Instant::now();
    }

    pub fn matches_grant(&self, id: u64, key: &str, name: &str) -> bool {
        self.id == id
            && self.started.elapsed() < COMMIT_TTL
            && self.sent == Some("TRUST")
            && self
                .binding
                .as_ref()
                .is_some_and(|(tag, n)| *tag == fingerprint(key) && n == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approvals_are_single_use_scoped_and_expire() -> Result<()> {
        let mut review = Review::parse("APPROVE once 10.0.0.1 code 7")?;
        assert!(review.decision(8, true, false).is_err());
        assert!(review.decision(8, false, false).is_err());
        assert!(review.decision(7, true, true).is_err());
        assert_eq!(review.decision(7, true, false)?, "YES");
        review.started -= APPROVAL_TTL;
        assert!(review.decision(7, true, false).is_err());
        Ok(())
    }

    #[test]
    fn trust_matches_the_entire_display_name() -> Result<()> {
        let key = "ab".repeat(32);
        let mut review = Review::parse(&format!(
            "APPROVE bind_code 10.0.0.2 {} 书房 水獭 7",
            fingerprint(&key)
        ))?;
        review.mark_sent("TRUST");
        assert!(review.matches_grant(7, &key, "书房 水獭"));
        assert!(!review.matches_grant(7, &key, "书房"));
        Ok(())
    }

    #[test]
    fn only_the_matching_accepted_trust_request_can_be_saved() -> Result<()> {
        let key = "ab".repeat(32);
        for kind in ["bind", "bind_code", "bind_password"] {
            let mut review = Review::parse(&format!(
                "APPROVE {kind} 10.0.0.2 {} PC 1",
                fingerprint(&key)
            ))?;
            assert_eq!(review.decision(1, true, false).is_ok(), kind != "bind");
            assert!(!review.matches_grant(1, &key, "PC"));
            let command = review.decision(1, true, true)?;
            review.mark_sent(command);
            assert!(review.decision(1, true, true).is_err());
            assert!(review.matches_grant(1, &key, "PC"));
            assert!(!review.matches_grant(2, &key, "PC"));
            assert!(!review.matches_grant(1, &key, "OTHER"));
            assert!(!review.matches_grant(1, &"cd".repeat(32), "PC"));
        }
        Ok(())
    }
}
