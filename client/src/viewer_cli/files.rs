use super::{notice, viewer_foreground, viewer_owns_files, TextTarget, ViewerState};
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
        let (screen, x) = if view == 0 {
            (
                1 + u32::from(x >= 32768),
                (u32::from(x % 32768) * 65535 / 32767) as u16,
            )
        } else {
            (view, x)
        };
        self.upload(
            peer,
            target,
            Mode::DropAt { screen, x, y },
            paths.unwrap_or_default(),
        );
    }
    pub fn drag_out(&mut self, peer: &Peer, target: TextTarget, point: (i32, i32)) -> Result<()> {
        self.files.discard_offer(peer)?;
        if !peer.files()
            || !self.files_enabled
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
        if !peer.files() {
            return notice("远控文件通道不可用，请更新两端后重新直连");
        }
        if !self.files_enabled {
            return notice("请在两端允许远控文件传输");
        }
        if self.files.discard_offer(peer).is_err()
            || self.files.scope().is_some()
            || self.pending.is_some()
        {
            return notice("请等待当前传输完成或取消");
        }
        self.next_text += 1;
        let scope = Scope {
            epoch: target.epoch,
            id: target.id,
            lease: target.lease.unwrap_or_default(),
            token: self.next_text,
        };
        show(self.files.upload(peer, scope, mode, paths));
    }
    pub(super) fn save_files(&mut self, target: TextTarget) {
        if let Some(scope) = self.files.scope().filter(|scope| {
            self.files_enabled
                && scope.matches(target.epoch, target.id, target.lease)
                && self.file_sequence == Some(mini_host::clipboard_sequence())
        }) {
            if let Some(panel) = self.files.save_offer(scope) {
                return show(panel);
            }
        }
        notice("文件选择已变化，请在远端重新复制");
    }
    pub fn file_message(&mut self, peer: &Peer, packet: Packet, ready: bool) -> Result<()> {
        let scope = packet.scope;
        let copy = self.pending.filter(|p| {
            ready
                && self.files_enabled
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
        let panel = self
            .files
            .receive(peer, packet, copy.and_then(|p| p.local_sequence))?;
        if let Some(p) = copy {
            if self.files.scope() == Some(scope) && self.files.offered() {
                self.pending = None;
                self.file_sequence = p.local_sequence;
                self.remember(p.target, p.local_sequence.unwrap(), false);
                if p.paste_after_copy && unsafe { viewer_foreground() } {
                    p.target.send_chord(peer, 29, 47)?;
                }
            } else {
                self.complete(p.request, "failed", "", Some((peer, p.target)));
            }
        }
        if let Some(panel) = panel {
            show(panel);
        }
        Ok(())
    }
    pub fn poll_files(&mut self, peer: &Peer, target: Option<TextTarget>) -> Result<()> {
        let Some(scope) = self.files.scope() else {
            return Ok(());
        };
        let target = target.filter(|t| self.files_enabled && scope.matches(t.epoch, t.id, t.lease));
        // While publishing through OLE, the OS can advance the sequence
        // before the provider reports its new owner. Check after Ready.
        if self.files.offer_ready()
            && self.file_sequence != Some(mini_host::clipboard_sequence())
            && !unsafe { viewer_owns_files() }
        {
            self.files.discard_offer(peer)?;
            self.file_sequence = None;
            return Ok(());
        }
        let panel = if target.is_some() {
            self.files.poll(peer)?
        } else {
            self.files.stop(peer, false)?
        };
        if let Some(mut panel) = panel {
            if panel.offered {
                let seq = mini_host::clipboard_sequence();
                if let Some(t) = target
                    .filter(|_| self.file_sequence == Some(seq) || unsafe { viewer_owns_files() })
                {
                    self.file_sequence = Some(seq);
                    self.remember(t, seq, false);
                    if self.auto_download {
                        self.save_files(t);
                        return Ok(());
                    }
                } else {
                    self.files.discard_offer(peer)?;
                    return Ok(());
                }
            } else if panel.mode == Mode::Copy && !panel.paths.is_empty() {
                match target.zip(self.file_sequence.take()) {
                    Some((t, seq)) if mini_host::write_files(&panel.paths, seq, 0) => {
                        self.remember(t, mini_host::clipboard_sequence(), false);
                    }
                    _ => panel.detail = "文件已保存到本机接收目录，剪贴板未更改".into(),
                }
            }
            show(panel);
        }
        Ok(())
    }
}
