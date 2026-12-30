//! Shared desktop viewer. Only an outstanding interactive copy can authorize
//! a download. Local paths are sent to our own UI, never to the peer.
use anyhow::Result;
use mini_core::{
    files::{Mode, Packet, Scope, Transfer, Update, Wire},
    rtc::Peer,
    Msg,
};
use std::path::PathBuf;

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
            "请检查文件、目录权限和可用空间"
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
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.shutdown();
        }
    }
}

impl Viewer {
    pub fn scope(&self) -> Option<Scope> {
        self.job.as_ref().map(|j| j.scope)
    }

    pub fn upload(&mut self, scope: Scope, drop: bool, paths: Vec<PathBuf>) -> Panel {
        let mode = if drop { Mode::Drop } else { Mode::Paste };
        let mut panel = Panel::new(scope, mode, "正在准备发送");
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
        let Some(job) = self.job.take() else {
            return Ok(None);
        };
        let panel = Panel::stopped(job.scope, job.mode, failed);
        let packet = job.scope.cancel(failed);
        drop(job);
        peer.send(&Msg::Files { packet })?;
        Ok(Some(panel))
    }

    pub fn receive(
        &mut self,
        peer: &Peer,
        packet: Packet,
        allow_copy: bool,
    ) -> Result<Option<Panel>> {
        let scope = packet.scope;
        if let Wire::Offer { mode, .. } = packet.event {
            if mode == Mode::Copy && allow_copy && self.job.is_none() {
                match Transfer::accept(packet) {
                    Ok(job) => {
                        self.job = Some(job);
                        return Ok(Some(Panel::new(scope, mode, "正在接收文件")));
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
                return Ok(Some(panel));
            }
            if !job.push(packet) {
                return self.stop(peer, true);
            }
        } else if allow_copy && matches!(packet.event, Wire::Cancel { .. }) {
            return Ok(Some(Panel::stopped(scope, Mode::Copy, true)));
        }
        Ok(None)
    }

    pub fn poll(&mut self, peer: &Peer) -> Result<Option<Panel>> {
        let Some(job) = &mut self.job else {
            return Ok(None);
        };
        let (scope, mode) = (job.scope, job.mode);
        let mut panel = Panel::new(scope, mode, "");
        for _ in 0..8 {
            match job.poll() {
                None => break,
                Some(Update::Send(packet)) => peer.send(&Msg::Files { packet })?,
                Some(Update::Progress(p)) => {
                    let direction = if mode == Mode::Copy {
                        "接收"
                    } else {
                        "发送"
                    };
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
                    panel.detail = "可在本机文件夹按 Ctrl+V 粘贴".into();
                    panel.paths = paths;
                    panel.running = false;
                    break;
                }
                Some(Update::Finished { pasted }) => {
                    panel.title = "文件已发送".into();
                    panel.detail = if pasted && mode == Mode::Paste {
                        "已在远端发送粘贴快捷键"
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
        }
        Ok((!panel.title.is_empty()).then_some(panel))
    }
}
