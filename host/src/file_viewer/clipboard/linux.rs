//! Private, read-only FUSE view. Metadata requests from file managers and
//! clipboard history must never start a download.
use super::*;
use fuser::{
    BackgroundSession, Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags,
    Generation, INodeNo, LockOwner, MountOption, OpenAccMode, OpenFlags, ReplyAttr, ReplyData,
    ReplyDirectory, ReplyEntry, ReplyOpen, Request,
};
use std::{ffi::OsStr, time::SystemTime};

struct View {
    files: Arc<Selection>,
    names: Vec<String>,
    time: SystemTime,
}

const TTL: Duration = Duration::from_secs(1);
impl View {
    fn attr(&self, ino: INodeNo) -> Option<FileAttr> {
        if !self.files.available() {
            return None;
        }
        let directory = ino == INodeNo::ROOT;
        let size = if directory {
            0
        } else {
            self.files
                .items()
                .get(usize::try_from(ino.0.checked_sub(2)?).ok()?)?
                .1
        };
        Some(FileAttr {
            ino,
            size,
            blocks: size.div_ceil(512),
            atime: self.time,
            mtime: self.time,
            ctime: self.time,
            crtime: self.time,
            kind: if directory {
                FileType::Directory
            } else {
                FileType::RegularFile
            },
            perm: if directory { 0o500 } else { 0o400 },
            nlink: if directory { 2 } else { 1 },
            uid: unsafe { libc::geteuid() },
            gid: unsafe { libc::getegid() },
            rdev: 0,
            blksize: 32768,
            flags: 0,
        })
    }
}
impl Filesystem for View {
    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        if parent == INodeNo::ROOT {
            if let Some(attr) = self
                .names
                .iter()
                .position(|n| OsStr::new(n) == name)
                .and_then(|i| self.attr(INodeNo(i as u64 + 2)))
            {
                reply.entry(&TTL, &attr, Generation(1));
                return;
            }
        }
        reply.error(Errno::ENOENT);
    }
    fn getattr(&self, _: &Request, ino: INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        match self.attr(ino) {
            Some(attr) => reply.attr(&TTL, &attr),
            None => reply.error(Errno::ENOENT),
        }
    }
    fn readdir(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        if ino != INodeNo::ROOT || !self.files.available() {
            return reply.error(Errno::ENOENT);
        }
        for (i, name) in [".", ".."]
            .into_iter()
            .chain(self.names.iter().map(String::as_str))
            .enumerate()
            .skip(offset as usize)
        {
            let (id, kind) = if i < 2 {
                (INodeNo::ROOT, FileType::Directory)
            } else {
                (INodeNo(i as u64), FileType::RegularFile)
            };
            if reply.add(id, i as u64 + 1, kind, name) {
                break;
            }
        }
        reply.ok();
    }
    fn open(&self, _: &Request, ino: INodeNo, flags: OpenFlags, _: bool, reply: ReplyOpen) {
        if flags.acc_mode() != OpenAccMode::O_RDONLY
            || !self.files.active()
            || ino == INodeNo::ROOT
            || self.attr(ino).is_none()
        {
            return reply.error(Errno::EACCES);
        }
        // No kernel read-ahead or page-cache hits after revocation.
        reply.opened(FileHandle(ino.0), FopenFlags::FOPEN_DIRECT_IO);
    }
    fn read(
        &self,
        _: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        if fh.0 != ino.0 || ino.0 < 2 || size > 4 * 1024 * 1024 {
            return reply.error(Errno::EINVAL);
        }
        let mut data = vec![0; size as usize];
        match self.files.read((ino.0 - 2) as usize, offset, &mut data) {
            Ok(n) => reply.data(&data[..n]),
            Err(_) => reply.error(Errno::EIO),
        }
    }
}

pub(super) struct Mount {
    pub paths: Vec<PathBuf>,
    session: Option<BackgroundSession>,
    path: PathBuf,
}
impl Drop for Mount {
    fn drop(&mut self) {
        drop(self.session.take());
        // Never recurse into the mount if the system refused to unmount it.
        let _ = std::fs::remove_dir(&self.path);
    }
}
fn mount(files: Arc<Selection>) -> Result<Mount> {
    let names = names(&files);
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let dir = tempfile::Builder::new()
        .prefix(".mini-remote-files-")
        .tempdir_in(base)?;
    let mut config = Config::default();
    config.mount_options = vec![
        MountOption::RO,
        MountOption::NoAtime,
        MountOption::NoDev,
        MountOption::NoSuid,
        MountOption::NoExec,
        MountOption::DefaultPermissions,
        MountOption::FSName("mini-remote".into()),
    ];
    let paths = names.iter().map(|name| dir.path().join(name)).collect();
    let view = View {
        files,
        names,
        time: SystemTime::now(),
    };
    let session = fuser::spawn_mount(view, dir.path(), &config)?;
    Ok(Mount {
        paths,
        session: Some(session),
        path: dir.keep(),
    })
}
pub(super) fn publish(files: Arc<Selection>, tx: Sender<Event>) {
    let _ = tx.send(match mount(files) {
        Ok(value) => Event::Mounted(value),
        Err(_) => Event::Manual,
    });
}
