//! Private full-duplex pipe between the service's existing WebRTC thread
//! and the new desktop. Only the desktop may send encoded video.
use super::*;
use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::mpsc::{sync_channel, Receiver, TryRecvError},
};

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
        ensure!(
            len > 0
                && match kind {
                    0 => len <= 8192,
                    2 | 3 => !desktop && len <= crate::MAX_VIDEO,
                    _ => false,
                }
        );
        let mut bytes = vec![0; len];
        socket.read_exact(&mut bytes)?;
        Ok(Self {
            kind,
            timestamp,
            bytes,
        })
    }
}

pub struct Channel {
    socket: UnixStream,
    queue: Receiver<Packet>,
    #[cfg(target_os = "linux")]
    pub ready: super::wake::FrameReady,
}
impl Drop for Channel {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}
impl Channel {
    fn new(socket: UnixStream, desktop: bool) -> Result<Self> {
        socket.set_read_timeout(None)?;
        socket.set_write_timeout(Some(Duration::from_millis(500)))?;
        let mut input = socket.try_clone()?;
        let (tx, queue) = sync_channel(if desktop { 64 } else { 3 });
        #[cfg(target_os = "linux")]
        let ready = super::wake::FrameReady::create();
        #[cfg(target_os = "linux")]
        let notify = ready.clone();
        std::thread::spawn(move || {
            while let Ok(packet) = Packet::read(&mut input, desktop) {
                if tx.send(packet).is_err() {
                    break;
                }
                #[cfg(target_os = "linux")]
                notify.signal();
            }
        });
        Ok(Self {
            socket,
            queue,
            #[cfg(target_os = "linux")]
            ready,
        })
    }
    pub fn service(socket: UnixStream) -> Result<Self> {
        Self::new(socket, false)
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
        let bytes = serde_json::to_vec(msg)?;
        ensure!(bytes.len() <= 8192);
        self.write(0, 0, &bytes)
    }
    fn next(&self) -> Result<Option<Packet>> {
        match self.queue.try_recv() {
            Ok(packet) => Ok(Some(packet)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => anyhow::bail!("desktop channel closed"),
        }
    }
    pub(super) fn receive(&self) -> Result<Option<Msg>> {
        Ok(self
            .next()?
            .map(|p| serde_json::from_slice(&p.bytes))
            .transpose()?)
    }
    /// Forward one desktop packet, keeping all native calls on the peer's thread.
    pub fn forward(&self, peer: &Peer, attached: &mut bool) -> Result<bool> {
        let Some(packet) = self.next()? else {
            return Ok(false);
        };
        if packet.kind == 0 {
            let msg = serde_json::from_slice(&packet.bytes)?;
            if !*attached {
                ensure!(matches!(msg, Msg::Displays { .. }));
                *attached = true;
            }
            ensure!(
                matches!(
                    msg,
                    Msg::Displays { .. }
                        | Msg::DesktopPending { .. }
                        | Msg::Ready { .. }
                        | Msg::Selected { .. }
                        | Msg::Cursor { .. }
                        | Msg::CursorShape { .. }
                        | Msg::CursorPixels { .. }
                        | Msg::Pong { .. }
                        | Msg::Stop
                        | Msg::Restarting
                        | Msg::TextResult { .. }
                ) || (peer.input_control && matches!(msg, Msg::InputState { .. }))
                    || (peer.virtual_display && matches!(msg, Msg::VirtualState { .. }))
            );
            peer.send(&msg)?;
        } else {
            ensure!(*attached);
            peer.video(&packet.bytes, packet.timestamp, packet.kind == 3)?;
        }
        Ok(true)
    }
}

impl Peer {
    /// The service already authenticated this connection. Desktop authorization
    /// is checked by the host before consuming the broker-provided descriptor.
    pub fn desktop(socket: UnixStream) -> Result<Self> {
        Ok(Self {
            tunnel: None,
            view_only: false,
            host: true,
            network_feedback: false,
            adaptive: false,
            text: false,
            clipboard_keys: false,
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
            relay: Some(Channel::new(socket, true)?),
            _private: std::marker::PhantomData,
        })
    }
}
