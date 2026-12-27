//! One local, current-user-only pipe. Check the server owner before sending secrets.
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{Pipes::*, Threading::*},
};

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
struct Local(*mut std::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn sid_string(sid: PSID) -> Result<String> {
    let mut text = null_mut();
    unsafe {
        check(ConvertSidToStringSidW(sid, &mut text))?;
        let _free = Local(text.cast());
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        Ok(String::from_utf16(std::slice::from_raw_parts(text, len))?)
    }
}
fn user() -> Result<String> {
    let mut buf = [0usize; 128];
    let mut len = 0;
    unsafe {
        let mut token = null_mut();
        check(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        let result = check(GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            std::mem::size_of_val(&buf) as u32,
            &mut len,
        ));
        CloseHandle(token);
        result?;
        sid_string((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid)
    }
}
fn name(sid: &str) -> String {
    #[cfg(test)]
    return format!(r"\\.\pipe\mini-remote-test-{}-{sid}", std::process::id());
    // Keep the development fixture isolated from the installed desktop app.
    #[cfg(all(debug_assertions, not(test)))]
    if std::env::var("MINI_CLI_LAB").as_deref() == Ok("1") {
        return format!(r"\\.\pipe\mini-remote-lab-v1-{sid}");
    }
    #[cfg(not(test))]
    format!(r"\\.\pipe\mini-remote-v1-{sid}")
}

#[cfg(test)]
#[test]
fn private_pipe_roundtrip() {
    let (ready, wait) = std::sync::mpsc::channel();
    let worker = thread::spawn(move || {
        let mut file = server().unwrap();
        ready.send(()).unwrap();
        // Back-to-back requests reuse the same single-instance pipe. A
        // new client may arrive while its predecessor is still closing.
        for size in [2_000_000, 0, 64 * 36 * 4, 0] {
            unsafe {
                assert!(
                    ConnectNamedPipe(file.as_raw_handle(), null_mut()) != 0
                        || GetLastError() == ERROR_PIPE_CONNECTED
                );
            }
            handle(
                &mut file,
                &|q| json!({"received":q,"pixels":"x".repeat(size)}),
            )
            .unwrap();
            unsafe { DisconnectNamedPipe(file.as_raw_handle()) };
        }
    });
    wait.recv().unwrap();
    for size in [2_000_000, 0, 64 * 36 * 4, 0] {
        let query = json!({"cmd":"status","n":size});
        let reply = crate::exchange(query.clone()).unwrap();
        assert_eq!(reply["received"], query);
        assert_eq!(reply["pixels"].as_str().unwrap().len(), size);
    }
    worker.join().unwrap();
}
pub fn connect() -> Result<File> {
    open(false)
}
pub fn subscribe() -> Result<File> {
    open(true)
}
fn open(events: bool) -> Result<File> {
    let sid = user()?;
    let path = name(&sid) + if events { "-events" } else { "" };
    let start = Instant::now();
    let file = loop {
        match OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(&path)
        {
            Ok(file) => break file,
            Err(e)
                if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                    && start.elapsed() < Duration::from_secs(3) =>
            {
                // The previous reader may already be closing. Wake as soon as
                // an instance listens, then verify its owner as usual.
                let left = Duration::from_secs(3).saturating_sub(start.elapsed());
                let ms = left.as_millis().max(1) as u32;
                unsafe { check(WaitNamedPipeW(wide(&path).as_ptr(), ms))? };
            }
            Err(e) => return Err(e.into()),
        }
    };
    let mut owner = null_mut();
    let mut sd = null_mut();
    unsafe {
        let rc = GetSecurityInfo(
            file.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        );
        ensure!(rc == ERROR_SUCCESS, "无法验证本机服务");
        let _free = Local(sd);
        ensure!(sid_string(owner)? == sid, "本机服务所属用户不符");
    }
    Ok(file)
}
pub fn wait_readable(file: &File, timeout: Duration) -> Result<()> {
    let start = Instant::now();
    loop {
        let mut n = 0;
        unsafe {
            check(PeekNamedPipe(
                file.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut n,
                null_mut(),
            ))?;
        }
        if n > 0 {
            return Ok(());
        }
        let elapsed = start.elapsed();
        ensure!(elapsed < timeout, "本机请求超时");
        // Most commands (and the final close) complete immediately. Back
        // off for longer operations without occupying a core or busy-waiting.
        let ms = match elapsed.as_millis() {
            0..=24 => 1,
            25..=80 => 4,
            _ => 10,
        };
        thread::sleep(Duration::from_millis(ms).min(timeout - elapsed));
    }
}
fn server() -> Result<File> {
    endpoint(false, true)
}
fn endpoint(events: bool, first: bool) -> Result<File> {
    let sid = user()?;
    let mut sd = null_mut();
    let descriptor = wide(&format!("O:{sid}D:P(A;;GA;;;{sid})"));
    unsafe {
        check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            descriptor.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        ))?;
        let _free = Local(sd);
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as _,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let h = CreateNamedPipeW(
            wide(&(name(&sid) + if events { "-events" } else { "" })).as_ptr(),
            PIPE_ACCESS_DUPLEX
                | if first {
                    FILE_FLAG_FIRST_PIPE_INSTANCE
                } else {
                    0
                },
            PIPE_REJECT_REMOTE_CLIENTS,
            if events { 8 } else { 1 },
            if events { 32 * 1024 } else { 256 * 1024 },
            4096,
            0,
            &sa,
        );
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error().into());
        }
        Ok(File::from_raw_handle(h))
    }
}
/// Subscribers use separate bounded instances. They never occupy the command pipe.
pub fn serve_events(subscribe: fn() -> std::sync::mpsc::Receiver<Vec<u8>>) -> Result<()> {
    for index in 0..8 {
        let mut file = endpoint(true, index == 0)?;
        thread::spawn(move || {
            let h = file.as_raw_handle();
            loop {
                if unsafe {
                    ConnectNamedPipe(h, null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED
                } {
                    let rx = subscribe();
                    if unsafe { SetNamedPipeHandleState(h, &PIPE_NOWAIT, null_mut(), null_mut()) }
                        == 0
                    {
                        break;
                    }
                    loop {
                        let line = match rx.recv_timeout(Duration::from_secs(3)) {
                            Ok(line) => line,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => vec![b'\n'],
                            Err(_) => break,
                        };
                        if write_response(&mut file, &line).is_err() {
                            break;
                        }
                    }
                    if unsafe { SetNamedPipeHandleState(h, &PIPE_WAIT, null_mut(), null_mut()) }
                        == 0
                    {
                        break;
                    }
                }
                unsafe {
                    DisconnectNamedPipe(h);
                }
            }
        });
    }
    Ok(())
}
fn handle(file: &mut File, dispatch: &impl Fn(Value) -> Value) -> Result<()> {
    let mut request = Vec::new();
    let start = Instant::now();
    loop {
        let remaining = Duration::from_secs(2).saturating_sub(start.elapsed());
        wait_readable(file, remaining)?;
        let mut buf = [0; 4096];
        let n = file.read(&mut buf)?;
        ensure!(n > 0 && request.len() + n <= 4096);
        request.extend_from_slice(&buf[..n]);
        if request.last() == Some(&b'\n') {
            break;
        }
    }
    let response = dispatch(serde_json::from_slice(&request)?);
    let mut data = serde_json::to_vec(&response)?;
    if data.len() >= crate::MAX_REPLY_BYTES {
        data = serde_json::to_vec(&json!({"error":"too_large","message":"结果过大"}))?;
    }
    data.push(b'\n');
    // Never block the only server instance on a stalled screenshot reader.
    let mode = PIPE_NOWAIT;
    unsafe {
        check(SetNamedPipeHandleState(
            file.as_raw_handle(),
            &mode,
            null_mut(),
            null_mut(),
        ))?;
    }
    let sent = write_response(file, &data);
    unsafe {
        check(SetNamedPipeHandleState(
            file.as_raw_handle(),
            &PIPE_WAIT,
            null_mut(),
            null_mut(),
        ))?;
    }
    sent?;
    // Wait for the client to close, without an unbounded FlushFileBuffers.
    let _ = wait_readable(file, Duration::from_secs(2));
    Ok(())
}
fn write_response(file: &mut File, mut data: &[u8]) -> Result<()> {
    let start = Instant::now();
    while !data.is_empty() {
        ensure!(start.elapsed() < Duration::from_secs(6), "读取结果超时");
        let n = file.write(&data[..data.len().min(64 * 1024)])?;
        if n == 0 {
            thread::sleep(Duration::from_millis(2));
        }
        data = &data[n..];
    }
    Ok(())
}
pub fn serve(dispatch: impl Fn(Value) -> Value) -> Result<()> {
    let mut file = server()?;
    let h = file.as_raw_handle();
    loop {
        unsafe {
            if ConnectNamedPipe(h, null_mut()) == 0 && GetLastError() != ERROR_PIPE_CONNECTED {
                DisconnectNamedPipe(h);
                thread::sleep(Duration::from_millis(50));
                continue;
            }
        }
        let _ = handle(&mut file, &dispatch);
        unsafe {
            DisconnectNamedPipe(h);
        }
    }
}
