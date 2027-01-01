//! macOS remembers in which folders something changed, also while nobody was looking. So the index only reads those again.

use super::Order;
use crossbeam_channel::Sender;
use dispatch2::DispatchQueue;
use objc2_core_foundation::{CFArray, CFRetained, CFString, CFUUID};
use objc2_core_services::*;
use std::ffi::{CStr, OsStr, c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

/// Changes are told together after so many seconds.
const PAUSE: f64 = 10.;

pub struct Events {
    stream: FSEventStreamRef,
    /// The system holds a pointer to it for as long as the stream is there.
    _orders: Box<Sender<Order>>,
}

// SAFETY: the stream may be stopped from any thread, and only its owner can do so.
unsafe impl Send for Events {}

unsafe extern "C-unwind" fn heard(
    _: ConstFSEventStreamRef,
    orders: *mut c_void,
    count: usize,
    paths: NonNull<c_void>,
    flags: NonNull<FSEventStreamEventFlags>,
    ids: NonNull<FSEventStreamEventId>,
) {
    // SAFETY: the stream was made with a pointer to this, and hands over three lists of the same length.
    let (orders, paths, flags, ids) = unsafe {
        (
            &*orders.cast::<Sender<Order>>(),
            std::slice::from_raw_parts(paths.as_ptr().cast::<*const c_char>(), count),
            std::slice::from_raw_parts(flags.as_ptr(), count),
            std::slice::from_raw_parts(ids.as_ptr(), count),
        )
    };
    let mut dirs = Vec::with_capacity(count);
    let mut upto = 0;
    for ((path, flags), id) in paths.iter().zip(flags).zip(ids) {
        upto = upto.max(*id);
        if flags & kFSEventStreamEventFlagHistoryDone != 0 {
            continue;
        }
        // SAFETY: each is a text that ends with a zero.
        let path = unsafe { CStr::from_ptr(*path) }.to_bytes();
        let path = if path.len() > 1 { path.strip_suffix(b"/").unwrap_or(path) } else { path };
        // Too much happened to tell each folder, so all below this one has to be read.
        let deep = flags & kFSEventStreamEventFlagMustScanSubDirs != 0;
        dirs.push((PathBuf::from(OsStr::from_bytes(path)), deep));
    }
    let _ = orders.send(Order::Changed { dirs, upto });
}

impl Events {
    /// Tells of changes from `since` on, a number that came with earlier ones, or from now on.
    pub fn start(dirs: &[PathBuf], since: Option<u64>, orders: Sender<Order>) -> Option<Self> {
        let paths: Vec<CFRetained<CFString>> =
            dirs.iter().filter_map(|d| Some(CFString::from_str(d.to_str()?))).collect();
        let paths = CFArray::from_retained_objects(&paths);
        let orders = Box::new(orders);
        let mut context = FSEventStreamContext {
            version: 0,
            info: std::ptr::from_ref(&*orders).cast_mut().cast(),
            retain: None,
            release: None,
            copyDescription: None,
        };
        // SAFETY: the context is copied, and what it points to lives as long as the stream. See `drop`.
        unsafe {
            let stream = FSEventStreamCreate(
                None,
                Some(heard),
                &mut context,
                paths.as_opaque(),
                since.unwrap_or(kFSEventStreamEventIdSinceNow),
                PAUSE,
                kFSEventStreamCreateFlagNone,
            );
            if stream.is_null() {
                return None;
            }
            let this = Self { stream, _orders: orders };
            FSEventStreamSetDispatchQueue(stream, Some(&DispatchQueue::new("fyi.shesha.yonder.index", None)));
            FSEventStreamStart(stream).then_some(this)
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        // SAFETY: it was made by `start`, and nobody else ends it. After this nothing is told any more.
        unsafe {
            FSEventStreamStop(self.stream);
            FSEventStreamInvalidate(self.stream);
            FSEventStreamRelease(self.stream);
        }
    }
}

/// The number of the last change so far
pub fn now() -> u64 {
    // SAFETY: takes nothing and only reads a number.
    unsafe { FSEventsGetCurrentEventId() }
}

/// Which record of changes a disk has. With another one, old numbers mean nothing.
pub fn record(dir: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let disk = std::fs::metadata(dir).ok()?.dev();
    // SAFETY: only asks about a disk by its number.
    let id = unsafe { FSEventsCopyUUIDForDevice(disk as _) }?;
    CFUUID::new_string(None, Some(&id)).map(|s| s.to_string())
}
