//! Private full-duplex pipe from the login worker to the authorized desktop.
//! RTC and authenticated file TCP stay on the original network peer.
use super::*;
use std::{
    cell::Cell,
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::mpsc::{sync_channel, Receiver, TryRecvError},
};

/// Negotiated upper bound, not permission to use the user's clipboard.
#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Clipboard {
    #[default]
    Disabled,
    Text,
    #[cfg(target_os = "linux")]
    Files,
}

struct Packet {
    kind: u8,
    timestamp: u32,
    bytes: Vec<u8>,
}
impl Packet {
    fn read(socket: &mut UnixStream, desktop: bool) -> Result<Self> {
        let mut header = [0; 9];
        socket.read_exact(&mut header)?;
        let kind = header[0];
        let timestamp = u32::from_le_bytes(header[1..5].try_into()?);
        let len = u32::from_le_bytes(header[5..].try_into()?) as usize;
        ensure!(match kind {
            0 => (1..=8192).contains(&len),
            // Only the network worker can signal permanent file TCP loss.
            #[cfg(target_os = "linux")]
            1 => timestamp == 0 && len <= crate::files::MAX_FRAME && (len > 0 || desktop),
            2 | 3 => !desktop && (1..=crate::MAX_VIDEO).contains(&len),
            _ => false,
        });
        let mut bytes = vec![0; len];
        socket.read_exact(&mut bytes)?;
        Ok(Self {
            kind,
            timestamp,
            bytes,
        })
    }

    fn message(self) -> Result<Msg> {
        #[cfg(target_os = "linux")]
        if self.kind == 1 {
            return Ok(Msg::Files {
                packet: crate::files::Packet::from_binary(&self.bytes)?,
            });
        }
        ensure!(self.kind == 0);
        Ok(serde_json::from_slice(&self.bytes)?)
    }
}

pub struct Channel {
    socket: UnixStream,
    queue: Receiver<Packet>,
    clipboard: Cell<Clipboard>,
    sharing: Cell<bool>,
    #[cfg(target_os = "linux")]
    blocks: Receiver<Packet>,
    #[cfg(target_os = "linux")]
    pub ready: super::wake::FrameReady,
}
impl Drop for Channel {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}
impl Channel {
    fn new(socket: UnixStream, desktop: bool, clipboard: Clipboard) -> Result<Self> {
        socket.set_read_timeout(None)?;
        socket.set_write_timeout(Some(Duration::from_millis(500)))?;
        let mut input = socket.try_clone()?;
        let (tx, queue) = sync_channel(if desktop { 64 } else { 3 });
        // Do not put a full file window ahead of control, lock or cancel.
        #[cfg(target_os = "linux")]
        let (data, blocks) = sync_channel(crate::files::MAX_IN_FLIGHT + 16);
        #[cfg(target_os = "linux")]
        let ready = super::wake::FrameReady::create();
        #[cfg(target_os = "linux")]
        let notify = ready.clone();
        std::thread::spawn(move || {
            while let Ok(packet) = Packet::read(&mut input, desktop) {
                let output = &tx;
                #[cfg(target_os = "linux")]
                let output = if packet.kind == 1 && !packet.bytes.is_empty() {
                    if clipboard != Clipboard::Files {
                        break;
                    }
                    &data
                } else {
                    output
                };
                if output.send(packet).is_err() {
                    break;
                }
                #[cfg(target_os = "linux")]
                notify.signal();
            }
        });
        Ok(Self {
            socket,
            queue,
            clipboard: Cell::new(clipboard),
            sharing: Cell::new(false),
            #[cfg(target_os = "linux")]
            blocks,
            #[cfg(target_os = "linux")]
            ready,
        })
    }
    pub fn service(socket: UnixStream, clipboard: Clipboard) -> Result<Self> {
        Self::new(socket, false, clipboard)
    }
    pub fn sharing(&self) -> bool {
        self.sharing.get()
    }
    #[cfg(target_os = "linux")]
    pub(super) fn files(&self) -> bool {
        self.clipboard.get() == Clipboard::Files
    }
    pub(super) fn write(&self, kind: u8, timestamp: u32, data: &[u8]) -> Result<()> {
        let mut header = [kind; 9];
        header[1..5].copy_from_slice(&timestamp.to_le_bytes());
        header[5..].copy_from_slice(&u32::try_from(data.len())?.to_le_bytes());
        let mut socket = &self.socket;
        socket.write_all(&header)?;
        socket.write_all(data)?;
        Ok(())
    }
    pub fn control(&self, msg: &Msg) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Msg::Files { packet } = msg {
            if !self.files() {
                return Ok(());
            }
            if let Some(bytes) = packet.binary()? {
                return self.write(1, 0, &bytes);
            }
        }
        let bytes = serde_json::to_vec(msg)?;
        ensure!(bytes.len() <= 8192);
        self.write(0, 0, &bytes)
    }
    fn next(&self, _allow_data: bool) -> Result<Option<Packet>> {
        match self.queue.try_recv() {
            Ok(packet) => Ok(Some(packet)),
            #[cfg(target_os = "linux")]
            Err(TryRecvError::Empty) if _allow_data && self.files() => {
                Ok(self.blocks.try_recv().ok())
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => anyhow::bail!("desktop channel closed"),
        }
    }
    pub(super) fn receive(&self) -> Result<Option<Msg>> {
        let Some(packet) = self.next(true)? else {
            return Ok(None);
        };
        #[cfg(target_os = "linux")]
        if packet.kind == 1 && packet.bytes.is_empty() {
            ensure!(self.files());
            self.clipboard.set(Clipboard::Text);
            return Ok(None);
        }
        Ok(Some(packet.message()?))
    }
    /// Forward one desktop packet, keeping all native calls on the peer's thread.
    pub fn forward(&self, peer: &Peer, attached: &mut bool) -> Result<bool> {
        #[cfg(target_os = "linux")]
        if self.files() && !peer.files() {
            self.clipboard.set(Clipboard::Text);
            self.write(1, 0, &[])?;
        }
        #[cfg(target_os = "linux")]
        let room = peer.file_budget() > 0;
        #[cfg(not(target_os = "linux"))]
        let room = false;
        let Some(packet) = self.next(room)? else {
            return Ok(false);
        };
        if packet.kind <= 1 {
            let mut msg = packet.message()?;
            if !*attached {
                ensure!(matches!(msg, Msg::Displays { .. }));
                *attached = true;
            }
            match msg {
                Msg::Displays { .. }
                | Msg::Ready { .. }
                | Msg::Selected { .. }
                | Msg::Cursor { .. }
                | Msg::CursorShape { .. }
                | Msg::CursorPixels { .. }
                | Msg::Pong { .. }
                | Msg::Stop
                | Msg::Restarting => (),
                Msg::DesktopPending { .. } => self.sharing.set(false),
                Msg::InputState { .. } if peer.input_control => (),
                Msg::VirtualFocus { .. } | Msg::VirtualDriverResult { .. }
                    if peer.virtual_lifecycle => {}
                Msg::VirtualState { lifecycle, .. }
                    if peer.virtual_display
                        && lifecycle.is_none_or(|s| peer.virtual_lifecycle && s.valid()) => {}
                Msg::ClipboardState {
                    enabled,
                    ref mut files,
                } if peer.clipboard_keys && self.clipboard.get() != Clipboard::Disabled => {
                    if !peer.file_policy {
                        *files = None;
                    }
                    self.sharing.set(enabled);
                }
                Msg::TextResult { .. } if peer.text => (),
                #[cfg(target_os = "linux")]
                Msg::Files { ref packet } => {
                    if !self.files()
                        || (!self.sharing()
                            && !matches!(packet.event, crate::files::Wire::Cancel { .. }))
                    {
                        return Ok(true);
                    }
                }
                _ => anyhow::bail!("unexpected desktop message"),
            }
            peer.send(&msg)?;
        } else {
            ensure!(*attached);
            peer.video(&packet.bytes, packet.timestamp, packet.kind == 3)?;
        }
        Ok(true)
    }
}

impl Peer {
    pub fn handoff_clipboard(&self) -> Clipboard {
        if self.view_only || !self.input_control || !self.text || !self.clipboard_keys {
            return Clipboard::Disabled;
        }
        #[cfg(target_os = "linux")]
        if self.files() {
            return Clipboard::Files;
        }
        Clipboard::Text
    }

    /// The service already authenticated this connection. Desktop authorization
    /// is checked by the host before consuming the broker-provided descriptor.
    pub fn desktop(socket: UnixStream, clipboard: Clipboard) -> Result<Self> {
        #[cfg(target_os = "linux")]
        let files = clipboard == Clipboard::Files;
        #[cfg(not(target_os = "linux"))]
        let files = false;
        Ok(Self {
            tunnel: None,
            view_only: false,
            host: true,
            network_feedback: false,
            adaptive: false,
            text: clipboard != Clipboard::Disabled,
            clipboard_keys: clipboard != Clipboard::Disabled,
            // The authenticated network worker filters unnegotiated reads.
            file_reads: files,
            file_policy: files,
            #[cfg(target_os = "linux")]
            file_tcp: None,
            #[cfg(target_os = "linux")]
            last_input: std::cell::Cell::new(None),
            audio: false,
            // An attached desktop is only created after negotiated handoff.
            // It may repeat the barrier for a layout change on this desktop.
            handoff: true,
            input_control: false,
            cursor_shape: false,
            video_modes: false,
            picture_controls: false,
            virtual_display: false,
            virtual_lifecycle: false,
            relay: Some(Channel::new(socket, true, clipboard)?),
            _private: std::marker::PhantomData,
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::files::{Scope, Wire, MAX_FRAME};

    const SCOPE: Scope = Scope {
        epoch: 7,
        id: 2,
        lease: 3,
        token: 51,
    };

    fn receive(channel: &Channel) -> Result<Msg> {
        let end = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(msg) = channel.receive()? {
                return Ok(msg);
            }
            ensure!(Instant::now() < end, "desktop reply timeout");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn file_records_preserve_scope_and_loss_only_disables_files() -> Result<()> {
        let (a, b) = UnixStream::pair()?;
        let service = Channel::service(a, Clipboard::Files)?;
        let desktop = Channel::new(b, true, Clipboard::Files)?;
        assert!(!service.sharing());
        for (from, to) in [(&service, &desktop), (&desktop, &service)] {
            for event in [
                Wire::Binary {
                    frame: vec![0; MAX_FRAME - 20],
                },
                Wire::Grant {
                    index: 3,
                    offset: 32768,
                },
            ] {
                let packet = SCOPE.packet(event);
                let bytes = packet.binary()?;
                from.control(&Msg::Files { packet })?;
                let Msg::Files { packet } = receive(to)? else {
                    panic!()
                };
                assert_eq!(packet.binary()?, bytes);
            }
        }
        service.write(1, 0, &[])?;
        service.control(&Msg::Ping { ms: 9 })?;
        assert!(matches!(receive(&desktop)?, Msg::Ping { ms: 9 }));
        assert!(!desktop.files() && desktop.clipboard.get() == Clipboard::Text);
        Ok(())
    }

    #[test]
    fn unnegotiated_files_and_invalid_pipe_headers_are_rejected() -> Result<()> {
        for mode in [Clipboard::default(), Clipboard::Text] {
            let (a, b) = UnixStream::pair()?;
            let service = Channel::service(a, mode)?;
            let desktop = Channel::new(b, true, mode)?;
            service.control(&Msg::Files {
                packet: SCOPE.packet(Wire::RequestDrag {}),
            })?;
            service.control(&Msg::Ping { ms: 10 })?;
            assert!(matches!(receive(&desktop)?, Msg::Ping { ms: 10 }));
            assert!(!desktop.files());
        }
        for (kind, size, desktop) in [
            (1, MAX_FRAME + 1, true),
            (1, 0, false),
            (0, 8193, false),
            (2, 1, true),
        ] {
            let (mut a, mut b) = UnixStream::pair()?;
            let mut header = [0; 9];
            header[0] = kind;
            header[5..].copy_from_slice(&(size as u32).to_le_bytes());
            a.write_all(&header)?;
            drop(a);
            assert!(Packet::read(&mut b, desktop).is_err());
        }
        Ok(())
    }
}
