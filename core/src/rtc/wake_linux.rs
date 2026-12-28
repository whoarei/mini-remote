//! A counter coalesces notifications without blocking a media or input producer.
//! Reads drain the counter, never the work queue. The 3 ms timeout is still
//! needed for RTCP recovery, timers, cancellation and older integrations.
use std::{
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
    sync::Arc,
};

#[derive(Clone, Default)]
pub struct FrameReady(Option<Arc<OwnedFd>>);

impl FrameReady {
    pub fn create() -> Self {
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        Self((fd >= 0).then(|| Arc::new(unsafe { OwnedFd::from_raw_fd(fd) })))
    }

    pub fn handle(&self) -> Option<BorrowedFd<'_>> {
        self.0.as_deref().map(AsFd::as_fd)
    }

    pub fn signal(&self) {
        if let Some(fd) = self.handle() {
            // A full counter is already readable.
            unsafe { libc::eventfd_write(fd.as_raw_fd(), 1) };
        }
    }
}

pub(super) fn wait(network: i32, local: Option<BorrowedFd<'_>>, ms: u32) {
    let mut fds = [network, local.map_or(-1, |fd| fd.as_raw_fd())].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    // Owners keep both descriptors alive for the call. poll ignores -1.
    let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, ms as i32) };
    if n > 0 {
        for p in fds {
            if p.revents & libc::POLLIN != 0 {
                let mut counter = 0;
                unsafe { libc::eventfd_read(p.fd, &mut counter) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coalesces_and_wakes_on_either_source() {
        let network = FrameReady::create();
        let local = FrameReady::create();
        let fd = network.handle().unwrap().as_raw_fd();
        let pending = |event: &FrameReady| {
            let mut p = libc::pollfd {
                fd: event.handle().unwrap().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            unsafe { libc::poll(&mut p, 1, 0) == 1 }
        };
        for signal in [&local, &network] {
            signal.signal();
            signal.signal();
            assert!(pending(signal));
            wait(fd, local.handle(), 0);
            assert!(!pending(signal));
        }
        let tx = local.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(5));
            tx.signal();
        });
        wait(-1, local.handle(), 1000);
        thread.join().unwrap();
        assert!(!pending(&local));
    }
}
