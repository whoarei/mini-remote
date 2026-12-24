//! Windows keeps the listener in the service. Unix also supports routed descriptors.
use super::*;

#[cfg(all(test, windows))]
#[test]
fn changing_one_listener_keeps_other_addresses_available() -> Result<()> {
    let a = Ipv4Addr::LOCALHOST;
    let b = Ipv4Addr::new(127, 0, 0, 2);
    let busy = TcpListener::bind((a, 0))?;
    let port = busy.local_addr()?.port();
    let mut group = Endpoint::Group(Default::default(), Default::default());
    assert_eq!(group.refresh_group(&[a, b], port), [b]);
    drop(busy);
    assert_eq!(group.refresh_group(&[a, b], port), [a, b]);
    let one = TcpStream::connect((a, port))?;
    let two = TcpStream::connect((b, port))?;
    let (s, _) = group.accept()?;
    assert_eq!(s.local_addr()?.ip(), IpAddr::V4(a));
    assert_eq!(group.refresh_group(&[b], port), [b]);
    let (s, _) = group.accept()?;
    assert_eq!(s.local_addr()?.ip(), IpAddr::V4(b));
    drop((one, two));
    assert!(group.refresh_group(&[], port).is_empty());
    Ok(())
}
#[cfg(unix)]
use std::os::unix::{
    io::{AsRawFd, FromRawFd, OwnedFd},
    net::UnixStream,
};

pub(super) enum Endpoint {
    Bound(TcpListener),
    #[cfg(windows)]
    Group(BTreeMap<Ipv4Addr, TcpListener>, std::cell::Cell<usize>),
    #[cfg(unix)]
    Routed(UnixStream, std::cell::RefCell<Option<UnixStream>>),
}
impl Endpoint {
    #[cfg(windows)]
    pub fn refresh_group(&mut self, addresses: &[Ipv4Addr], port: u16) -> Vec<Ipv4Addr> {
        let Self::Group(sockets, _) = self else {
            unreachable!()
        };
        sockets.retain(|ip, _| addresses.contains(ip));
        for &ip in addresses {
            if let std::collections::btree_map::Entry::Vacant(entry) = sockets.entry(ip) {
                if let Ok(socket) = TcpListener::bind((ip, port)) {
                    if socket.set_nonblocking(true).is_ok() {
                        entry.insert(socket);
                    }
                }
            }
        }
        sockets.keys().copied().collect()
    }
    pub fn open(ip: Ipv4Addr) -> Result<Self> {
        #[cfg(unix)]
        if std::env::args().any(|a| a == "--routed") {
            use std::io::{Read, Write};
            let path = "/run/mini-remote-login/desktop.sock";
            #[cfg(debug_assertions)]
            let path = std::env::var_os("MINI_REMOTE_TEST_SERVICE_DIR")
                .map(|p| std::path::PathBuf::from(p).join("desktop.sock"))
                .unwrap_or_else(|| path.into());
            let mut socket = UnixStream::connect(path)?;
            socket.set_read_timeout(Some(Duration::from_secs(3)))?;
            let role = if std::env::args().any(|a| a == "--background") {
                2
            } else {
                1
            };
            let mut hello = vec![role];
            hello.extend(ip.octets());
            socket.write_all(&hello)?;
            let mut ready = [0u8; 1];
            socket.read_exact(&mut ready)?;
            ensure!(ready == [1], "桌面未获得服务授权");
            socket.set_nonblocking(true)?;
            return Ok(Self::Routed(socket, Default::default()));
        }
        #[cfg(unix)]
        if std::env::args().any(|a| a == "--greeter") {
            if let Ok(fd) = std::env::var("MINI_REMOTE_ROUTE_FD") {
                let fd: i32 = fd.parse()?;
                ensure!(fd >= 3);
                let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
                ensure!(copy >= 0);
                let socket = unsafe { UnixStream::from_raw_fd(copy) };
                socket.set_nonblocking(true)?;
                return Ok(Self::Routed(socket, Default::default()));
            }
            if let Ok(fd) = std::env::var("MINI_REMOTE_LISTENER_FD") {
                let fd: i32 = fd.parse()?;
                ensure!(fd >= 3);
                // A duplicate belongs to the worker. The supervisor keeps its
                // listener throughout login and desktop transitions.
                let fd = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
                ensure!(fd >= 0);
                let socket = unsafe { TcpListener::from_raw_fd(fd) };
                ensure!(socket.local_addr()? == (ip, 47321).into());
                socket.set_nonblocking(true)?;
                return Ok(Self::Bound(socket));
            }
        }
        let socket = TcpListener::bind((ip, 47321))?;
        socket.set_nonblocking(true)?;
        Ok(Self::Bound(socket))
    }
    pub fn refuse_pending(&self) -> io::Result<()> {
        #[cfg(unix)]
        self.take_handoff();
        match self.accept() {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(e) => Err(e),
        }
    }
    #[cfg(unix)]
    pub fn take_handoff(&self) -> Option<UnixStream> {
        match self {
            Self::Routed(_, pending) => pending.take(),
            Self::Bound(_) => None,
        }
    }

    pub fn accept(&self) -> io::Result<(TcpStream, std::net::SocketAddr)> {
        match self {
            Self::Bound(s) => s.accept(),
            #[cfg(windows)]
            Self::Group(sockets, next) => {
                for (i, s) in sockets
                    .values()
                    .enumerate()
                    .cycle()
                    .skip(next.get())
                    .take(sockets.len())
                {
                    if let Ok(peer) = s.accept() {
                        next.set((i + 1) % sockets.len());
                        return Ok(peer);
                    }
                }
                Err(io::ErrorKind::WouldBlock.into())
            }
            #[cfg(unix)]
            Self::Routed(socket, pending) => {
                let (marker, fd) = receive(socket)?;
                if marker == b'H' {
                    // A local descriptor from the authenticated service route.
                    // Never parse a network prefix as a handoff.
                    use std::io::Read;
                    let mut session = [0u8; 64];
                    (&*socket).read_exact(&mut session)?;
                    let target = std::str::from_utf8(&session)
                        .map_err(|_| io::ErrorKind::InvalidData)?
                        .trim_end_matches('\0');
                    if target.is_empty() || Some(target) != crate::capture::login_session() {
                        return Err(io::ErrorKind::WouldBlock.into());
                    }
                    let local = UnixStream::from(fd);
                    if peer_uid(&local)? != peer_uid(socket)? {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    pending.replace(Some(local));
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                if marker != b'C' {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let s = TcpStream::from(fd);
                let addr = s.peer_addr()?;
                Ok((s, addr))
            }
        }
    }
}

#[cfg(unix)]
fn peer_uid(socket: &UnixStream) -> io::Result<libc::uid_t> {
    let mut cred = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // Both endpoints must originate from the same service account. Linux
    // records the creator credentials at socketpair/connect time.
    unsafe {
        if libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            cred.as_mut_ptr().cast(),
            &mut len,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        if len as usize != std::mem::size_of::<libc::ucred>() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(cred.assume_init().uid)
    }
}

#[cfg(unix)]
fn receive(socket: &UnixStream) -> io::Result<(u8, OwnedFd)> {
    // The server is in a systemd-owned directory, never a per-user path.
    let mut marker = 0u8;
    let mut iov = libc::iovec {
        iov_base: std::ptr::from_mut(&mut marker).cast(),
        iov_len: 1,
    };
    let mut control = [0usize; 8];
    unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = libc::CMSG_LEN(4) as _;
        let n = libc::recvmsg(socket.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC);
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 0 {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let c = libc::CMSG_FIRSTHDR(&msg);
        if c.is_null()
            || (*c).cmsg_level != libc::SOL_SOCKET
            || (*c).cmsg_type != libc::SCM_RIGHTS
            || (*c).cmsg_len != libc::CMSG_LEN(4) as usize
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let fd = OwnedFd::from_raw_fd(libc::CMSG_DATA(c).cast::<i32>().read_unaligned());
        if msg.msg_flags & libc::MSG_CTRUNC != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok((marker, fd))
    }
}
