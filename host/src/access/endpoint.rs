//! One service port. Interactive agents only consume accepted sockets.
use super::*;
#[cfg(unix)]
use std::os::unix::{
    io::{AsRawFd, FromRawFd},
    net::UnixStream,
};

pub(super) enum Endpoint {
    Bound(TcpListener),
    #[cfg(windows)]
    Routed,
    #[cfg(unix)]
    Routed(UnixStream),
}
impl Endpoint {
    pub fn open(ip: Ipv4Addr) -> Result<Self> {
        if std::env::args().any(|a| a == "--routed") {
            #[cfg(windows)]
            {
                extern "C" {
                    fn win_route_attach(ip: u32) -> bool;
                }
                ensure!(unsafe { win_route_attach(ip.into()) }, "远控服务暂不可用");
                return Ok(Self::Routed);
            }
            #[cfg(unix)]
            {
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
                return Ok(Self::Routed(socket));
            }
        }
        #[cfg(unix)]
        if std::env::args().any(|a| a == "--greeter") {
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
        match self.accept() {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub fn accept(&self) -> io::Result<(TcpStream, std::net::SocketAddr)> {
        let s = match self {
            Self::Bound(s) => return s.accept(),
            #[cfg(windows)]
            Self::Routed => {
                use std::os::windows::io::FromRawSocket;
                extern "C" {
                    fn win_route_receive() -> isize;
                }
                match unsafe { win_route_receive() } {
                    -1 => return Err(io::ErrorKind::BrokenPipe.into()),
                    0 => return Err(io::ErrorKind::WouldBlock.into()),
                    n => unsafe { TcpStream::from_raw_socket(n as _) },
                }
            }
            #[cfg(unix)]
            Self::Routed(socket) => receive(socket)?,
        };
        let addr = s.peer_addr()?;
        Ok((s, addr))
    }
}

#[cfg(unix)]
fn receive(socket: &UnixStream) -> io::Result<TcpStream> {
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
        msg.msg_controllen = libc::CMSG_SPACE(4) as _;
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
        Ok(TcpStream::from_raw_fd(
            libc::CMSG_DATA(c).cast::<i32>().read_unaligned(),
        ))
    }
}
