use crate::{
    signaling::{tunnel::Tunnel, Signal},
    telemetry::log,
    Msg,
};
use anyhow::{ensure, Context, Result};
use serde_json::json;
#[cfg(unix)]
pub mod relay;
pub mod view;
#[cfg(windows)]
pub mod wake;
#[cfg(target_os = "linux")]
#[path = "rtc/wake_linux.rs"]
pub mod wake;
use std::{
    ffi::{c_char, CStr, CString},
    net::Ipv4Addr,
    time::{Duration, Instant},
};
extern "C" {
    fn mini_init(ip: *const c_char, host: i32, ssrc: u32) -> i32;
    fn mini_local(host: i32, buf: *mut u8, len: i32) -> i32;
    fn mini_remote(host: i32, desc: *const c_char) -> i32;
    fn mini_ready() -> i32;
    fn mini_video_drops(incomplete: *mut u32) -> u32;
    fn mini_video_stats(hevc: i32, stats: *mut PacketStats);
    fn mini_refresh() -> i32;
    fn mini_next(stream: i32, dst: *mut u8, cap: i32, ts: *mut u32) -> i32;
    fn mini_send(stream: i32, data: *const u8, size: i32, ts: u32) -> i32;
    fn mini_stop();
}
fn check(n: i32) -> Result<i32> {
    ensure!(n >= 0, "rtc error {n}");
    Ok(n)
}
const CURSOR_ATTRIBUTE: &str = "a=x-mini-cursor-shape:1";
const VIRTUAL_ATTRIBUTE: &str = "a=x-mini-virtual:1";
const VIRTUAL_LIFECYCLE: &str = "a=x-mini-virtual-lifecycle:2";
const CLIPBOARD_KEYS: &str = "a=x-mini-clipboard-keys:1";
const FILE_TCP: &str = "a=x-mini-file-tcp:1";
const FILE_POLICY: &str = "a=x-mini-file-policy:1";
const FILE_READ: &str = "a=x-mini-file-read:1";
const DESKTOP_PLATFORM: bool = cfg!(any(target_os = "linux", target_os = "windows"));

fn supports_virtual(sdp: &str, modern: bool, handoff: bool, input_control: bool) -> bool {
    DESKTOP_PLATFORM
        && modern
        && handoff
        && input_control
        && sdp.lines().any(|line| line == VIRTUAL_ATTRIBUTE)
}

fn supports_lifecycle(sdp: &str, virtual_display: bool) -> bool {
    virtual_display && sdp.lines().any(|line| line == VIRTUAL_LIFECYCLE)
}

fn supports_cursor(sdp: &str, view_only: bool) -> bool {
    !view_only && sdp.lines().any(|line| line == CURSOR_ATTRIBUTE)
}
fn supports_clipboard_keys(sdp: &str, text: bool, input_control: bool) -> bool {
    text && input_control && sdp.lines().any(|line| line == CLIPBOARD_KEYS)
}
fn supports_files(sdp: &str, available: bool, clipboard_keys: bool) -> bool {
    DESKTOP_PLATFORM && available && clipboard_keys && sdp.lines().any(|line| line == FILE_TCP)
}
fn clean_sdp(sdp: &str, ip: Ipv4Addr) -> Result<String> {
    let mut out = String::new();
    let mut count = 0;
    for l in sdp.lines() {
        if l.starts_with("a=candidate:") {
            let p: Vec<_> = l.split_ascii_whitespace().collect();
            if p.len() < 8
                || !p[2].eq_ignore_ascii_case("udp")
                || p[4] != ip.to_string()
                || p[7] != "host"
            {
                continue;
            }
            count += 1;
        }
        out.push_str(l);
        out.push_str("\r\n");
    }
    ensure!(
        count > 0 && out.contains("a=fingerprint:"),
        "no matching UDP host candidate or fingerprint"
    );
    Ok(out)
}

const TUNNEL_SDP: &str = "mini-remote/relay/1\r\n";

// Only the local native adapter chooses the destination of incoming UDP.
// BUNDLE gives all media and data channels the same ICE socket.
fn native_port(sdp: &str) -> Result<u16> {
    let mut port = None;
    for line in sdp.lines().filter(|l| l.starts_with("a=candidate:")) {
        let candidate: u16 = line
            .split_ascii_whitespace()
            .nth(5)
            .context("missing ICE port")?
            .parse()?;
        ensure!(
            candidate != 0 && port.is_none_or(|p| p == candidate),
            "expected a single bundled ICE port"
        );
        port = Some(candidate);
    }
    port.context("missing loopback candidate")
}

fn tunnel_sdp(raw: &str, port: u16) -> Result<String> {
    let description = raw
        .strip_prefix(TUNNEL_SDP)
        .context("中继协议不匹配，请升级两端")?;
    let sdp = clean_sdp(description, Ipv4Addr::LOCALHOST)?;
    let mut out = String::new();
    for line in sdp.lines() {
        if line.starts_with("a=candidate:") {
            // Never pass along the remote port, address, extensions or priority.
            out.push_str(&format!(
                "a=candidate:1 1 UDP 2130706431 127.0.0.1 {port} typ host\r\n"
            ));
        } else {
            ensure!(!line.contains(['\r', '\0']) && !line.starts_with("a=remote-candidates:"));
            out.push_str(line);
            out.push_str("\r\n");
        }
    }
    Ok(out)
}
#[derive(Default, serde::Serialize)]
#[repr(C)]
struct PacketStats {
    received: u32,
    missing: u32,
    requested: u32,
    recovered: u32,
    pli: u32,
}
impl PacketStats {
    fn loss_per_mille(&self) -> u32 {
        let total = u64::from(self.received) + u64::from(self.missing);
        // Late packets after a NACK are counted once, regardless of retries.
        let lost = u64::from(self.missing) + u64::from(self.recovered);
        ((lost * 1000 + total / 2) / total.max(1)).min(1000) as u32
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    pub adaptive: bool,
    pub loss_per_mille: u32,
}

pub struct Peer {
    tunnel: Option<Tunnel>,
    view_only: bool,
    host: bool,
    network_feedback: bool,
    adaptive: bool,
    pub text: bool,
    pub clipboard_keys: bool,
    pub file_reads: bool,
    pub file_policy: bool,
    #[cfg(any(windows, target_os = "linux"))]
    file_tcp: Option<crate::signaling::files::FileTcp>,
    #[cfg(any(windows, target_os = "linux"))]
    last_input: std::cell::Cell<Option<Instant>>,
    pub audio: bool,
    pub handoff: bool,
    pub input_control: bool,
    pub cursor_shape: bool,
    pub video_modes: bool,
    pub picture_controls: bool,
    pub virtual_display: bool,
    pub virtual_lifecycle: bool,
    #[cfg(unix)]
    relay: Option<relay::Channel>,
    // The native adapter keeps one peer on its owning thread.
    _private: std::marker::PhantomData<std::rc::Rc<()>>,
}
thread_local! { static USED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
impl Peer {
    pub fn view_only(&self) -> bool {
        self.view_only
    }
    pub fn connect(signal: Signal, host: bool, ip: Ipv4Addr, other: Ipv4Addr) -> Result<Self> {
        Self::connect_while(signal, host, ip, other, || true)
    }
    pub fn connect_while(
        signal: Signal,
        host: bool,
        ip: Ipv4Addr,
        other: Ipv4Addr,
        running: impl Fn() -> bool,
    ) -> Result<Self> {
        Self::connect_with_files(signal, host, ip, other, true, true, running)
    }
    pub fn connect_with_files(
        mut signal: Signal,
        host: bool,
        ip: Ipv4Addr,
        other: Ipv4Addr,
        tcp_files: bool,
        file_reads: bool,
        running: impl Fn() -> bool,
    ) -> Result<Self> {
        ensure!(running(), "connection cancelled");
        // Complete all fallible socket setup before acquiring the native
        // thread slot. Peer::drop calls mini_stop, which requires mini_init.
        let bridge = signal.relayed.then(Tunnel::bind).transpose()?;
        let bind_ip = if bridge.is_some() {
            Ipv4Addr::LOCALHOST
        } else {
            ip
        };
        let bind = CString::new(bind_ip.to_string())?;
        ensure!(!USED.replace(true), "one peer per thread");
        let mut p = Self {
            tunnel: None,
            host,
            network_feedback: false,
            adaptive: !host && crate::storage::value("adaptiveBitrate") != Some(json!("false")),
            view_only: signal.view_only,
            text: false,
            clipboard_keys: false,
            file_reads: false,
            file_policy: false,
            #[cfg(any(windows, target_os = "linux"))]
            file_tcp: None,
            #[cfg(any(windows, target_os = "linux"))]
            last_input: std::cell::Cell::new(None),
            audio: false,
            handoff: false,
            input_control: false,
            cursor_shape: false,
            video_modes: false,
            picture_controls: false,
            virtual_display: false,
            virtual_lifecycle: false,
            #[cfg(unix)]
            relay: None,
            _private: std::marker::PhantomData,
        };
        let begin = Instant::now();
        check(unsafe {
            mini_init(
                bind.as_ptr(),
                if host && signal.modern && cfg!(unix) {
                    2
                } else {
                    host as i32
                },
                rand::random::<u32>() | 1,
            )
        })?;
        #[cfg(any(windows, target_os = "linux"))]
        let available = tcp_files && signal.supports_file_tcp();
        #[cfg(not(any(windows, target_os = "linux")))]
        let available = tcp_files && DESKTOP_PLATFORM;
        let mut selected = false;
        let local = |s: &mut Signal| -> Result<()> {
            let mut b = vec![0; 65536];
            check(unsafe { mini_local(host as i32, b.as_mut_ptr(), b.len() as i32) })?;
            let text = CStr::from_bytes_until_nul(&b)?.to_str()?;
            let mut sdp = clean_sdp(text, bind_ip)?;
            if let Some(socket) = &bridge {
                socket.connect((Ipv4Addr::LOCALHOST, native_port(&sdp)?))?;
                sdp.insert_str(0, TUNNEL_SDP);
            }
            if let Some(at) = sdp.find("\r\nm=") {
                sdp.insert_str(at + 2, "a=x-mini-network:1\r\n");
                if s.modern {
                    sdp.insert_str(at + 2, "a=x-mini-video:1\r\na=x-mini-picture:1\r\n");
                }
            }
            // Older senders ignore this optional attribute. Never extend their strict JSON messages.
            if let Some(at) = sdp.find("\r\nm=").filter(|_| !s.view_only) {
                sdp.insert_str(at + 2, "a=x-mini-handoff:1\r\n");
                sdp.insert_str(at + 2, "a=x-mini-input-control:1\r\n");
                if s.modern && DESKTOP_PLATFORM {
                    sdp.insert_str(
                        at + 2,
                        &format!("{VIRTUAL_ATTRIBUTE}\r\n{VIRTUAL_LIFECYCLE}\r\n"),
                    );
                    if available {
                        sdp.insert_str(at + 2, &format!("{FILE_TCP}\r\n{FILE_POLICY}\r\n"));
                        if file_reads {
                            sdp.insert_str(at + 2, &format!("{FILE_READ}\r\n"));
                        }
                    }
                }
                sdp.insert_str(at + 2, "a=x-mini-text:1\r\n");
                sdp.insert_str(at + 2, &format!("{CLIPBOARD_KEYS}\r\n"));
                sdp.insert_str(at + 2, &format!("{CURSOR_ATTRIBUTE}\r\n"));
                if !host {
                    sdp.insert_str(at + 2, "a=x-mini-opus:1\r\n");
                }
            }
            s.send(&sdp)
        };
        let mut remote = |s: &mut Signal| -> Result<()> {
            let raw = s.recv()?;
            let sdp = match &bridge {
                Some(socket) => tunnel_sdp(&raw, socket.local_addr()?.port())?,
                None => {
                    ensure!(!raw.starts_with(TUNNEL_SDP), "unexpected relay offer");
                    clean_sdp(&raw, other)?
                }
            };
            p.video_modes = s.modern && sdp.lines().any(|line| line == "a=x-mini-video:1");
            p.picture_controls =
                p.video_modes && sdp.lines().any(|line| line == "a=x-mini-picture:1");
            p.network_feedback = sdp.lines().any(|line| line == "a=x-mini-network:1");
            p.text = !s.view_only && sdp.lines().any(|line| line == "a=x-mini-text:1");
            p.cursor_shape = supports_cursor(&sdp, s.view_only);
            p.handoff = !s.view_only && sdp.lines().any(|line| line == "a=x-mini-handoff:1");
            p.input_control =
                !s.view_only && sdp.lines().any(|line| line == "a=x-mini-input-control:1");
            p.clipboard_keys = supports_clipboard_keys(&sdp, p.text, p.input_control);
            selected = supports_files(&sdp, available, p.clipboard_keys);
            p.file_policy = selected && sdp.lines().any(|line| line == FILE_POLICY);
            p.file_reads = selected && file_reads && sdp.lines().any(|line| line == FILE_READ);
            p.virtual_display = supports_virtual(&sdp, s.modern, p.handoff, p.input_control);
            p.virtual_lifecycle = supports_lifecycle(&sdp, p.virtual_display);
            p.audio = !s.view_only && host && sdp.lines().any(|line| line == "a=x-mini-opus:1");
            let text = CString::new(sdp)?;
            check(unsafe { mini_remote(host as i32, text.as_ptr()) })?;
            Ok(())
        };
        if host {
            local(&mut signal)?;
            remote(&mut signal)?;
        } else {
            remote(&mut signal)?;
            local(&mut signal)?;
        }
        if let Some(socket) = bridge {
            p.tunnel = Some(Tunnel::start(signal, socket)?);
        } else if selected {
            #[cfg(any(windows, target_os = "linux"))]
            {
                match crate::signaling::files::FileTcp::start(signal) {
                    Ok(link) => p.file_tcp = Some(link),
                    Err(_) => {
                        selected = false;
                        log("file_tcp_unavailable", json!({}));
                    }
                }
            }
        } else {
            drop(signal);
        }
        log(
            "sdp_ok",
            json!({"elapsed_ms":begin.elapsed().as_millis(),"relay":p.tunnel.is_some(),"file_tcp":selected,"file_reads":selected && p.file_reads}),
        );
        // The viewer may wait up to 45 seconds for approval before receiving
        // the offer. Give ICE/DTLS its own budget after the SDP exchange.
        let transport_start = Instant::now();
        while check(unsafe { mini_ready() })? == 0 {
            ensure!(running(), "connection cancelled");
            if let Some(tunnel) = &p.tunnel {
                tunnel.check()?;
            }
            ensure!(
                transport_start.elapsed() < Duration::from_secs(15),
                "ICE/DTLS timeout"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        log(
            "rtc_connected",
            json!({"elapsed_ms":begin.elapsed().as_millis()}),
        );
        Ok(p)
    }
    /// Wake on control data, a complete picture or an optional local input
    /// event. Keep the same maximum wait for NACKs, audio and shutdown.
    #[cfg(windows)]
    pub fn wait(&self, ms: u32, input: Option<std::os::windows::io::BorrowedHandle<'_>>) {
        use std::os::windows::io::{AsRawHandle, RawHandle};
        extern "C" {
            fn mini_wait(ms: u32, input: RawHandle) -> bool;
        }
        let handle = input.map_or(std::ptr::null_mut(), |h| h.as_raw_handle());
        if !unsafe { mini_wait(ms, handle) } {
            std::thread::sleep(Duration::from_millis(ms.into()));
        }
    }
    #[cfg(target_os = "linux")]
    pub fn wait(&self, ms: u32, local: Option<&wake::FrameReady>) {
        use std::os::fd::AsRawFd;
        extern "C" {
            fn mini_wake_fd() -> i32;
        }
        let network = match &self.relay {
            Some(channel) => channel.ready.handle().map_or(-1, |fd| fd.as_raw_fd()),
            None => unsafe { mini_wake_fd() },
        };
        wake::wait(network, local.and_then(wake::FrameReady::handle), ms);
    }
    pub fn pump(&self) -> Result<()> {
        if let Some(tunnel) = &self.tunnel {
            tunnel.check()?;
        }
        #[cfg(unix)]
        if self.relay.is_some() {
            return Ok(());
        }
        match unsafe { mini_ready() } {
            1 => Ok(()),
            status @ (0 | -2 | -3) => Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                match status {
                    0 => "远端通道已关闭",
                    -2 => "WebRTC 传输失败",
                    _ => "WebRTC 连接已关闭",
                },
            )
            .into()),
            -4 => anyhow::bail!("接收消息长度无效"),
            -5 => anyhow::bail!("控制消息队列已满"),
            -6 => anyhow::bail!("视频轨初始化失败"),
            n => anyhow::bail!("RTC 状态异常 ({n})"),
        }
    }
    /// Total discarded pictures and the subset with incomplete RTP data.
    pub fn video_drops(&self) -> (u32, u32) {
        let mut incomplete = 0;
        let dropped = unsafe { mini_video_drops(&mut incomplete) };
        (dropped, incomplete)
    }
    pub fn network(&self, hevc: bool) -> Option<Network> {
        let mut stats = PacketStats::default();
        unsafe { mini_video_stats(hevc as i32, &mut stats) };
        let loss_per_mille = stats.loss_per_mille();
        log(
            "video_network",
            json!({"hevc":hevc,"packets":stats,"loss_per_mille":loss_per_mille,
            "adaptive":self.adaptive && self.network_feedback}),
        );
        self.network_feedback.then_some(Network {
            adaptive: self.adaptive,
            loss_per_mille,
        })
    }
    pub fn send_audio(&self, data: &[u8]) {
        // A late or congested packet is expendable.
        unsafe { mini_send(4, data.as_ptr(), data.len() as i32, 0) };
    }
    pub(crate) fn receive_audio(&self, data: &mut [u8; 1100]) -> usize {
        let mut ts = 0;
        unsafe { mini_next(4, data.as_mut_ptr(), 1100, &mut ts).max(0) as usize }
    }
    #[cfg(any(windows, target_os = "linux"))]
    pub fn files(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(channel) = &self.relay {
            return channel.files();
        }
        self.file_tcp.as_ref().is_some_and(|t| t.active())
    }
    /// The RTC loop only hands off bounded batches. TCP writes run elsewhere.
    #[cfg(any(windows, target_os = "linux"))]
    pub fn file_budget(&self) -> usize {
        if !self.files() {
            return 0;
        }
        // The login worker checks actual TCP room again when draining the
        // bounded desktop queue. Keep the input throttle on both paths.
        let slots = self
            .file_tcp
            .as_ref()
            .map_or(16, |link| link.room().min(16));
        if self
            .last_input
            .get()
            .is_some_and(|t| t.elapsed() < Duration::from_millis(120))
        {
            // Leave room in the physical uplink for input while the user
            // is active, even though the two transports have separate queues.
            slots.min(2)
        } else {
            slots
        }
    }
    #[cfg(any(windows, target_os = "linux"))]
    fn prioritize_input(&self, m: &Msg) {
        if matches!(m, Msg::Mouse { .. } | Msg::Key { .. } | Msg::Release) && self.files() {
            self.last_input.set(Some(Instant::now()));
        }
    }
    pub fn send(&self, m: &Msg) -> Result<()> {
        #[cfg(any(windows, target_os = "linux"))]
        self.prioritize_input(m);
        if !self.cursor_shape && matches!(m, Msg::CursorShape { .. } | Msg::CursorPixels { .. }) {
            return Ok(());
        }
        #[cfg(unix)]
        if let Some(link) = &self.relay {
            return link.control(m);
        }
        #[cfg(any(windows, target_os = "linux"))]
        if let Msg::Files { packet } = m {
            let link = self.file_tcp.as_ref().context("file TCP not negotiated")?;
            if matches!(packet.event, crate::files::Wire::Cancel { .. }) {
                link.cancel(packet.scope);
            } else if !link.active() {
                // The file controller observes the closed link on the next
                // tick. A failed file stream must not disconnect the viewer.
                return Ok(());
            }
            if let Some(bytes) = packet.binary()? {
                link.enqueue(packet.scope, bytes);
                return Ok(());
            }
        }
        if self.view_only && !self.host && !crate::watch::allowed(m) {
            return Ok(());
        }
        let b = serde_json::to_vec(m)?;
        ensure!(b.len() <= 8192, "oversized control message");
        let ch = matches!(m, Msg::Mouse { button: 0, .. } | Msg::Cursor { .. }) as i32;
        check(unsafe { mini_send(ch, b.as_ptr(), b.len() as i32, 0) })?;
        Ok(())
    }
    pub fn receive(&self) -> Result<Option<Msg>> {
        #[cfg(unix)]
        if let Some(link) = &self.relay {
            let message = link.receive()?;
            #[cfg(target_os = "linux")]
            if let Some(m) = &message {
                self.prioritize_input(m);
            }
            return Ok(message);
        }
        if self.host {
            let refresh = unsafe { mini_refresh() };
            if refresh != 0 {
                return Ok(Some(Msg::Refresh { hevc: refresh == 2 }));
            }
        }
        let mut b = [0; 8192];
        let mut ts = 0;
        for ch in [0, 1] {
            let n = check(unsafe { mini_next(ch, b.as_mut_ptr(), 8192, &mut ts) })? as usize;
            if n > 0 {
                let m: Msg = serde_json::from_slice(&b[..n])
                    .ok()
                    .context("invalid message")?;
                ensure!(ch == 0 || matches!(m, Msg::Mouse { button: 0, .. } | Msg::Cursor { .. }));
                if self.view_only && self.host {
                    ensure!(crate::watch::allowed(&m), "read-only session")
                }
                #[cfg(any(windows, target_os = "linux"))]
                {
                    self.prioritize_input(&m);
                    if let Msg::Files { packet } = &m {
                        let Some(link) = &self.file_tcp else {
                            continue;
                        };
                        if matches!(packet.event, crate::files::Wire::Cancel { .. }) {
                            link.cancel(packet.scope);
                        }
                    }
                }
                return Ok(Some(m));
            }
        }
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(link) = self.file_tcp.as_ref().filter(|c| c.active()) {
            return Ok(link
                .receive()
                .filter(|packet| {
                    !matches!(packet.event, crate::files::Wire::Read { .. })
                        || (self.host && self.file_reads)
                })
                .map(|packet| Msg::Files { packet }));
        }
        Ok(None)
    }
    pub fn video(&self, b: &[u8], ts: u32, hevc: bool) -> Result<()> {
        ensure!(b.len() <= crate::MAX_VIDEO);
        #[cfg(unix)]
        if let Some(link) = &self.relay {
            return link.write(2 + hevc as u8, ts, b);
        }
        check(unsafe { mini_send(2 + hevc as i32, b.as_ptr(), b.len() as i32, ts) })?;
        Ok(())
    }
    pub fn frame(&self, b: &mut [u8], hevc: bool) -> Result<Option<(usize, u32)>> {
        let mut ts = 0;
        let n = check(unsafe {
            mini_next(
                2 + hevc as i32,
                b.as_mut_ptr(),
                b.len().try_into()?,
                &mut ts,
            )
        })?;
        Ok((n > 0).then_some((n as usize, ts)))
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        #[cfg(unix)]
        if self.relay.is_some() {
            return;
        }
        #[cfg(any(windows, target_os = "linux"))]
        drop(self.file_tcp.take());
        drop(self.tunnel.take());
        unsafe { mini_stop() }
        USED.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tunnel_candidates_are_local_only_and_use_our_bridge_port() -> Result<()> {
        let local = "v=0\r\na=fingerprint:sha-256 AA\r\na=candidate:7 1 UDP 42 127.0.0.1 38888 typ host\r\n";
        let remote =
            format!("{TUNNEL_SDP}{local}a=candidate:8 1 UDP 43 192.0.2.1 9090 typ host\r\n");
        let rewritten = tunnel_sdp(&remote, 40404)?;
        assert_eq!(native_port(local)?, 38888);
        assert_eq!(native_port(&rewritten)?, 40404);
        assert!(!rewritten.contains("38888") && !rewritten.contains("192.0.2.1"));
        assert!(tunnel_sdp(local, 1).is_err());
        assert!(tunnel_sdp(&remote.replace("127.0.0.1", "10.0.0.2"), 1).is_err());
        assert!(native_port(&local.replace("38888", "0")).is_err());
        assert!(native_port(&format!("{local}{}", local.replace("38888", "513"))).is_err());
        Ok(())
    }

    #[test]
    fn clipboard_keys_require_both_permissions_and_matching_protocol() {
        assert!(supports_clipboard_keys(CLIPBOARD_KEYS, true, true));
        assert!(!supports_clipboard_keys(CLIPBOARD_KEYS, false, true));
        assert!(!supports_clipboard_keys(CLIPBOARD_KEYS, true, false));
        assert!(!supports_clipboard_keys("a=x-mini-text:1", true, true));
        assert!(!supports_clipboard_keys(
            "a=x-mini-clipboard-keys:11",
            true,
            true
        ));
    }

    #[test]
    fn files_require_desktop_clipboard_and_matching_version() {
        assert_eq!(supports_files(FILE_TCP, true, true), DESKTOP_PLATFORM);
        assert!(!supports_files(FILE_TCP, false, true));
        assert!(!supports_files(FILE_TCP, true, false));
        assert!(!supports_files("a=x-mini-file-tcp:11", true, true));
        assert!(!supports_files(
            "a=x-mini-desktop-files:1\r\na=x-mini-file-channel:1",
            true,
            true
        ));
    }

    #[test]
    fn virtual_display_requires_exact_version_handoff_and_input_control() {
        let offer = "v=0\r\na=x-mini-virtual:1\r\nm=application\r\n";
        assert_eq!(supports_virtual(offer, true, true, true), DESKTOP_PLATFORM);
        assert!(!supports_virtual(offer, false, true, true));
        assert!(!supports_virtual(offer, true, false, true));
        assert!(!supports_virtual(offer, true, true, false));
        assert!(!supports_virtual("a=x-mini-virtual:11", true, true, true));
        assert!(!supports_virtual("a=x-mini-picture:1", true, true, true));
        assert!(!supports_lifecycle(offer, true));
        assert!(!supports_lifecycle(VIRTUAL_LIFECYCLE, false));
        assert!(!supports_lifecycle("a=x-mini-virtual-lifecycle:11", true));
        assert!(supports_lifecycle(VIRTUAL_LIFECYCLE, true));
    }

    #[test]
    fn cursor_extension_requires_matching_version_and_control_access() {
        let sdp = "v=0\r\na=x-mini-cursor-shape:1\r\nm=application\r\n";
        assert!(supports_cursor(sdp, false));
        assert!(!supports_cursor(sdp, true));
        assert!(!supports_cursor("v=0\r\na=x-mini-text:1\r\n", false));
        assert!(!supports_cursor("a=x-mini-cursor-shape:11\r\n", false));
    }

    #[test]
    fn feedback_counts_repaired_packets_once_and_omits_extensions_for_legacy_peers() {
        let mut stats = PacketStats::default();
        assert_eq!(stats.loss_per_mille(), 0);
        stats.received = 998;
        stats.missing = 2;
        stats.requested = 20;
        stats.recovered = 8;
        assert_eq!(stats.loss_per_mille(), 10);
        let msg = Msg::Feedback {
            rtt_ms: 9,
            drops: 0,
            network: None,
        };
        assert_eq!(
            serde_json::to_value(msg).unwrap(),
            json!({"t":"feedback","rtt_ms":9,"drops":0})
        );
    }

    #[test]
    fn only_accept_peer_host_udp_candidates() {
        let sdp = "v=0\na=fingerprint:sha-256 AA\na=candidate:1 1 UDP 1 192.168.1.3 1234 typ host\na=candidate:2 1 UDP 1 192.168.1.4 1234 typ host\na=candidate:3 1 TCP 1 192.168.1.3 1234 typ host\na=candidate:4 1 UDP 1 192.168.1.3 1234 typ relay\n";
        let clean = clean_sdp(sdp, Ipv4Addr::new(192, 168, 1, 3)).unwrap();
        assert_eq!(clean.matches("a=candidate:").count(), 1);
        assert!(clean.contains("candidate:1 "));
        assert!(clean_sdp(sdp, Ipv4Addr::new(192, 168, 1, 90)).is_err());
        assert!(clean_sdp(
            &sdp.replace("a=fingerprint:", "a=unknown:"),
            Ipv4Addr::new(192, 168, 1, 3)
        )
        .is_err());
    }
}
