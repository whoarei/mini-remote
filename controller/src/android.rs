use crate::session::Session;
use anyhow::{bail, ensure, Context, Result};
use jni::{
    objects::{JByteArray, JByteBuffer, JObject, JString},
    sys::{jint, jstring},
    JNIEnv,
};
use mini_core::{
    chat::Hub,
    desktop,
    signaling::{direct, Presence},
    storage,
};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::VecDeque,
    net::{Shutdown, TcpStream},
    sync::{Arc, LazyLock, Mutex},
};

thread_local! { static SESSION:RefCell<Option<Session>>=const { RefCell::new(None) }; }
// Only the current attempt may replace or close the pending TCP socket.
// Peer ownership remains thread-local after the handshake completes.
#[derive(Default)]
struct Pending {
    owner: u64,
    socket: Option<TcpStream>,
    waiting: bool,
}
static PENDING: LazyLock<Mutex<Pending>> = LazyLock::new(Default::default);

impl Pending {
    fn advance(&mut self) -> u64 {
        self.owner = self.owner.wrapping_add(1);
        self.waiting = false;
        if let Some(s) = self.socket.take() {
            let _ = s.shutdown(Shutdown::Both);
        }
        self.owner
    }
}
pub(crate) struct Attempt(u64);
impl Attempt {
    pub fn running(&self) -> bool {
        PENDING.lock().unwrap().owner == self.0
    }
    pub fn track(&self, socket: &TcpStream, waiting: bool) -> Result<()> {
        let mut p = PENDING.lock().unwrap();
        ensure!(p.owner == self.0, "连接已取消");
        p.socket = Some(socket.try_clone()?);
        p.waiting = waiting;
        Ok(())
    }
}
impl Drop for Attempt {
    fn drop(&mut self) {
        let mut p = PENDING.lock().unwrap();
        if p.owner == self.0 {
            p.socket = None;
            p.waiting = false;
        }
    }
}
static HUB: LazyLock<Arc<Hub>> = LazyLock::new(Default::default);
static PRESENCE: Mutex<Option<Presence>> = Mutex::new(None);
static EVENTS: Mutex<VecDeque<Value>> = Mutex::new(VecDeque::new());

pub(super) fn notify(v: Value) {
    let mut q = EVENTS.lock().unwrap();
    if q.len() >= 256 {
        q.pop_front();
    }
    q.push_back(v);
}

fn app(v: Value) -> Result<Value> {
    let op = v["op"].as_str().context("缺少操作")?.to_owned();
    match op.as_str() {
        "inspect_relay" => {
            let invite: mini_core::relay::Invitation =
                v["code"].as_str().context("缺少连接码")?.parse()?;
            return Ok(invite.preview());
        }
        "read_code" => {
            let (ip, id) = mini_core::identity::read_connection_code(
                v["code"].as_str().context("缺少连接码")?,
            )?;
            return Ok(json!({"ip":ip,"id":id}));
        }
        "route" => {
            let ip = v["ip"].as_str().context("缺少地址")?.parse()?;
            ensure!(
                mini_core::signaling::is_device_ipv4(ip),
                "请填写对方的 IPv4 单播地址"
            );
            ensure!(
                !desktop::local().addresses.contains(&ip),
                "这是手机本机地址，请输入电脑的地址"
            );
            return Ok(json!({"add": direct::needs_setup(ip)}));
        }
        "scan" => {
            let hints: Vec<_> = v["hints"]
                .as_array()
                .into_iter()
                .flatten()
                .take(16)
                .filter_map(|s| s.as_str()?.parse().ok())
                .collect();
            let mut devices = serde_json::to_value(desktop::nearby_with_hints(&hints)?)?;
            for device in devices.as_array_mut().context("设备列表无效")? {
                if let Some(id) = device["id"].as_str() {
                    if let Ok(b) = storage::binding::Binding::load(id) {
                        device["bound"] = json!(true);
                        device["paused"] = json!(b.paused);
                    }
                }
            }
            return Ok(json!({"devices":devices,"addresses":desktop::local().addresses}));
        }
        "history_policy" | "history_set" | "history_clear" | "history_list" | "devices"
        | "export" | "restore" | "organize" => {
            return Ok(json!({"result":storage::request(v)?}));
        }
        "forget" => storage::binding::forget(v["host"].as_str().context("请选择设备")?)?,
        "remove" => direct::remove(v["ip"].as_str().context("请选择地址")?.parse()?)?,
        "events" => {
            let mut q = EVENTS.lock().unwrap();
            let count = q.len().min(24);
            return Ok(json!({"events":q.drain(..count).collect::<Vec<_>>()}));
        }
        "chat" => {
            let data = v["command"].clone();
            let listen = data["op"] == "listen";
            let stop = data["op"] == "stop" || (listen && data["on"] == false);
            HUB.command(data, Arc::new(notify))?;
            if stop {
                PRESENCE.lock().unwrap().take();
            } else if listen {
                let mut p = PRESENCE.lock().unwrap();
                if p.is_none() {
                    *p = Some(Presence::start()?);
                }
            }
        }
        "begin" => return Ok(json!({"owner": PENDING.lock().unwrap().advance()})),
        "waiting" => {
            let p = PENDING.lock().unwrap();
            return Ok(json!({"waiting":p.waiting && v["owner"].as_u64()==Some(p.owner)}));
        }
        "cancel" => {
            let mut p = PENDING.lock().unwrap();
            if v["owner"].as_u64() == Some(p.owner) {
                p.advance();
            }
        }
        #[cfg(feature = "test-peer")]
        "fixture" => return crate::fixture::start(&v),
        #[cfg(feature = "test-peer")]
        "ticket" => {
            let (signal, _, _) = mini_core::chat::request::connect("10.0.2.2".parse()?, "")?;
            return Ok(json!({"verified":signal.identity().is_some()}));
        }
        "open" => {
            let owner = v["owner"]
                .as_u64()
                .unwrap_or_else(|| PENDING.lock().unwrap().advance());
            let attempt = Attempt(owner);
            let (session, result) = Session::connect(serde_json::from_value(v)?, &attempt)?;
            ensure!(attempt.running(), "连接已取消");
            SESSION.with(|slot| slot.replace(Some(session)));
            return Ok(result);
        }
        "lost" => SESSION.with(|slot| {
            slot.take();
        }),
        "close" => SESSION.with(|slot| {
            if let Some(s) = slot.take() {
                s.stop()
            }
        }),
        _ => {
            return SESSION.with(|slot| {
                let mut borrow = slot.borrow_mut();
                let session = borrow.as_mut().context("未连接")?;
                if op == "event" {
                    return session.event.take().context("缺少事件");
                }
                session.command(serde_json::from_value(v)?)?;
                Ok(json!({}))
            })
        }
    }
    Ok(json!({}))
}

fn boundary<T: Default>(mut env: JNIEnv<'_>, f: impl FnOnce(&mut JNIEnv<'_>) -> Result<T>) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut env))) {
        Ok(Ok(result)) => result,
        result => {
            let network = matches!(&result, Ok(Err(e)) if e.is::<crate::session::LinkLost>() ||
                e.downcast_ref::<std::io::Error>().is_some_and(|e| matches!(e.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset |
                std::io::ErrorKind::NotConnected |
                std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::TimedOut | std::io::ErrorKind::UnexpectedEof |
                std::io::ErrorKind::HostUnreachable | std::io::ErrorKind::NetworkUnreachable | std::io::ErrorKind::NetworkDown)));
            let msg = match result {
                Ok(Err(e)) => e.to_string(),
                _ => "本机组件异常".into(),
            };
            let _ = env.throw_new(
                if network {
                    "java/net/SocketException"
                } else {
                    "java/lang/IllegalStateException"
                },
                msg,
            );
            T::default()
        }
    }
}
#[no_mangle]
pub extern "system" fn Java_org_miniremote_Native_init(
    env: JNIEnv,
    _: JObject,
    path: JString,
    key: JByteArray,
) {
    boundary(env, |e| {
        let path: String = e.get_string(&path)?.into();
        let Ok(key) = e.convert_byte_array(&key)?.try_into() else {
            bail!("凭据长度无效")
        };
        storage::android::install(path.into(), key)?;
        storage::initialize()?;
        // The desktop archive defaults to on. Phone history is an explicit opt-in.
        if storage::value("history").is_none() {
            storage::request(
                json!({"op":"history_set","policy":{"chat":false,"transfer":false,"connection":false,"days":30}}),
            )?;
        }
        Ok(())
    })
}
#[no_mangle]
pub extern "system" fn Java_org_miniremote_Native_call(
    env: JNIEnv,
    _: JObject,
    request: JString,
) -> jstring {
    boundary(env, |e| {
        let data: String = e.get_string(&request)?.into();
        let response = app(serde_json::from_str(&data)?)?;
        Ok(e.new_string(response.to_string())?.into_raw())
    })
}
#[no_mangle]
pub extern "system" fn Java_org_miniremote_Native_poll(
    env: JNIEnv,
    _: JObject,
    buffer: JByteBuffer,
) -> jint {
    boundary(env, |e| {
        ensure!(e.get_direct_buffer_capacity(&buffer)? >= mini_core::MAX_VIDEO);
        let addr = e.get_direct_buffer_address(&buffer)?;
        // The session executor owns this direct buffer exclusively until return.
        let out = unsafe { std::slice::from_raw_parts_mut(addr, mini_core::MAX_VIDEO) };
        SESSION.with(|slot| slot.borrow_mut().as_mut().context("未连接")?.poll(out))
    })
}
