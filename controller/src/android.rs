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
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, LazyLock, Mutex,
    },
};

thread_local! { static SESSION:RefCell<Option<Session>>=const { RefCell::new(None) }; }
static GENERATION: AtomicU64 = AtomicU64::new(0);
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
        "scan" => {
            let mut devices = serde_json::to_value(desktop::nearby()?)?;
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
        "cancel" => {
            GENERATION.fetch_add(1, Ordering::SeqCst);
        }
        #[cfg(feature = "test-peer")]
        "fixture" => return crate::fixture::start(&v),
        "open" => {
            let generation = GENERATION.load(Ordering::SeqCst);
            let (session, result) = Session::connect(serde_json::from_value(v)?, || {
                generation == GENERATION.load(Ordering::SeqCst)
            })?;
            SESSION.with(|slot| slot.replace(Some(session)));
            return Ok(result);
        }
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
            let msg = match result {
                Ok(Err(e)) => e.to_string(),
                _ => "本机组件异常".into(),
            };
            let _ = env.throw_new("java/lang/IllegalStateException", msg);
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
        // The phone only exposes in-session conversations. Don't silently
        // accumulate an archive that has no management UI.
        storage::request(
            json!({"op":"history_set","policy":{"chat":false,"transfer":false,"connection":false,"days":0}}),
        )?;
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
