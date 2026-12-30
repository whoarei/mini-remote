//! A single batch per interactive desktop. Local paths never cross the wire.
//! Reuse the chat file codec, digest and no-clobber commit, with a smaller
//! window to leave room for input and heartbeats on the reliable RTC stream.
use super::{storage, Job, DATA, HEADER};
use crate::chat::MAX_FILES;
use anyhow::{ensure, Context, Result};
use base64::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{sync_channel, Receiver, SyncSender, TryRecvError},
        Arc,
    },
    time::{Duration, Instant},
};

const CHUNK: usize = 5 * 1024;
const CREDIT: u64 = 6 * CHUNK as u64;
const TIMEOUT: Duration = Duration::from_secs(30);

/// The same destination is used by the chat UI and the two desktop workers.
pub fn receive_folder(create: bool) -> Result<PathBuf> {
    let dir = if let Some(serde_json::Value::String(folder)) =
        crate::storage::value("receive_directory")
    {
        let path = PathBuf::from(folder);
        ensure!(
            path.is_absolute() && path.is_dir(),
            "接收目录不可用，请更改目录或另存为"
        );
        path
    } else {
        dirs::document_dir()
            .or_else(|| dirs::home_dir().map(|home| home.join("Documents")))
            .context("无法获取系统文档目录，请使用另存为")?
            .join("mini-remote")
            .join("received")
    };
    if create {
        std::fs::create_dir_all(&dir).context("无法创建默认接收目录，请使用另存为")?;
    }
    Ok(dir)
}

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub epoch: u32,
    pub id: u32,
    pub lease: u32,
    pub token: u64,
}
impl Scope {
    pub fn matches(self, epoch: u32, id: u32, lease: Option<u32>) -> bool {
        self.lease != 0 && self.epoch == epoch && self.id == id && Some(self.lease) == lease
    }
    pub fn packet(self, event: Wire) -> Packet {
        Packet { scope: self, event }
    }
    pub fn cancel(self, failed: bool) -> Packet {
        self.packet(Wire::Cancel { failed })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Drop,
    // Coordinates within one physical screen, never a sender-selected path.
    DropAt { screen: u32, x: u16, y: u16 },
    DragOut,
    Paste,
    Copy,
}
impl Mode {
    pub fn download(self) -> bool {
        matches!(self, Self::Copy | Self::DragOut)
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Packet {
    pub scope: Scope,
    pub event: Wire,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Wire {
    // No path or source coordinates: only the host knows where this
    // controller actually pressed the left button.
    RequestDrag {},
    Offer {
        mode: Mode,
        items: Vec<(String, u64)>,
    },
    Grant {
        index: usize,
        offset: u64,
    },
    Block {
        data: String,
    },
    Done {
        pasted: bool,
    },
    Cancel {
        failed: bool,
    },
}

pub enum Update {
    Send(Packet),
    Progress(Progress),
    Saved(Vec<PathBuf>),
    Finished { pasted: bool },
    Stopped { failed: bool },
}

#[derive(Debug, Serialize)]
pub struct Progress {
    pub name: String,
    pub index: usize,
    pub count: usize,
    pub bytes: u64,
    pub size: u64,
    pub speed: u64,
}
impl Progress {
    pub fn percent(&self) -> u64 {
        (self.bytes * 100 / self.size.max(1)).min(99)
    }

    pub fn detail(&self) -> String {
        fn amount(n: u64) -> String {
            let mut v = n as f64;
            for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
                if v < 1024.0 {
                    return if n < 1024 {
                        format!("{n} B")
                    } else {
                        format!("{v:.1} {unit}")
                    };
                }
                v /= 1024.0;
            }
            String::new()
        }
        format!(
            "{} / {}   ·   {}/s",
            amount(self.bytes),
            amount(self.size),
            amount(self.speed)
        )
    }
}

struct Reporter {
    size: u64,
    count: usize,
    sampled: Instant,
    bytes: u64,
    speed: u64,
}
impl Reporter {
    fn report(&mut self, worker: &Worker, index: usize, completed: u64, job: &Job) -> Result<()> {
        let bytes = completed + job.completed();
        let elapsed = self.sampled.elapsed();
        if job.completed() > 0 && elapsed < Duration::from_millis(200) {
            return Ok(());
        }
        if elapsed >= Duration::from_millis(200) {
            self.speed = ((bytes - self.bytes) as f64 / elapsed.as_secs_f64()) as u64;
            self.bytes = bytes;
            self.sampled = Instant::now();
        }
        worker.emit(Update::Progress(Progress {
            name: job.name.clone(),
            index: index + 1,
            count: self.count,
            bytes,
            size: self.size,
            speed: self.speed,
        }))
    }
}

pub struct Transfer {
    pub scope: Scope,
    pub mode: Mode,
    input: SyncSender<Wire>,
    output: Receiver<Update>,
    cancelled: Arc<AtomicBool>,
    last: Instant,
}
impl Drop for Transfer {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct Worker {
    scope: Scope,
    input: Receiver<Wire>,
    output: SyncSender<Update>,
    cancelled: Arc<AtomicBool>,
}

impl Transfer {
    /// A viewer process exits immediately after its RTC loop. Give the disk
    /// worker a bounded chance to unlink its temporary file before that exit.
    pub fn shutdown(self) {
        self.cancelled.store(true, Ordering::Release);
        let _ = self.input.try_send(Wire::Cancel { failed: false });
        let deadline = Instant::now() + Duration::from_millis(120);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            if self.output.recv_timeout(left).is_err() {
                break;
            }
        }
    }

    fn start(
        scope: Scope,
        mode: Mode,
        run: impl FnOnce(&Worker) -> Result<Update> + Send + 'static,
    ) -> Result<Self> {
        ensure!(scope.lease != 0);
        let (input, rx) = sync_channel(16);
        let (tx, output) = sync_channel(16);
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            scope,
            input: rx,
            output: tx,
            cancelled: cancelled.clone(),
        };
        std::thread::Builder::new()
            .name("desktop-files".into())
            .spawn(move || {
                let update = run(&worker).unwrap_or(Update::Stopped { failed: true });
                let _ = worker.emit(update);
            })?;
        Ok(Self {
            scope,
            mode,
            input,
            output,
            cancelled,
            last: Instant::now(),
        })
    }

    pub fn send(scope: Scope, mode: Mode, paths: Vec<PathBuf>) -> Result<Self> {
        ensure!((1..=MAX_FILES).contains(&paths.len()));
        Self::start(scope, mode, move |worker| worker.send(mode, paths))
    }

    pub fn drag_source(
        scope: Scope,
        selection: impl FnOnce() -> Result<Vec<PathBuf>> + Send + 'static,
    ) -> Result<Self> {
        Self::start(scope, Mode::DragOut, move |worker| {
            let paths = selection()?;
            ensure!((1..=MAX_FILES).contains(&paths.len()));
            worker.send(Mode::DragOut, paths)
        })
    }

    pub fn accept(packet: Packet) -> Result<Self> {
        Self::accept_in(packet, || receive_folder(true))
    }

    pub fn accept_in(
        packet: Packet,
        directory: impl FnOnce() -> Result<PathBuf> + Send + 'static,
    ) -> Result<Self> {
        let Wire::Offer { mode, items } = packet.event else {
            anyhow::bail!("missing offer")
        };
        ensure!((1..=MAX_FILES).contains(&items.len()));
        let jobs = items
            .into_iter()
            .map(|(name, size)| Job::new(name, size, false))
            .collect::<Result<Vec<_>>>()?;
        Self::start(packet.scope, mode, move |worker| {
            worker.receive(jobs, directory()?)
        })
    }

    /// Never queue stale blocks, block the RTC thread, or let an old cancellation
    /// clear a new transfer. Cancellation itself is handled by the caller.
    pub fn push(&self, packet: Packet) -> bool {
        packet.scope != self.scope || self.input.try_send(packet.event).is_ok()
    }

    pub fn poll(&mut self) -> Option<Update> {
        match self.output.try_recv() {
            Ok(update) => {
                self.last = Instant::now();
                Some(update)
            }
            Err(TryRecvError::Empty) if self.last.elapsed() < TIMEOUT => None,
            _ => Some(Update::Stopped { failed: true }),
        }
    }
}

impl Worker {
    fn emit(&self, update: Update) -> Result<()> {
        ensure!(!self.cancelled.load(Ordering::Acquire));
        self.output
            .send(update)
            .map_err(|_| anyhow::anyhow!("cancelled"))
    }
    fn write(&self, event: Wire) -> Result<()> {
        self.emit(Update::Send(self.scope.packet(event)))
    }
    fn read(&self) -> Result<Wire> {
        let value = self.input.recv_timeout(TIMEOUT)?;
        ensure!(!self.cancelled.load(Ordering::Acquire));
        Ok(value)
    }
    fn reporter(jobs: &[Job]) -> Reporter {
        Reporter {
            size: jobs.iter().map(|j| j.size).sum(),
            count: jobs.len(),
            sampled: Instant::now(),
            bytes: 0,
            speed: 0,
        }
    }

    fn send(&self, mode: Mode, paths: Vec<PathBuf>) -> Result<Update> {
        let mut jobs = Vec::new();
        for path in paths {
            ensure!(!self.cancelled.load(Ordering::Acquire));
            ensure!(path.is_absolute() && path.symlink_metadata()?.is_file());
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .context("invalid name")?;
            ensure!(crate::chat::valid_name(name));
            let source = File::open(&path)?;
            let info = source.metadata()?;
            ensure!(info.is_file());
            let mut job = Job::new(name.to_owned(), info.len(), true)?;
            job.chunk = CHUNK;
            job.source = Some(source);
            jobs.push(job);
        }
        let mut reporter = Self::reporter(&jobs);
        self.write(Wire::Offer {
            mode,
            items: jobs.iter().map(|j| (j.name.clone(), j.size)).collect(),
        })?;
        let mut completed = 0;
        let mut index = 0;
        reporter.report(self, index, completed, &jobs[index])?;
        loop {
            let (next, offset) = match self.read()? {
                Wire::Grant { index, offset } => (index, offset),
                Wire::Done { pasted } if jobs[index].sent_final && index + 1 == jobs.len() => {
                    return Ok(Update::Finished { pasted });
                }
                _ => anyhow::bail!("invalid file acknowledgement"),
            };
            if next != index {
                ensure!(next == index + 1 && next < jobs.len() && jobs[index].sent_final);
                completed += jobs[index].size;
                index = next;
            }
            let job = &mut jobs[index];
            let key = index.to_string();
            job.acknowledge(&key, offset, &|_| {})?;
            if index != 0 || offset > 0 {
                reporter.report(self, index, completed, job)?;
            }
            while !job.sent_final && job.offset < offset + CREDIT {
                let block = job.next(&key, &|_| {})?.context("missing block")?;
                self.write(Wire::Block {
                    data: BASE64_STANDARD.encode(block),
                })?;
            }
        }
    }

    fn receive(&self, jobs: Vec<Job>, dir: PathBuf) -> Result<Update> {
        let mut reporter = Self::reporter(&jobs);
        let mut completed = 0;
        let request = serde_json::json!({"dir":dir});
        let mut saved = Vec::new();
        for (index, mut job) in jobs.into_iter().enumerate() {
            job.chunk = CHUNK;
            job.destination = Some(storage::Destination::new(&request, &job.name)?);
            reporter.report(self, index, completed, &job)?;
            loop {
                if job
                    .confirmed
                    .is_none_or(|base| job.offset - base >= 2 * CHUNK as u64)
                {
                    job.confirmed = Some(job.offset);
                    self.write(Wire::Grant {
                        index,
                        offset: job.offset,
                    })?;
                }
                let Wire::Block { data } = self.read()? else {
                    anyhow::bail!("invalid file block")
                };
                let frame = BASE64_STANDARD.decode(data)?;
                ensure!(frame.len() >= HEADER && frame[0] == DATA);
                ensure!(u64::from_be_bytes(frame[1..9].try_into()?) == index as u64);
                let offset = u64::from_be_bytes(frame[9..HEADER].try_into()?);
                if job.write(offset, &frame[HEADER..])? {
                    break;
                }
                reporter.report(self, index, completed, &job)?;
            }
            ensure!(!self.cancelled.load(Ordering::Acquire));
            let path = job.destination.take().context("no destination")?.finish()?;
            #[cfg(windows)]
            let path = dunce::simplified(&path).to_path_buf();
            saved.push(path);
            completed += job.size;
        }
        Ok(Update::Saved(saved))
    }
}
