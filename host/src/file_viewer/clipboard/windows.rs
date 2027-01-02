use super::*;
use std::ffi::c_void;
use std::slice;

#[repr(C)]
struct Entry {
    name: *const u16,
    size: u64,
}

extern "C" {
    fn viewer_publish_files(
        entries: *const Entry,
        count: usize,
        before: u32,
        context: *const c_void,
        active: unsafe extern "C" fn(*const c_void) -> bool,
        read: unsafe extern "C" fn(*const c_void, usize, u64, *mut u8, usize) -> bool,
        published: unsafe extern "C" fn(*const c_void),
    ) -> i32;
}

// All callbacks execute on the publishing STA. The native provider invalidates
// its context before the call returns, including streams retained by a target.
struct Context {
    files: Arc<Selection>,
    events: Sender<Event>,
}

unsafe extern "C" fn active(ctx: *const c_void) -> bool {
    let provider = unsafe { &*ctx.cast::<Context>() };
    provider.files.available()
}

unsafe extern "C" fn read(
    ctx: *const c_void,
    index: usize,
    offset: u64,
    out: *mut u8,
    len: usize,
) -> bool {
    let provider = unsafe { &*ctx.cast::<Context>() };
    let buf = unsafe { slice::from_raw_parts_mut(out, len) };
    provider
        .files
        .read(index, offset, buf)
        .is_ok_and(|n| n == len)
}

unsafe extern "C" fn published(ctx: *const c_void) {
    let provider = unsafe { &*ctx.cast::<Context>() };
    let _ = provider.events.send(Event::Ready(Vec::new()));
}

pub(super) fn publish(files: Arc<Selection>, tx: Sender<Event>, sequence: u32) {
    let labels = names(&files)
        .iter()
        .map(|name| name.encode_utf16().chain([0]).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let entries = files
        .items()
        .iter()
        .zip(&labels)
        .map(|((_, size), name)| Entry {
            name: name.as_ptr(),
            size: *size,
        })
        .collect::<Vec<_>>();
    let context = Context { files, events: tx };
    let result = unsafe {
        viewer_publish_files(
            entries.as_ptr(),
            entries.len(),
            sequence,
            (&context as *const Context).cast(),
            active,
            read,
            published,
        )
    };
    let _ = context.events.send(if result == 0 {
        Event::Manual
    } else {
        Event::Lost
    });
}
