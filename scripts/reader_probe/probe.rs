// Disposable single-core mpv 0.42 test process. Never linked into Neon.
mod range;
mod reader;
use reader::{CAPACITY, Ring};
use std::ffi::{CStr, c_char, c_int, c_ulong, c_void};
use std::io::{Cursor, Read, Seek};
trait Source: Read + Seek + Send {}
impl<T: Read + Seek + Send> Source for T {}
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

type Ptr = *mut c_void;
type Open = unsafe extern "C" fn(Ptr, *const c_char, *mut Info) -> c_int;
#[repr(C)]
struct Info {
    cookie: Ptr,
    read: unsafe extern "C" fn(Ptr, *mut u8, u64) -> i64,
    seek: extern "C" fn(Ptr, i64) -> i64,
    size: extern "C" fn(Ptr) -> i64,
    close: extern "C" fn(Ptr),
    cancel: extern "C" fn(Ptr),
}
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
static mut pfn_mpv_stream_cb_add_ro: Option<
    unsafe extern "C" fn(Ptr, *const c_char, Ptr, Open) -> c_int,
> = None;
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
static mut pfn_mpv_client_api_version: Option<unsafe extern "C" fn() -> c_ulong> = None;
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
static mut pfn_mpv_wait_event: Option<unsafe extern "C" fn(Ptr, f64) -> *const c_int> = None;

struct Session {
    file: Ring<Box<dyn Source>>,
    blocked: bool,
}
static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static CLAIMED: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);

extern "C" fn cancel(_: Ptr) {
    CANCEL.store(true, Ordering::Release);
}
extern "C" fn close(_: Ptr) {
    cancel(std::ptr::null_mut());
    if let Ok(mut state) = SESSION.lock()
        && let Some(s) = state.take()
    {
        let mut log = std::io::stderr().lock();
        use std::io::Write;
        let _ = writeln!(
            log,
            "PROBE_CLOSE bytes={} hits={} fills={} limit={}",
            s.file.footprint().unwrap_or(0),
            s.file.hits,
            s.file.fills,
            CAPACITY
        );
    }
}
extern "C" fn size(_: Ptr) -> i64 {
    SESSION
        .lock()
        .ok()
        .and_then(|s| s.as_ref().map(|v| v.file.size as i64))
        .unwrap_or(-1)
}
extern "C" fn seek(_: Ptr, pos: i64) -> i64 {
    if CANCEL.load(Ordering::Acquire) {
        return -1;
    }
    SESSION
        .lock()
        .ok()
        .and_then(|mut s| s.as_mut().map(|v| v.file.seek(pos)))
        .unwrap_or(-1)
}
unsafe extern "C" fn read(_: Ptr, buf: *mut u8, n: u64) -> i64 {
    if buf.is_null() {
        return -1;
    }
    let Ok(mut state) = SESSION.lock() else {
        return -1;
    };
    let Some(s) = state.as_mut() else { return -1 };
    while s.blocked && !CANCEL.load(Ordering::Acquire) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    if CANCEL.load(Ordering::Acquire) {
        return -1;
    }
    // SAFETY: mpv supplies n writable bytes. Keep the borrow within this call.
    let dst = unsafe { std::slice::from_raw_parts_mut(buf, n.min(16384) as usize) };
    match s.file.read(dst) {
        Ok(n) if !CANCEL.load(Ordering::Acquire) => n as i64,
        _ => {
            CANCEL.store(true, Ordering::Release);
            -1
        }
    }
}
unsafe extern "C" fn open(_: Ptr, uri: *const c_char, out: *mut Info) -> c_int {
    if uri.is_null() || out.is_null() {
        return -13;
    }
    let Ok(token) = std::env::var("PROBE_TOKEN") else {
        return -13;
    };
    if unsafe { CStr::from_ptr(uri) }.to_bytes() != format!("neonprobe://{token}").as_bytes()
        || CLAIMED.swap(true, Ordering::AcqRel)
    {
        return -13;
    }
    let Some(session) = fixture() else {
        return -13;
    };
    let Ok(mut state) = SESSION.lock() else {
        return -13;
    };
    *state = Some(session);
    unsafe {
        out.write(Info {
            cookie: std::ptr::null_mut(),
            read,
            seek,
            size,
            close,
            cancel,
        });
    }
    0
}

fn fixture() -> Option<Session> {
    let token = std::env::var("PROBE_TOKEN").ok()?;
    if token.len() != 32 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let (source, size): (Box<dyn Source>, u64) = if let Some(port) = std::env::var_os("PROBE_PORT")
    {
        let (remote, size) = range::Remote::connect(port.to_str()?.parse().ok()?).ok()?;
        (Box::new(remote), size)
    } else {
        let path = std::env::var_os("PROBE_PATH")?;
        let meta = std::fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > 16 << 20 {
            return None;
        }
        let data = std::fs::read(path).ok()?;
        let size = data.len() as u64;
        (Box::new(Cursor::new(data)), size)
    };
    let temp = std::env::var_os("PROBE_DISK")?;
    let disk = std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&temp)
        .ok()?;
    std::fs::remove_file(temp).ok()?;
    Some(Session {
        file: Ring::new(source, size, disk),
        blocked: std::env::var_os("PROBE_BLOCK").is_some(),
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mpv_open_cplugin(ctx: Ptr) -> c_int {
    // SAFETY: mpv patches these pointers before calling its plugin entry point.
    let (Some(api), Some(add), Some(wait)) = (unsafe {
        (
            pfn_mpv_client_api_version,
            pfn_mpv_stream_cb_add_ro,
            pfn_mpv_wait_event,
        )
    }) else {
        return -1;
    };
    if unsafe { api() } != 0x20006 {
        return -1;
    }
    if unsafe { add(ctx, c"neonprobe".as_ptr(), std::ptr::null_mut(), open) } < 0 {
        return -1;
    }
    loop {
        let ev = unsafe { wait(ctx, -1.) };
        if ev.is_null() || unsafe { *ev } == 1 {
            break;
        }
    }
    cancel(ctx);
    0
}
