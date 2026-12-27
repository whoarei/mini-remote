//! A stream has one producer and possibly several waiting subscribers.
//! The shared stream clears this manual-reset event before taking a frame.
use std::{
    os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    sync::Arc,
};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent};

#[derive(Clone, Default)]
pub struct FrameReady(Option<Arc<OwnedHandle>>);

impl FrameReady {
    pub fn create() -> Self {
        let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        // Without an event the ordinary bounded peer wait still polls video.
        Self((!h.is_null()).then(|| Arc::new(unsafe { OwnedHandle::from_raw_handle(h) })))
    }

    pub fn handle(&self) -> Option<BorrowedHandle<'_>> {
        self.0.as_deref().map(AsHandle::as_handle)
    }

    pub fn signal(&self) {
        if let Some(h) = self.handle() {
            unsafe { SetEvent(h.as_raw_handle()) };
        }
    }

    pub fn reset(&self) {
        if let Some(h) = self.handle() {
            unsafe { ResetEvent(h.as_raw_handle()) };
        }
    }
}

#[cfg(test)]
#[test]
fn ready_is_shared_until_the_stream_polls() {
    use windows_sys::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::WaitForSingleObject,
    };
    let producer = FrameReady::create();
    let subscriber = producer.clone();
    let other = producer.clone();
    let poll =
        |r: &FrameReady| unsafe { WaitForSingleObject(r.handle().unwrap().as_raw_handle(), 0) };
    assert_eq!(poll(&subscriber), WAIT_TIMEOUT);
    producer.signal();
    assert_eq!(poll(&subscriber), WAIT_OBJECT_0);
    assert_eq!(poll(&other), WAIT_OBJECT_0);
    subscriber.reset();
    drop(producer);
    assert_eq!(poll(&other), WAIT_TIMEOUT);
    assert!(FrameReady::default().handle().is_none());
}
