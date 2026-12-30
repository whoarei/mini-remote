use super::{notice, viewer_foreground, TextTarget, ViewerState};
use anyhow::Result;
use mini_core::{
    files::{Mode, Packet, Scope, Wire},
    rtc::Peer,
    Msg, TextOp,
};
use mini_host::file_viewer::Panel;
use std::{path::PathBuf, time::Duration};

extern "C" {
    fn viewer_drop(ticket: i32, names: *mut u16, cap: usize) -> usize;
    fn viewer_files(
        title: *const u16,
        detail: *const u16,
        percent: i32,
        active: bool,
        failed: bool,
    );
}

fn show(panel: Panel) {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    unsafe {
        viewer_files(
            wide(&panel.title).as_ptr(),
            wide(&panel.detail).as_ptr(),
            panel.percent as i32,
            panel.running,
            panel.failed,
        );
    }
}
impl ViewerState {
    pub fn file_drop(
        &mut self,
        peer: &Peer,
        target: TextTarget,
        ticket: i32,
        view: u32,
        x: u16,
        y: u16,
    ) {
        let mut buf = vec![0u16; 65536];
        let n = unsafe { viewer_drop(ticket, buf.as_mut_ptr(), buf.len()) };
        let paths = buf[..n]
            .split(|&c| c == 0)
            .take_while(|p| !p.is_empty())
            .map(|p| String::from_utf16(p).map(PathBuf::from))
            .collect::<Result<Vec<_>, _>>();
        let mode = if peer.file_drops {
            let (screen, x) = if view == 0 {
                (
                    1 + u32::from(x >= 32768),
                    (u32::from(x % 32768) * 65535 / 32767) as u16,
                )
            } else {
                (view, x)
            };
            Mode::DropAt { screen, x, y }
        } else {
            Mode::Drop
        };
        self.upload(peer, target, mode, paths.unwrap_or_default());
    }
    pub fn drag_out(&mut self, peer: &Peer, target: TextTarget, point: (i32, i32)) -> Result<()> {
        if !peer.file_drops
            || self.clipboard_mode != 2
            || self.pending.is_some()
            || self.files.scope().is_some()
        {
            peer.send(&Msg::Release)?;
            notice("无法拖出文件，请确认共享已开启且没有其他传输");
            return Ok(());
        }
        self.next_text += 1;
        let scope = Scope {
            epoch: target.epoch,
            id: target.id,
            lease: target.lease.unwrap_or_default(),
            token: self.next_text,
        };
        show(self.files.drag_out(peer, scope, point)?);
        Ok(())
    }
    pub(super) fn upload(
        &mut self,
        peer: &Peer,
        target: TextTarget,
        mode: Mode,
        paths: Vec<PathBuf>,
    ) {
        if !peer.files || self.clipboard_mode != 2 {
            return notice("文件传输需要双方升级并开启剪贴板共享");
        }
        if self.files.scope().is_some() || self.pending.is_some() {
            return notice("请等待当前传输完成或取消");
        }
        self.next_text += 1;
        let scope = Scope {
            epoch: target.epoch,
            id: target.id,
            lease: target.lease.unwrap_or_default(),
            token: self.next_text,
        };
        show(self.files.upload(scope, mode, paths));
    }
    pub fn file_message(&mut self, peer: &Peer, packet: Packet, ready: bool) -> Result<()> {
        let scope = packet.scope;
        let copy = self.pending.filter(|p| {
            ready
                && self.clipboard_mode == 2
                && p.op == TextOp::Copy
                && p.cli.is_none()
                && p.request == scope.token
                && scope.matches(p.target.epoch, p.target.id, p.target.lease)
                && p.started.elapsed() < Duration::from_secs(4)
                && p.local_sequence == Some(mini_host::clipboard_sequence())
                && matches!(
                    packet.event,
                    Wire::Offer {
                        mode: Mode::Copy,
                        ..
                    } | Wire::Cancel { .. }
                )
        });
        if let Some(p) = copy {
            self.pending = None;
            self.file_sequence = p.local_sequence;
            // A quick pair inside the viewer uses the fresh remote selection.
            if p.paste_after_copy
                && unsafe { viewer_foreground() }
                && matches!(packet.event, Wire::Offer { .. })
            {
                for (scan, down) in [(29, true), (47, true), (47, false), (29, false)] {
                    peer.send(&Msg::Key {
                        lease: Some(scope.lease),
                        epoch: scope.epoch,
                        id: scope.id,
                        scan,
                        down,
                    })?;
                }
            }
        }
        if let Some(panel) = self.files.receive(peer, packet, copy.is_some())? {
            show(panel);
        }
        Ok(())
    }
    pub fn poll_files(&mut self, peer: &Peer, target: Option<TextTarget>) -> Result<()> {
        let Some(scope) = self.files.scope() else {
            return Ok(());
        };
        let valid = self.clipboard_mode == 2
            && target.is_some_and(|t| scope.matches(t.epoch, t.id, t.lease));
        let panel = if valid {
            self.files.poll(peer)?
        } else {
            self.files.stop(peer, false)?
        };
        if let Some(mut panel) = panel {
            if panel.mode == Mode::Copy
                && !panel.paths.is_empty()
                && !self
                    .file_sequence
                    .take()
                    .is_some_and(|seq| mini_host::write_files(&panel.paths, seq, 0))
            {
                panel.detail = "文件已保存到本机接收目录，剪贴板未更改".into();
            }
            show(panel);
        }
        Ok(())
    }
}
