//! Shared desktop viewer. Only an outstanding interactive copy can authorize
//! a download. Local paths are sent to our own UI, never to the peer.
use anyhow::Result;
use mini_core::{
    files::{Mode, Packet, Scope, Transfer, Update, Wire},
    rtc::Peer,
    Msg,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};
mod clipboard;

#[derive(serde::Serialize)]
pub struct Panel {
    pub title: String,
    pub detail: String,
    pub percent: u64,
    pub running: bool,
    pub failed: bool,
    pub scope: Scope,
    pub mode: Mode,
    pub paths: Vec<PathBuf>,
    // A virtual selection has no saved files. Never feed its virtual paths
    // to the normal "download completed" handler.
    pub offered: bool,
    pub virtual_paths: Vec<PathBuf>,
}
impl Panel {
    fn new(scope: Scope, mode: Mode, title: &str) -> Self {
        Self {
            title: title.into(),
            detail: String::new(),
            percent: 0,
            running: true,
            failed: false,
            scope,
            mode,
            paths: vec![],
            offered: false,
            virtual_paths: vec![],
        }
    }
    fn stopped(scope: Scope, mode: Mode, failed: bool) -> Self {
        let mut panel = Self::new(
            scope,
            mode,
            if failed {
                "文件传输失败"
            } else {
                "文件传输已取消"
            },
        );
        panel.running = false;
        panel.failed = failed;
        panel.detail = if failed {
            if matches!(mode, Mode::DragOut | Mode::DropAt { .. }) {
                "请检查源文件，或拖到桌面、文件夹空白处"
            } else {
                "请检查文件、目录权限和可用空间"
            }
        } else {
            "未完成的文件不会保留"
        }
        .into();
        panel
    }
}

#[derive(Default)]
pub struct Viewer {
    job: Option<Transfer>,
    drag: Option<Drag>,
    offer: Option<clipboard::Offer>,
}

struct Drag {
    scope: Scope,
    started: Instant,
    #[cfg(windows)]
    folder: std::sync::mpsc::Receiver<Result<PathBuf>>,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.shutdown();
        }
    }
}

impl Viewer {
    pub fn offered(&self) -> bool {
        self.offer.as_ref().is_some_and(|offer| offer.pending())
    }

    pub fn offer_ready(&self) -> bool {
        self.offer.as_ref().is_some_and(|offer| offer.ready())
    }

    pub fn revoke_offer(&self) {
        if let Some(offer) = &self.offer {
            if offer.pending() {
                offer.revoke();
            }
        }
    }

    // Superseding an idle selection is quiet. A real upload or explicit
    // download keeps its own task and cannot be displaced by an old reply.
    pub fn discard_offer(&mut self, peer: &Peer) -> Result<()> {
        if self.offer.as_ref().is_some_and(|offer| offer.discardable()) {
            self.stop(peer, false)?;
        }
        Ok(())
    }

    pub fn save_offer(&mut self, scope: Scope) -> Option<Panel> {
        let offer = self.offer.as_ref()?;
        if self.scope() != Some(scope) || !offer.save() {
            return None;
        }
        Some(Panel::new(scope, Mode::Copy, "正在取回远端文件"))
    }

    pub fn scope(&self) -> Option<Scope> {
        self.job
            .as_ref()
            .map(|j| j.scope)
            .or_else(|| self.drag.as_ref().map(|d| d.scope))
    }

    pub fn drag_out(&mut self, peer: &Peer, scope: Scope, _point: (i32, i32)) -> Result<Panel> {
        anyhow::ensure!(peer.files() && self.scope().is_none());
        #[cfg(windows)]
        let folder = {
            // Resolve now, not after the transfer or a tab switch. This
            // directory is local only and never supplied by the remote host.
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            std::thread::spawn(move || {
                let _ = tx.send(crate::files::drop_folder(_point));
            });
            rx
        };
        self.drag = Some(Drag {
            scope,
            started: Instant::now(),
            #[cfg(windows)]
            folder,
        });
        peer.send(&Msg::Files {
            packet: scope.packet(Wire::RequestDrag {}),
        })?;
        Ok(Panel::new(scope, Mode::DragOut, "正在识别拖出的文件"))
    }

    pub fn upload(&mut self, peer: &Peer, scope: Scope, mode: Mode, paths: Vec<PathBuf>) -> Panel {
        let mut panel = Panel::new(scope, mode, "正在准备发送");
        if !peer.files() {
            return Panel::stopped(scope, mode, true);
        }
        match Transfer::send(scope, mode, paths) {
            Ok(job) => self.job = Some(job),
            Err(_) => {
                panel = Panel::stopped(scope, mode, true);
                panel.detail = "一次可传 1 至 16 个普通文件".into();
            }
        }
        panel
    }

    pub fn stop(&mut self, peer: &Peer, failed: bool) -> Result<Option<Panel>> {
        if let Some(d) = self.drag.take() {
            peer.send(&Msg::Files {
                packet: d.scope.cancel(failed),
            })?;
            return Ok(Some(Panel::stopped(d.scope, Mode::DragOut, failed)));
        }
        let Some(job) = self.job.take() else {
            return Ok(None);
        };
        let panel = Panel::stopped(job.scope, job.mode, failed);
        let packet = job.scope.cancel(failed);
        drop(job);
        self.offer = None;
        peer.send(&Msg::Files { packet })?;
        Ok(Some(panel))
    }

    pub fn receive(
        &mut self,
        peer: &Peer,
        packet: Packet,
        copy_sequence: Option<u32>,
    ) -> Result<Option<Panel>> {
        let scope = packet.scope;
        if self.drag.as_ref().is_some_and(|d| d.scope == scope) {
            if let Wire::Cancel { failed } = packet.event {
                self.drag = None;
                return Ok(Some(Panel::stopped(scope, Mode::DragOut, failed)));
            }
            if !matches!(
                packet.event,
                Wire::Offer {
                    mode: Mode::DragOut,
                    ..
                }
            ) || !peer.files()
            {
                return self.stop(peer, true);
            }
            let _drag = self.drag.take().unwrap();
            #[cfg(windows)]
            let job = Transfer::accept_in(packet, move || {
                _drag.folder.recv_timeout(Duration::from_secs(5))?
            });
            #[cfg(unix)]
            let job = Transfer::accept(packet);
            self.job = job.ok();
            if self.job.is_none() {
                peer.send(&Msg::Files {
                    packet: scope.cancel(true),
                })?;
                return Ok(Some(Panel::stopped(scope, Mode::DragOut, true)));
            }
            return Ok(None);
        }
        if let Wire::Offer { mode, .. } = packet.event {
            if let Some(sequence) =
                copy_sequence.filter(|_| mode == Mode::Copy && self.scope().is_none())
            {
                match Transfer::defer(packet) {
                    Ok((job, files)) => {
                        self.job = Some(job);
                        self.offer = Some(clipboard::Offer::new(files, peer.file_reads, sequence));
                        return Ok(None);
                    }
                    Err(_) => {
                        peer.send(&Msg::Files {
                            packet: scope.cancel(true),
                        })?;
                        return Ok(Some(Panel::stopped(scope, mode, true)));
                    }
                }
            }
            peer.send(&Msg::Files {
                packet: scope.cancel(true),
            })?;
        } else if let Some(job) = self.job.as_ref().filter(|j| j.scope == scope) {
            if let Wire::Cancel { failed } = packet.event {
                let panel = Panel::stopped(scope, job.mode, failed);
                self.job = None;
                self.offer = None;
                return Ok(Some(panel));
            }
            if !job.push(packet) {
                return self.stop(peer, true);
            }
        } else if copy_sequence.is_some() && matches!(packet.event, Wire::Cancel { .. }) {
            return Ok(Some(Panel::stopped(scope, Mode::Copy, true)));
        }
        Ok(None)
    }

    pub fn poll(&mut self, peer: &Peer) -> Result<Option<Panel>> {
        if !peer.files() && self.scope().is_some() {
            return self.stop(peer, true);
        }
        if self
            .drag
            .as_ref()
            .is_some_and(|d| d.started.elapsed() > Duration::from_secs(6))
        {
            return self.stop(peer, true);
        }
        let Some(job) = &mut self.job else {
            return Ok(None);
        };
        let (scope, mode) = (job.scope, job.mode);
        if let Some(offer) = &mut self.offer {
            match offer.poll(scope) {
                Ok(Some(panel)) => return Ok(Some(panel)),
                Ok(None) => (),
                Err(_) => {
                    self.stop(peer, false)?;
                    return Ok(None);
                }
            }
        }
        let mut panel = Panel::new(scope, mode, "");
        let budget = if mode.download() {
            8
        } else {
            peer.file_budget()
        };
        if budget == 0 && job.timed_out() {
            return self.stop(peer, true);
        }
        for _ in 0..budget {
            match job.poll() {
                None => break,
                Some(Update::Send(packet)) => peer.send(&Msg::Files { packet })?,
                Some(Update::Progress(p)) => {
                    let direction = if mode.download() { "接收" } else { "发送" };
                    panel.title = format!("{direction}  {}/{}   {}", p.index, p.count, p.name);
                    panel.percent = p.percent();
                    panel.detail = p.detail();
                }
                Some(Update::Stopped { .. }) => return self.stop(peer, true),
                Some(Update::Saved(paths)) => {
                    peer.send(&Msg::Files {
                        packet: scope.packet(Wire::Done { pasted: false }),
                    })?;
                    panel.title = format!("已接收 {} 个文件", paths.len());
                    panel.detail = if mode == Mode::DragOut {
                        "已复制到本机拖放位置"
                    } else {
                        "可在本机文件夹按 Ctrl+V 粘贴"
                    }
                    .into();
                    panel.paths = paths;
                    panel.running = false;
                    break;
                }
                Some(Update::Finished { pasted }) => {
                    panel.title = "文件已发送".into();
                    panel.detail = if pasted && mode == Mode::Paste {
                        "已在远端发送粘贴快捷键"
                    } else if pasted && matches!(mode, Mode::DropAt { .. }) {
                        "已复制到远端拖放位置"
                    } else {
                        "文件已保存到远端接收目录"
                    }
                    .into();
                    panel.running = false;
                    break;
                }
            }
        }
        if !panel.running {
            panel.percent = 100;
            self.job = None;
            self.offer = None;
        }
        Ok((!panel.title.is_empty()).then_some(panel))
    }
}
