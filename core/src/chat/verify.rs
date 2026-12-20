//! Optional user confirmation. This has no access to desktop grants.
use super::*;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};

const TTL: Duration = Duration::from_secs(120);
static ATTEMPTS: Mutex<Vec<Instant>> = Mutex::new(Vec::new());
enum Stage {
    Show(Spake2<Ed25519Group>),
    Ask(Vec<u8>),
    Wait(Vec<u8>),
    Confirm(Vec<u8>),
}
#[derive(Default)]
pub(super) struct Check {
    active: Option<(String, Instant, Stage)>,
}
fn ids(binding: &[u8; 32]) -> (Identity, Identity) {
    (
        Identity::new(&[b"mini-remote/verify/1/input".as_slice(), binding].concat()),
        Identity::new(&[b"mini-remote/verify/1/display".as_slice(), binding].concat()),
    )
}
fn mac(secret: &[u8], binding: &[u8; 32], role: u8) -> Result<Hmac<Sha256>> {
    let mut m =
        Hmac::<Sha256>::new_from_slice(secret).map_err(|_| anyhow::anyhow!("confirmation"))?;
    m.update(b"mini-remote/verify/v1\0");
    m.update(binding);
    m.update(&[role]);
    Ok(m)
}
fn packet(op: &str, token: &str, data: &[u8]) -> Value {
    json!({"t":"verify","kind":op,"token":token,"data":hex::encode(data)})
}
impl Check {
    pub(super) fn step(
        &mut self,
        local: bool,
        v: &Value,
        peer: &mut crate::identity::Peer,
        emit: &dyn Fn(Value),
    ) -> Result<Option<Value>> {
        let op = string(v, if local { "op" } else { "kind" })?;
        if self
            .active
            .as_ref()
            .is_some_and(|(_, time, _)| time.elapsed() >= TTL)
        {
            self.active = None;
        }
        if local && op == "verify_show" {
            let mut attempts = ATTEMPTS.lock().unwrap();
            attempts.retain(|t| t.elapsed() < TTL);
            if attempts.len() >= 5 {
                emit(json!({"t":"verify_failed","message":"尝试过多，请两分钟后重试"}));
                return Ok(None);
            }
            attempts.push(Instant::now());
            drop(attempts);
            let token = id();
            let code = format!("{:08}", rand::random_range(0..100_000_000u32));
            let (a, b) = ids(&peer.binding);
            let (pending, msg) =
                Spake2::<Ed25519Group>::start_b(&Password::new(code.as_bytes()), &a, &b);
            self.active = Some((token.clone(), Instant::now(), Stage::Show(pending)));
            emit(json!({"t":"verify_code","code":code,"token":token}));
            return Ok(Some(packet("ask", &token, &msg)));
        }
        let token = string(v, "token")?;
        ensure!(token.len() == 32 && token.bytes().all(|x| x.is_ascii_hexdigit()));
        if !local && op == "ask" {
            if self
                .active
                .as_ref()
                .is_some_and(|(_, _, s)| !matches!(s, Stage::Ask(_)))
            {
                return Ok(Some(packet("cancel", token, &[])));
            }
            let data = hex::decode(string(v, "data")?)?;
            ensure!(data.len() == 33);
            self.active = Some((token.into(), Instant::now(), Stage::Ask(data)));
            emit(json!({"t":"verify_request","token":token}));
            return Ok(None);
        }
        if self.active.as_ref().is_none_or(|(k, _, _)| k != token) {
            if local {
                emit(json!({"t":"verify_failed","message":"核验请求已过期"}));
            }
            return Ok(None);
        }
        // Consume before checking: no guessing twice against one displayed code.
        let (_, started, state) = self.active.take().unwrap();
        let fail =
            || emit(json!({"t":"verify_failed","message":"核验取消或验证码不匹配，请重新生成"}));
        match (local, op, state) {
            (true, "verify_input", Stage::Ask(data)) => {
                let code = string(v, "code")?;
                ensure!(code.len() == 8 && code.bytes().all(|b| b.is_ascii_digit()));
                let (a, b) = ids(&peer.binding);
                let (pending, msg) =
                    Spake2::<Ed25519Group>::start_a(&Password::new(code.as_bytes()), &a, &b);
                let secret = pending
                    .finish(&data)
                    .map_err(|_| anyhow::anyhow!("invalid verification"))?;
                let proof = mac(&secret, &peer.binding, 0)?.finalize().into_bytes();
                self.active = Some((token.into(), started, Stage::Wait(secret)));
                Ok(Some(packet(
                    "reply",
                    token,
                    &[msg.as_slice(), proof.as_slice()].concat(),
                )))
            }
            (false, "reply", Stage::Show(pending)) => {
                let body = hex::decode(string(v, "data")?)?;
                ensure!(body.len() == 65);
                let secret = pending
                    .finish(&body[..33])
                    .map_err(|_| anyhow::anyhow!("invalid verification"))?;
                if mac(&secret, &peer.binding, 0)?
                    .verify_slice(&body[33..])
                    .is_err()
                {
                    fail();
                    return Ok(Some(packet("cancel", token, &[])));
                }
                self.active = Some((token.into(), started, Stage::Confirm(secret)));
                emit(json!({"t":"verify_confirm","token":token}));
                Ok(None)
            }
            (true, "verify_approve", Stage::Confirm(secret)) => {
                let proof = mac(&secret, &peer.binding, 1)?.finalize().into_bytes();
                peer.mark()?;
                emit(json!({"t":"verified","peer":peer.id}));
                Ok(Some(packet("accepted", token, &proof)))
            }
            (false, "accepted", Stage::Wait(secret)) => {
                mac(&secret, &peer.binding, 1)?
                    .verify_slice(&hex::decode(string(v, "data")?)?)
                    .map_err(|_| anyhow::anyhow!("invalid verification"))?;
                peer.mark()?;
                emit(json!({"t":"verified","peer":peer.id}));
                Ok(None)
            }
            (false, "cancel", _) => {
                fail();
                Ok(None)
            }
            _ => {
                fail();
                Ok(Some(packet("cancel", token, &[])))
            }
        }
    }
}
