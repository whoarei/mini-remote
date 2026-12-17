//! Only local UI operations supply destinations. Never test for a free name
//! and then overwrite it: another transfer can finish between those steps.
use super::{string, valid_name, MAX_SIZE};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub(super) struct Destination {
    pub file: NamedTempFile,
    target: PathBuf,
}

impl Destination {
    pub fn new(request: &Value, original: &str) -> Result<Self> {
        let dir = Path::new(string(request, "dir")?);
        ensure!(dir.is_absolute() && dir.is_dir(), "invalid destination");
        let mut name = match request.get("name") {
            Some(value) => value.as_str().context("name")?.to_owned(),
            None => original.to_owned(),
        };
        ensure!(valid_name(&name), "invalid filename");
        if let Some(ext) = Path::new(original).extension() {
            match Path::new(&name).extension() {
                None => {
                    name.push('.');
                    name.push_str(ext.to_str().context("extension")?);
                    ensure!(valid_name(&name));
                }
                Some(chosen) => ensure!(chosen.eq_ignore_ascii_case(ext), "extension changed"),
            }
        }
        let root = dir.canonicalize()?;
        let file = tempfile::Builder::new()
            .prefix(".mini-")
            .tempfile_in(&root)?;
        Ok(Self {
            file,
            target: root.join(name),
        })
    }

    pub fn finish(self) -> Result<PathBuf> {
        let Self { mut file, target } = self;
        file.as_file().sync_all()?;
        let stem = target
            .file_stem()
            .and_then(|s| s.to_str())
            .context("stem")?;
        let suffix = target
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| format!(".{s}"))
            .unwrap_or_default();
        for i in 0..=9999 {
            let path = if i == 0 {
                target.clone()
            } else {
                target.with_file_name(format!("{stem} ({i}){suffix}"))
            };
            match file.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => file = e.file,
                Err(e) => return Err(e.into()),
            }
        }
        anyhow::bail!("too many duplicate names")
    }
}

pub(super) fn saved(kind: &str, id: &str, path: &Path) -> Value {
    #[cfg(windows)]
    let path = dunce::simplified(path);
    json!({"t":kind,"id":id,"name":path.file_name().and_then(|n|n.to_str()),"path":path})
}

// A completed download can still be copied after the peer disconnects.
// Use the same atomic commit as an incoming file, outside the network loop.
pub(super) fn copy(request: &Value) -> Result<Value> {
    let id = string(request, "id")?;
    let source = Path::new(string(request, "source")?);
    ensure!(source.is_absolute() && source.symlink_metadata()?.is_file());
    let input = File::open(source)?;
    let size = input.metadata()?.len();
    ensure!(size <= MAX_SIZE && request["size"] == size);
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .context("source")?;
    let mut dest = Destination::new(request, name)?;
    ensure!(io::copy(&mut input.take(size + 1), &mut dest.file)? == size);
    Ok(saved("saved", id, &dest.finish()?))
}
