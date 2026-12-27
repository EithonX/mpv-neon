use super::reader::{Prepared, Shared};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicPtr, Ordering},
};

type Ptr = *mut c_void;
type Open = unsafe extern "C" fn(Ptr, *const c_char, *mut Info) -> c_int;
type Register = unsafe extern "C" fn(Ptr, *const c_char, Ptr, Open) -> c_int;
type Hook = unsafe extern "C" fn(Ptr, u64, *const c_char, c_int) -> c_int;
type Continue = unsafe extern "C" fn(Ptr, u64) -> c_int;

#[repr(C)]
struct Info {
    cookie: Ptr,
    read: unsafe extern "C" fn(Ptr, *mut u8, u64) -> i64,
    seek: unsafe extern "C" fn(Ptr, i64) -> i64,
    size: unsafe extern "C" fn(Ptr) -> i64,
    close: unsafe extern "C" fn(Ptr),
    cancel: unsafe extern "C" fn(Ptr),
}

#[unsafe(no_mangle)]
pub static pfn_mpv_stream_cb_add_ro: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
#[unsafe(no_mangle)]
pub static pfn_mpv_hook_add: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
#[unsafe(no_mangle)]
pub static pfn_mpv_hook_continue: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

struct Ticket {
    owner: usize,
    uri: String,
    prepared: Prepared,
}
static PENDING: Mutex<Option<Ticket>> = Mutex::new(None);

pub struct Registration {
    handle: Ptr,
    resume: Continue,
}

impl Registration {
    pub fn new(handle: Ptr) -> Option<Self> {
        let register = pfn_mpv_stream_cb_add_ro.load(Ordering::Acquire);
        let hook = pfn_mpv_hook_add.load(Ordering::Acquire);
        let resume = pfn_mpv_hook_continue.load(Ordering::Acquire);
        if register.is_null() || hook.is_null() || resume.is_null() {
            return None;
        }
        // SAFETY: mpv's C plugin loader initializes these symbols before plugin entry.
        unsafe {
            let register: Register = std::mem::transmute(register);
            let hook: Hook = std::mem::transmute(hook);
            let resume: Continue = std::mem::transmute(resume);
            if register(handle, c"neonbuf".as_ptr(), handle, open) < 0
                || hook(handle, 0, c"on_load".as_ptr(), 30) < 0
            {
                return None;
            }
            Some(Self { handle, resume })
        }
    }
    pub fn offer(&self, prepared: Prepared) -> Option<String> {
        let uri = format!("neonbuf://{:032x}", super::nonce().ok()?);
        let mut locked = PENDING.lock().ok()?;
        if locked.is_some() {
            return None;
        }
        *locked = Some(Ticket {
            owner: self.handle as usize,
            uri: uri.clone(),
            prepared,
        });
        Some(uri)
    }
    pub fn clear(&self) {
        if let Ok(mut pending) = PENDING.lock() {
            pending.take_if(|t| t.owner == self.handle as usize);
        }
    }
    pub fn resume(&self, id: u64) {
        // SAFETY: run on the host's event loop with a live hook id.
        unsafe {
            (self.resume)(self.handle, id);
        }
    }
}

unsafe extern "C" fn open(owner: Ptr, uri: *const c_char, out: *mut Info) -> c_int {
    if uri.is_null() || out.is_null() {
        return -13;
    }
    // SAFETY: uri and out are supplied by mpv and valid for this call.
    let name = unsafe { CStr::from_ptr(uri) }.to_bytes();
    let Ok(mut pending) = PENDING.lock() else {
        return -13;
    };
    let Some(ticket) = pending.take_if(|t| t.owner == owner as usize && name == t.uri.as_bytes())
    else {
        return -13;
    };
    drop(pending);
    let Some(shared) = ticket.prepared.start() else {
        return -13;
    };
    let cookie = Arc::into_raw(shared).cast_mut().cast();
    unsafe {
        out.write(Info {
            cookie,
            read,
            seek,
            size,
            close,
            cancel,
        });
    }
    0
}

// The stream owns one strong reference through close. Cancel may run concurrently.
unsafe extern "C" fn read(ptr: Ptr, out: *mut u8, len: u64) -> i64 {
    if out.is_null() {
        return -1;
    }
    unsafe {
        (&*ptr.cast::<Shared>()).read(std::slice::from_raw_parts_mut(
            out,
            len.min(256 * 1024) as usize,
        ))
    }
}
unsafe extern "C" fn seek(ptr: Ptr, offset: i64) -> i64 {
    unsafe { (&*ptr.cast::<Shared>()).seek(offset) }
}
unsafe extern "C" fn size(ptr: Ptr) -> i64 {
    unsafe { (*ptr.cast::<Shared>()).size as i64 }
}
unsafe extern "C" fn cancel(ptr: Ptr) {
    unsafe { (&*ptr.cast::<Shared>()).cancel() }
}
unsafe extern "C" fn close(ptr: Ptr) {
    unsafe { Arc::from_raw(ptr.cast::<Shared>()).stop_and_join() }
}
