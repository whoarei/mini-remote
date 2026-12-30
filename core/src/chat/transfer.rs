//! Conversation v4. A cumulative window grants permission to send the next
//! 64 chunks. Only file bytes and the final digest use a binary Noise record.
//! The receiver never allocates the window: TCP preserves order.
#[cfg(any(windows, target_os = "linux"))]
pub mod desktop;
use super::{photos, storage, string, valid_name, Flow, MAX_SIZE};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Cursor, Read, Write},
    time::{Duration, Instant},
};

pub(super) const CHUNK: usize = 32 * 1024;
pub(super) const BATCH: usize = 16 * CHUNK;
pub(super) const WINDOW: u64 = 64 * CHUNK as u64;
const ACK: u64 = 8 * CHUNK as u64;
pub(super) const SAMPLE: Duration = Duration::from_millis(250);
// 0x00 cannot begin a JSON document. Big-endian u64 transfer ID and offset
// follow, then exactly min(CHUNK, remaining) bytes and, iff final, SHA-256.
pub(super) const DATA: u8 = 0;
const HEADER: usize = 17;

pub(super) enum Outbound {
    Data(Vec<u8>),
    Cancel(Value),
}

struct Meter {
    sampled: Instant,
    changed: Instant,
    bytes: u64,
    speed: Option<f64>,
}

impl Meter {
    fn new(bytes: u64) -> Self {
        let now = Instant::now();
        Self {
            sampled: now,
            changed: now,
            bytes,
            speed: None,
        }
    }

    // Rates are based on bytes written by the receiver, including on the
    // sending side. Do not count queued data, file picker time or pauses.
    fn sample(&mut self, now: Instant, bytes: u64, size: u64, id: &str, emit: &dyn Fn(Value)) {
        let elapsed = now.duration_since(self.sampled);
        if elapsed < SAMPLE {
            return;
        }
        let delta = bytes - self.bytes;
        let estimate = if delta == 0 {
            if self.speed == Some(0.0) {
                self.sampled = now;
                return;
            }
            if now.duration_since(self.changed) < Duration::from_secs(2) {
                return;
            }
            0.0
        } else {
            let seconds = elapsed.as_secs_f64();
            let current = delta as f64 / seconds;
            self.changed = now;
            match self.speed {
                Some(previous) if previous > 0.0 => {
                    previous + (current - previous) * (1.0 - (-seconds).exp())
                }
                _ => current,
            }
        };
        self.speed = Some(estimate);
        self.sampled = now;
        self.bytes = bytes;
        let speed = estimate.round() as u64;
        let eta = (speed > 0).then(|| (size - bytes).div_ceil(speed));
        emit(
            json!({"t":"progress","id":id,"bytes":bytes,"bytes_per_second":speed,"eta_seconds":eta}),
        );
    }
}

#[test]
fn rate_excludes_pauses_and_clears_stale_estimates() {
    let mut meter = Meter::new(4096);
    let start = meter.sampled;
    let events = std::cell::RefCell::new(Vec::new());
    let emit = |e| events.borrow_mut().push(e);
    meter.sample(start + SAMPLE, 5120, 10241, "3", &emit);
    assert_eq!(events.borrow()[0]["bytes_per_second"], 4096);
    assert_eq!(events.borrow()[0]["eta_seconds"], 2);
    meter.sample(start + Duration::from_secs(1), 5120, 10241, "3", &emit);
    assert_eq!(events.borrow().len(), 1);
    meter.sample(start + Duration::from_secs(3), 5120, 10241, "3", &emit);
    assert_eq!(events.borrow()[1]["bytes_per_second"], 0);
    assert!(events.borrow()[1]["eta_seconds"].is_null());
    meter.sample(
        start + Duration::from_secs(3) + SAMPLE,
        5632,
        10241,
        "3",
        &emit,
    );
    assert_eq!(events.borrow()[2]["bytes_per_second"], 2048);
    let mut fresh = Meter::new(0);
    fresh.sample(fresh.sampled + Duration::from_secs(2), 0, 10241, "3", &emit);
    assert_eq!(events.borrow()[3]["bytes_per_second"], 0);
}

pub(super) struct Job {
    pub(super) name: String,
    pub(super) size: u64,
    pub(super) source: Option<File>,
    pub(super) blob: Option<String>,
    pub(super) picture: Option<Vec<u8>>,
    outgoing: bool,
    destination: Option<storage::Destination>,
    offset: u64,
    // None means no acceptance, including for an empty file.
    confirmed: Option<u64>,
    last_grant: Instant,
    paused: bool,
    sent_final: bool,
    hash: Sha256,
    meter: Meter,
    reading: bool,
    buffer: Cursor<Vec<u8>>,
}

impl Job {
    pub(super) fn new(name: String, size: u64, outgoing: bool) -> Result<Self> {
        ensure!(
            valid_name(&name) && size <= MAX_SIZE,
            "文件名无效或超过 16 GiB"
        );
        Ok(Self {
            name,
            size,
            outgoing,
            source: None,
            blob: None,
            picture: None,
            destination: None,
            offset: 0,
            confirmed: None,
            last_grant: Instant::now(),
            paused: false,
            sent_final: false,
            hash: Sha256::new(),
            meter: Meter::new(0),
            reading: false,
            buffer: Cursor::default(),
        })
    }

    fn completed(&self) -> u64 {
        if self.outgoing {
            self.confirmed.unwrap_or(0)
        } else {
            self.offset
        }
    }

    pub(super) fn grant(&mut self, id: &str, force: bool) -> Option<Value> {
        let offset = self.advance_window(force)?;
        Some(json!({"t":"window","id":id,"offset":offset}))
    }

    fn advance_window(&mut self, force: bool) -> Option<u64> {
        if self.outgoing || self.paused || (self.destination.is_none() && self.picture.is_none()) {
            return None;
        }
        if let Some(previous) = self.confirmed {
            let delta = self.offset - previous;
            if delta == 0 || (!force && delta < ACK && self.last_grant.elapsed() < SAMPLE) {
                return None;
            }
        } else {
            self.meter = Meter::new(0);
        }
        self.last_grant = Instant::now();
        self.confirmed = Some(self.offset);
        Some(self.offset)
    }

    fn acknowledge(&mut self, id: &str, offset: u64, emit: &dyn Fn(Value)) -> Result<()> {
        ensure!(self.outgoing && offset <= self.offset && offset.is_multiple_of(CHUNK as u64));
        if let Some(previous) = self.confirmed {
            ensure!(offset > previous && offset < self.size);
        } else {
            ensure!(offset == 0);
            self.meter = Meter::new(0);
            emit(json!({"t":"started","id":id}));
        }
        self.confirmed = Some(offset);
        Ok(())
    }

    fn has_credit(&self) -> bool {
        self.confirmed
            .is_some_and(|base| self.offset < base + WINDOW)
    }

    fn writable(&self) -> bool {
        self.outgoing && !self.paused && !self.reading && !self.sent_final && self.has_credit()
    }

    fn length(&self, max: usize) -> usize {
        (self.size - self.offset).min(max as u64) as usize
    }

    fn next(&mut self, id: &str, emit: &dyn Fn(Value)) -> Result<Option<Vec<u8>>> {
        ensure!(self.writable());
        let n = self.length(CHUNK);
        if n > 0
            && self.source.is_none()
            && self.buffer.position() == self.buffer.get_ref().len() as u64
        {
            // Only virtual clipboard files need the webview. One raw IPC
            // request supplies a whole batch, never a network round trip.
            self.reading = true;
            emit(
                json!({"t":"read","id":id,"blob":self.blob,"offset":self.offset,"length":self.length(BATCH)}),
            );
            return Ok(None);
        }
        let mut frame = Vec::with_capacity(HEADER + n + 32);
        frame.push(DATA);
        frame.extend_from_slice(&id.parse::<u64>()?.to_be_bytes());
        frame.extend_from_slice(&self.offset.to_be_bytes());
        frame.resize(HEADER + n, 0);
        let data = &mut frame[HEADER..];
        if let Some(file) = self.source.as_mut() {
            file.read_exact(data)?;
        } else {
            self.buffer.read_exact(data)?;
        }
        self.record(data)?;
        if self.offset == self.size {
            self.sent_final = true;
            frame.extend_from_slice(&self.hash.clone().finalize());
        }
        Ok(Some(frame))
    }

    fn record(&mut self, data: &[u8]) -> Result<()> {
        if let Some(buf) = &mut self.picture {
            if self.offset == 0 {
                ensure!(photos::supported(&self.name, data));
            }
            buf.extend_from_slice(data);
        } else if !self.outgoing {
            self.destination
                .as_mut()
                .context("unaccepted")?
                .file
                .write_all(data)?;
        }
        self.hash.update(data);
        self.offset += data.len() as u64;
        Ok(())
    }

    fn write(&mut self, offset: u64, body: &[u8]) -> Result<bool> {
        ensure!(!self.outgoing && self.has_credit() && self.offset == offset);
        let n = self.length(CHUNK);
        let last = self.offset + n as u64 == self.size;
        ensure!(body.len() == n + if last { 32 } else { 0 });
        self.record(&body[..n])?;
        if last {
            ensure!(body[n..] == self.hash.clone().finalize()[..]);
        }
        Ok(last)
    }
}

impl Flow {
    pub(super) fn progress(&mut self, now: Instant, emit: &dyn Fn(Value)) {
        for (id, j) in &mut self.files {
            if j.confirmed.is_some() && !j.paused {
                j.meter.sample(now, j.completed(), j.size, id, emit);
            }
        }
    }

    pub(super) fn writable(&self) -> bool {
        self.senders.iter().any(|id| self.files[id].writable())
    }

    fn remove(&mut self, id: &str) -> Option<Job> {
        self.senders.retain(|key| key != id);
        self.files.remove(id)
    }

    fn cancel(&mut self, id: &str, error: bool, emit: &dyn Fn(Value)) -> Option<Value> {
        let j = self.remove(id)?;
        emit(json!({"t":"cancel","id":id,"blob":j.blob,"error":error}));
        Some(json!({"t":"cancel","id":id}))
    }

    // Round robin across accepted attachments. Never build a queue of data
    // frames in userspace or send an entire file before checking for input.
    pub(super) fn pump(&mut self, emit: &dyn Fn(Value)) -> Option<Outbound> {
        let index = self
            .senders
            .iter()
            .position(|id| self.files[id].writable())?;
        let id = self.senders.remove(index)?;
        let job = self.files.get_mut(&id)?;
        match job.next(&id, emit) {
            Ok(frame) => {
                self.senders.push_back(id);
                frame.map(Outbound::Data)
            }
            Err(_) => self.cancel(&id, true, emit).map(Outbound::Cancel),
        }
    }

    pub(super) fn supply(
        &mut self,
        id: &str,
        offset: u64,
        data: Vec<u8>,
        emit: &dyn Fn(Value),
    ) -> Option<Value> {
        let j = self.files.get_mut(id)?;
        if !j.reading || j.offset != offset || data.len() != j.length(BATCH) {
            return self.cancel(id, true, emit);
        }
        j.reading = false;
        j.buffer = Cursor::new(data);
        None
    }

    pub(super) fn receive(&mut self, frame: &[u8], emit: &dyn Fn(Value)) -> Result<Option<Value>> {
        ensure!(frame.len() >= HEADER && frame[0] == DATA);
        let id = u64::from_be_bytes(frame[1..9].try_into()?).to_string();
        let offset = u64::from_be_bytes(frame[9..HEADER].try_into()?);
        let Some(j) = self.files.get_mut(&id) else {
            // An in-flight block may arrive after local cancellation.
            return Ok(None);
        };
        match j.write(offset, &frame[HEADER..]) {
            Ok(false) => Ok(j.grant(&id, false)),
            Ok(true) => self.finish(&id, emit),
            Err(_) => Ok(self.cancel(&id, true, emit)),
        }
    }

    fn finish(&mut self, id: &str, emit: &dyn Fn(Value)) -> Result<Option<Value>> {
        let j = self.files.get_mut(id).context("missing transfer")?;
        let outgoing = j.outgoing;
        let result = if j.picture.is_some() {
            self.images.finish(id, j, emit)
        } else if outgoing {
            emit(json!({"t":"done","id":id,"blob":j.blob}));
            Ok(())
        } else {
            j.destination
                .take()
                .context("unaccepted")?
                .finish()
                .map(|path| emit(storage::saved("done", id, &path)))
        };
        if result.is_err() {
            return Ok(self.cancel(id, true, emit));
        }
        self.remove(id);
        Ok((!outgoing).then(|| json!({"t":"done","id":id})))
    }

    pub(super) fn file_action(
        &mut self,
        op: &str,
        v: &Value,
        local: bool,
        emit: &dyn Fn(Value),
    ) -> Result<Option<Value>> {
        let id = string(v, "id")?;
        let Some(j) = self.files.get_mut(id) else {
            return Ok(None);
        };
        match (local, op) {
            (true, "accept") => {
                if j.outgoing || j.picture.is_some() || j.destination.is_some() {
                    return Ok(None);
                }
                let Ok(destination) = storage::Destination::new(v, &j.name) else {
                    emit(
                        json!({"t":"error","id":id,"retry":true,"message":"无法接收，请检查目录权限、文件名或扩展名，再试另存为"}),
                    );
                    return Ok(None);
                };
                j.destination = Some(destination);
                emit(json!({"t":"started","id":id}));
                Ok(j.grant(id, true))
            }
            (true, "pause" | "resume") => {
                j.paused = op == "pause";
                j.meter = Meter::new(j.completed());
                emit(json!({"t":"paused","id":id,"paused":j.paused,"bytes":j.completed()}));
                Ok(j.grant(id, true))
            }
            (false, "window") => {
                if let Some(offset) = v["offset"].as_u64() {
                    if j.acknowledge(id, offset, emit).is_ok() {
                        return Ok(None);
                    }
                }
                Ok(self.cancel(id, true, emit))
            }
            (false, "done") if j.outgoing && j.sent_final => self.finish(id, emit),
            (_, "cancel") => {
                let reply = self.cancel(id, false, emit);
                Ok(if local { reply } else { None })
            }
            _ => Ok(self.cancel(id, true, emit)),
        }
    }
}
