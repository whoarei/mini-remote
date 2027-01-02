//! Deferred file copies. The clipboard advertises names and lengths only.
//! OS reads run outside the RTC thread. A single worker coalesces repeated
//! reads, requests bounded blocks and verifies them before exposing bytes.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Seek, SeekFrom, Write},
    sync::mpsc::RecvTimeoutError,
    time::SystemTime,
};

const MAX_READ: usize = CHUNK * 32;
// An unlinked, per-selection scratch file. Never allocate a sparse 16 GiB
// file merely because a reader seeks to the end. Evict old blocks in FIFO
// order so even a whole batch cannot consume unbounded temporary storage.
const CACHE_SLOTS: usize = 512 * 1024 * 1024 / CHUNK;
type Key = (usize, u64);

enum Request {
    Read {
        index: usize,
        offset: u64,
        size: usize,
        reply: SyncSender<Vec<u8>>,
    },
    Save,
}

pub struct Selection {
    items: Vec<(String, u64)>,
    requests: SyncSender<Request>,
    cancelled: Arc<AtomicBool>,
    saving: AtomicBool,
}
impl Selection {
    pub fn items(&self) -> &[(String, u64)] {
        &self.items
    }
    pub fn active(&self) -> bool {
        self.available() && !self.saving.load(Ordering::Acquire)
    }
    pub fn available(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire)
    }
    pub fn revoke(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    // Called only on a file-provider thread. Never wait on the UI or RTC pump.
    pub fn read(&self, index: usize, offset: u64, out: &mut [u8]) -> Result<usize> {
        ensure!(self.active());
        let size = self.items.get(index).context("unknown file")?.1;
        let n = (out.len() as u64).min(size.saturating_sub(offset)) as usize;
        for (part, buf) in out[..n].chunks_mut(MAX_READ).enumerate() {
            ensure!(self.active());
            let (tx, rx) = sync_channel(1);
            self.requests
                .try_send(Request::Read {
                    index,
                    offset: offset + (part * MAX_READ) as u64,
                    size: buf.len(),
                    reply: tx,
                })
                .map_err(|_| anyhow::anyhow!("file provider busy"))?;
            let start = Instant::now();
            loop {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(data) => {
                        ensure!(self.active() && data.len() == buf.len());
                        buf.copy_from_slice(&data);
                        break;
                    }
                    Err(RecvTimeoutError::Timeout)
                        if self.active() && start.elapsed() < TIMEOUT => {}
                    _ => anyhow::bail!("file selection unavailable"),
                }
            }
        }
        Ok(n)
    }
    // Explicit download uses the ordinary, whole-file verified transfer.
    // It is serialized behind any requested range and stops new virtual reads.
    pub fn save(&self) -> bool {
        if !self.available() || self.saving.swap(true, Ordering::AcqRel) {
            return false;
        }
        if self.requests.try_send(Request::Save).is_err() {
            self.saving.store(false, Ordering::Release);
            return false;
        }
        true
    }
}

impl Transfer {
    pub fn defer(packet: Packet) -> Result<(Self, Arc<Selection>)> {
        let Wire::Offer {
            mode: Mode::Copy,
            items,
        } = packet.event
        else {
            anyhow::bail!("not a clipboard offer")
        };
        ensure!((1..=MAX_FILES).contains(&items.len()));
        let jobs = items
            .iter()
            .map(|(name, size)| Job::new(name.clone(), *size, false))
            .collect::<Result<Vec<_>>>()?;
        let (requests, rx) = sync_channel(8);
        let transfer = Self::start(packet.scope, Mode::Copy, move |worker| {
            let mut cache = Cache::default();
            loop {
                ensure!(!worker.cancelled.load(Ordering::Acquire));
                match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(Request::Save) => return worker.receive(jobs, receive_folder(true)?),
                    Ok(Request::Read {
                        index,
                        offset,
                        size,
                        reply,
                    }) => {
                        let data = cache.read(worker, index, jobs[index].size, offset, size)?;
                        let _ = reply.try_send(data);
                    }
                    Err(RecvTimeoutError::Timeout) => (),
                    Err(_) => anyhow::bail!("clipboard released"),
                }
            }
        })?;
        let selection = Arc::new(Selection {
            items,
            requests,
            cancelled: transfer.cancelled.clone(),
            saving: AtomicBool::new(false),
        });
        Ok((transfer, selection))
    }
}

pub(super) fn check_source(job: &Job, stamp: Option<SystemTime>) -> Result<()> {
    let info = job
        .source
        .as_ref()
        .context("missing clipboard file")?
        .metadata()?;
    ensure!(info.is_file() && info.len() == job.size && info.modified().ok() == stamp);
    Ok(())
}

impl Worker {
    pub(super) fn serve_block(
        &self,
        job: &mut Job,
        stamp: Option<SystemTime>,
        index: usize,
        offset: u64,
    ) -> Result<()> {
        ensure!(offset < job.size && offset.is_multiple_of(CHUNK as u64));
        check_source(job, stamp)?;
        let file = job.source.as_mut().context("missing clipboard file")?;
        file.seek(SeekFrom::Start(offset))?;
        let size = (job.size - offset).min(CHUNK as u64) as usize;
        let mut frame = Vec::with_capacity(HEADER + size + 32);
        frame.push(DATA);
        frame.extend_from_slice(&(index as u64).to_be_bytes());
        frame.extend_from_slice(&offset.to_be_bytes());
        frame.resize(HEADER + size, 0);
        file.read_exact(&mut frame[HEADER..])?;
        // A subsequent explicit Grant starts from the beginning as usual.
        file.rewind()?;
        check_source(job, stamp)?;
        frame.extend_from_slice(&Sha256::digest(&frame[HEADER..]));
        self.write(Wire::Binary { frame })
    }
}

#[derive(Default)]
struct Cache {
    file: Option<File>,
    order: VecDeque<Key>,
    positions: HashMap<Key, u64>,
}
impl Cache {
    fn store(&mut self, key: Key, data: &[u8]) -> Result<()> {
        let pos = if self.order.len() == CACHE_SLOTS {
            let oldest = self.order.pop_front().context("empty cache")?;
            self.positions.remove(&oldest).context("unknown block")?
        } else {
            (self.order.len() * CHUNK) as u64
        };
        if self.file.is_none() {
            self.file = Some(tempfile::tempfile()?);
        }
        let file = self.file.as_mut().unwrap();
        file.seek(SeekFrom::Start(pos))?;
        file.write_all(data)?;
        self.order.push_back(key);
        self.positions.insert(key, pos);
        Ok(())
    }

    fn read(
        &mut self,
        worker: &Worker,
        index: usize,
        len: u64,
        offset: u64,
        size: usize,
    ) -> Result<Vec<u8>> {
        ensure!(size > 0 && size <= MAX_READ && offset < len && (size as u64) <= len - offset);
        let end = offset + size as u64;
        let first = offset / CHUNK as u64 * CHUNK as u64;
        let mut pending = Vec::new();
        let mut out = vec![0; size];
        for at in (first..end).step_by(CHUNK) {
            let key = (index, at);
            let start = at.max(offset);
            let stop = (at + CHUNK as u64).min(end);
            let buf = &mut out[(start - offset) as usize..(stop - offset) as usize];
            if let Some(pos) = self.positions.get(&key) {
                let file = self.file.as_mut().context("missing cache")?;
                file.seek(SeekFrom::Start(pos + (start - at)))?;
                file.read_exact(buf)?;
            } else {
                // Pipeline at most 33 records. Never read ahead into another file.
                worker.write(Wire::Read { index, offset: at })?;
                pending.push((at, start, stop));
            }
        }
        for (at, start, stop) in pending {
            let Wire::Binary { frame } = worker.read()? else {
                anyhow::bail!("missing clipboard block")
            };
            let n = (len - at).min(CHUNK as u64) as usize;
            ensure!(frame.len() == HEADER + n + 32 && frame[0] == DATA);
            ensure!(frame[1..9] == (index as u64).to_be_bytes());
            ensure!(frame[9..HEADER] == at.to_be_bytes());
            let data = &frame[HEADER..HEADER + n];
            ensure!(frame[HEADER + n..] == Sha256::digest(data)[..]);
            out[(start - offset) as usize..(stop - offset) as usize]
                .copy_from_slice(&data[(start - at) as usize..(stop - at) as usize]);
            self.store((index, at), data)?;
        }
        Ok(out)
    }
}
