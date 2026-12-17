#![allow(non_camel_case_types, non_upper_case_globals, dead_code)]

use std::ffi::{CStr, CString, c_char, c_double, c_int, c_void};

pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_OSD_STRING: c_int = 2;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;
pub const MPV_FORMAT_NODE: c_int = 6;
pub const MPV_FORMAT_NODE_ARRAY: c_int = 7;
pub const MPV_FORMAT_NODE_MAP: c_int = 8;
pub const MPV_FORMAT_BYTE_ARRAY: c_int = 9;

pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_CLIENT_MESSAGE: c_int = 16;
pub const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
pub const MPV_EVENT_AUDIO_RECONFIG: c_int = 18;
pub const MPV_EVENT_SEEK: c_int = 20;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedMpvEvent {
    Shutdown,
    FileLoaded,
    EndFile,
    VideoReconfig,
    Seek,
    PlaybackRestart,
    PropertyChange(String),
    ClientMessage(Vec<String>),
    Other(c_int),
}

#[repr(C)]
pub struct MpvEvent {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEventProperty {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEventClientMessage {
    pub num_args: c_int,
    pub args: *const *const c_char,
}

#[repr(C)]
pub union MpvNodeUnion {
    pub string: *mut c_char,
    pub flag: c_int,
    pub int64: i64,
    pub double: c_double,
    pub list: *mut MpvNodeList,
    pub ba: *mut c_void,
}

#[repr(C)]
pub struct MpvNode {
    pub u: MpvNodeUnion,
    pub format: c_int,
}

#[repr(C)]
pub struct MpvNodeList {
    pub num: c_int,
    pub values: *mut MpvNode,
    pub keys: *mut *mut c_char,
}

type FnWaitEvent = unsafe extern "C" fn(*mut c_void, c_double) -> *mut MpvEvent;
type FnWakeup = unsafe extern "C" fn(*mut c_void);
type FnCommand = unsafe extern "C" fn(*mut c_void, *const *const c_char) -> c_int;
type FnCommandString = unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
type FnCommandNode = unsafe extern "C" fn(*mut c_void, *mut MpvNode, *mut MpvNode) -> c_int;
type FnSetPropertyString = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int;
type FnGetPropertyString = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char;
type FnGetProperty = unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int;
type FnObserveProperty = unsafe extern "C" fn(*mut c_void, u64, *const c_char, c_int) -> c_int;
type FnFree = unsafe extern "C" fn(*mut c_void);
type FnFreeNodeContents = unsafe extern "C" fn(*mut MpvNode);

// Windows mpv cplugins loader patches exported pfn_mpv_* globals before calling mpv_open_cplugin.
// AtomicPtr prevents LLVM/LTO from folding these globals to null or stripping them from exports.
#[cfg(target_os = "windows")]
pub mod win_symbols {
    use core::sync::atomic::AtomicPtr;
    use std::ffi::c_void;

    #[unsafe(no_mangle)]
    pub static pfn_mpv_client_api_version: AtomicPtr<c_void> =
        AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_client_name: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_wait_event: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_wakeup: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_request_event: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_request_log_messages: AtomicPtr<c_void> =
        AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_command: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_command_string: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_command_node: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_set_property: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_set_property_string: AtomicPtr<c_void> =
        AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_get_property: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_get_property_string: AtomicPtr<c_void> =
        AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_observe_property: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_unobserve_property: AtomicPtr<c_void> =
        AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_free: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_free_node_contents: AtomicPtr<c_void> =
        AtomicPtr::new(core::ptr::null_mut());
    #[unsafe(no_mangle)]
    pub static pfn_mpv_error_string: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
}

#[cfg(unix)]
unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

#[cfg(unix)]
fn rtld_default() -> *mut c_void {
    #[cfg(target_os = "macos")]
    {
        (-2isize) as *mut c_void
    }
    #[cfg(not(target_os = "macos"))]
    {
        core::ptr::null_mut()
    }
}

#[derive(Clone, Copy)]
pub struct MpvApi {
    wait_event: FnWaitEvent,
    wakeup: FnWakeup,
    command: FnCommand,
    command_string: FnCommandString,
    command_node: FnCommandNode,
    set_property_string: FnSetPropertyString,
    get_property_string: FnGetPropertyString,
    get_property: FnGetProperty,
    observe_property: FnObserveProperty,
    free: FnFree,
    free_node_contents: FnFreeNodeContents,
}

impl MpvApi {
    /// Resolves all required libmpv symbols from the host mpv process.
    ///
    /// # Safety
    /// Must only be called inside an active mpv host process after cplugin symbol injection.
    pub unsafe fn resolve() -> Option<Self> {
        unsafe {
            #[cfg(target_os = "windows")]
            macro_rules! load_fn {
                ($pfn:ident, $name:literal, $ty:ty) => {{
                    let ptr = win_symbols::$pfn.load(core::sync::atomic::Ordering::Acquire);
                    if ptr.is_null() {
                        return None;
                    }
                    core::mem::transmute::<*mut c_void, $ty>(ptr)
                }};
            }

            #[cfg(unix)]
            macro_rules! load_fn {
                ($pfn:ident, $name:literal, $ty:ty) => {{
                    let ptr = dlsym(
                        rtld_default(),
                        concat!($name, "\0").as_ptr() as *const c_char,
                    );
                    if ptr.is_null() {
                        return None;
                    }
                    core::mem::transmute::<*mut c_void, $ty>(ptr)
                }};
            }

            Some(Self {
                wait_event: load_fn!(pfn_mpv_wait_event, "mpv_wait_event", FnWaitEvent),
                wakeup: load_fn!(pfn_mpv_wakeup, "mpv_wakeup", FnWakeup),
                command: load_fn!(pfn_mpv_command, "mpv_command", FnCommand),
                command_string: load_fn!(
                    pfn_mpv_command_string,
                    "mpv_command_string",
                    FnCommandString
                ),
                command_node: load_fn!(pfn_mpv_command_node, "mpv_command_node", FnCommandNode),
                set_property_string: load_fn!(
                    pfn_mpv_set_property_string,
                    "mpv_set_property_string",
                    FnSetPropertyString
                ),
                get_property_string: load_fn!(
                    pfn_mpv_get_property_string,
                    "mpv_get_property_string",
                    FnGetPropertyString
                ),
                get_property: load_fn!(pfn_mpv_get_property, "mpv_get_property", FnGetProperty),
                observe_property: load_fn!(
                    pfn_mpv_observe_property,
                    "mpv_observe_property",
                    FnObserveProperty
                ),
                free: load_fn!(pfn_mpv_free, "mpv_free", FnFree),
                free_node_contents: load_fn!(
                    pfn_mpv_free_node_contents,
                    "mpv_free_node_contents",
                    FnFreeNodeContents
                ),
            })
        }
    }
}

pub struct MpvHandle {
    raw: *mut c_void,
    api: MpvApi,
}

// mpv_handle is thread-safe for wakeup calls; main handle stays on the cplugin event thread.
unsafe impl Send for MpvWakeup {}

#[derive(Clone, Copy)]
pub struct MpvWakeup {
    raw: *mut c_void,
    wakeup_fn: FnWakeup,
}

impl MpvWakeup {
    pub fn wakeup(&self) {
        if !self.raw.is_null() {
            unsafe { (self.wakeup_fn)(self.raw) };
        }
    }
}

impl MpvHandle {
    /// Wraps a raw mpv_handle after resolving host libmpv symbols.
    ///
    /// # Safety
    /// `raw` must be a valid `mpv_handle*` passed to `mpv_open_cplugin`.
    pub unsafe fn from_raw(raw: *mut c_void) -> Option<Self> {
        if raw.is_null() {
            return None;
        }
        let api = unsafe { MpvApi::resolve()? };
        Some(Self { raw, api })
    }

    pub fn waker(&self) -> MpvWakeup {
        MpvWakeup {
            raw: self.raw,
            wakeup_fn: self.api.wakeup,
        }
    }

    pub fn wait_event(&self, timeout_secs: f64) -> Option<OwnedMpvEvent> {
        let ev_ptr = unsafe { (self.api.wait_event)(self.raw, timeout_secs) };
        let ev = unsafe { ev_ptr.as_ref()? };
        Some(match ev.event_id {
            MPV_EVENT_SHUTDOWN => OwnedMpvEvent::Shutdown,
            MPV_EVENT_FILE_LOADED => OwnedMpvEvent::FileLoaded,
            MPV_EVENT_END_FILE => OwnedMpvEvent::EndFile,
            MPV_EVENT_VIDEO_RECONFIG => OwnedMpvEvent::VideoReconfig,
            MPV_EVENT_SEEK => OwnedMpvEvent::Seek,
            MPV_EVENT_PLAYBACK_RESTART => OwnedMpvEvent::PlaybackRestart,
            MPV_EVENT_PROPERTY_CHANGE => {
                OwnedMpvEvent::PropertyChange(unsafe { read_property_name(ev).unwrap_or_default() })
            }
            MPV_EVENT_CLIENT_MESSAGE => {
                OwnedMpvEvent::ClientMessage(unsafe { read_client_message(ev) })
            }
            other => OwnedMpvEvent::Other(other),
        })
    }

    pub fn observe_property(&self, userdata: u64, name: &str, format: c_int) -> c_int {
        let Ok(c_name) = CString::new(name) else {
            return -4;
        };
        unsafe { (self.api.observe_property)(self.raw, userdata, c_name.as_ptr(), format) }
    }

    pub fn command_string(&self, cmd: &str) -> c_int {
        let Ok(c_cmd) = CString::new(cmd) else {
            return -4;
        };
        unsafe { (self.api.command_string)(self.raw, c_cmd.as_ptr()) }
    }

    pub fn command(&self, args: &[&str]) -> c_int {
        let mut c_args: Vec<CString> = Vec::with_capacity(args.len());
        for a in args {
            let Ok(cs) = CString::new(*a) else {
                return -4;
            };
            c_args.push(cs);
        }
        let mut ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(core::ptr::null());
        unsafe { (self.api.command)(self.raw, ptrs.as_ptr()) }
    }

    pub fn command_node(&self, args: &[&str]) -> Option<serde_json::Value> {
        let mut c_args: Vec<CString> = Vec::with_capacity(args.len());
        for a in args {
            c_args.push(CString::new(*a).ok()?);
        }
        let mut nodes: Vec<MpvNode> = c_args
            .iter()
            .map(|cs| MpvNode {
                u: MpvNodeUnion {
                    string: cs.as_ptr() as *mut c_char,
                },
                format: MPV_FORMAT_STRING,
            })
            .collect();
        let mut list = MpvNodeList {
            num: nodes.len() as c_int,
            values: nodes.as_mut_ptr(),
            keys: core::ptr::null_mut(),
        };
        let mut arg_node = MpvNode {
            u: MpvNodeUnion { list: &mut list },
            format: MPV_FORMAT_NODE_ARRAY,
        };
        let mut result_node = MpvNode {
            u: MpvNodeUnion { int64: 0 },
            format: MPV_FORMAT_NONE,
        };

        let rc = unsafe { (self.api.command_node)(self.raw, &mut arg_node, &mut result_node) };
        if rc != 0 {
            return None;
        }
        let val = unsafe { node_to_json(&result_node) };
        unsafe { (self.api.free_node_contents)(&mut result_node) };
        Some(val)
    }

    pub fn set_property_string(&self, name: &str, value: &str) -> c_int {
        let (Ok(c_name), Ok(c_val)) = (CString::new(name), CString::new(value)) else {
            return -4;
        };
        unsafe { (self.api.set_property_string)(self.raw, c_name.as_ptr(), c_val.as_ptr()) }
    }

    pub fn get_property_string(&self, name: &str) -> Option<String> {
        let c_name = CString::new(name).ok()?;
        let ptr = unsafe { (self.api.get_property_string)(self.raw, c_name.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { (self.api.free)(ptr as *mut c_void) };
        Some(s)
    }

    pub fn get_property_i64(&self, name: &str) -> Option<i64> {
        let c_name = CString::new(name).ok()?;
        let mut val: i64 = 0;
        let rc = unsafe {
            (self.api.get_property)(
                self.raw,
                c_name.as_ptr(),
                MPV_FORMAT_INT64,
                (&mut val as *mut i64).cast(),
            )
        };
        if rc == 0 { Some(val) } else { None }
    }

    pub fn get_property_f64(&self, name: &str) -> Option<f64> {
        let c_name = CString::new(name).ok()?;
        let mut val: f64 = 0.0;
        let rc = unsafe {
            (self.api.get_property)(
                self.raw,
                c_name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut val as *mut f64).cast(),
            )
        };
        if rc == 0 { Some(val) } else { None }
    }

    pub fn get_property_flag(&self, name: &str) -> Option<bool> {
        let c_name = CString::new(name).ok()?;
        let mut val: c_int = 0;
        let rc = unsafe {
            (self.api.get_property)(
                self.raw,
                c_name.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut val as *mut c_int).cast(),
            )
        };
        if rc == 0 { Some(val != 0) } else { None }
    }

    pub fn get_property_json(&self, name: &str) -> Option<serde_json::Value> {
        let c_name = CString::new(name).ok()?;
        let mut node = MpvNode {
            u: MpvNodeUnion { int64: 0 },
            format: MPV_FORMAT_NONE,
        };
        let rc = unsafe {
            (self.api.get_property)(
                self.raw,
                c_name.as_ptr(),
                MPV_FORMAT_NODE,
                (&mut node as *mut MpvNode).cast(),
            )
        };
        if rc != 0 {
            return None;
        }
        let val = unsafe { node_to_json(&node) };
        unsafe { (self.api.free_node_contents)(&mut node) };
        Some(val)
    }

    pub fn expand_path(&self, path: &str) -> Option<String> {
        let val = self.command_node(&["expand-path", path])?;
        val.as_str().filter(|s| !s.is_empty()).map(str::to_string)
    }

    pub fn show_text(&self, text: &str, duration_ms: u32) {
        let dur = duration_ms.to_string();
        let _ = self.command(&["show-text", text, &dur]);
    }
}

unsafe fn node_to_json(node: &MpvNode) -> serde_json::Value {
    unsafe {
        match node.format {
            MPV_FORMAT_STRING | MPV_FORMAT_OSD_STRING => {
                let ptr = node.u.string;
                if ptr.is_null() {
                    serde_json::Value::Null
                } else {
                    serde_json::Value::String(CStr::from_ptr(ptr).to_string_lossy().into_owned())
                }
            }
            MPV_FORMAT_FLAG => serde_json::Value::Bool(node.u.flag != 0),
            MPV_FORMAT_INT64 => serde_json::Value::Number(node.u.int64.into()),
            MPV_FORMAT_DOUBLE => serde_json::Number::from_f64(node.u.double)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            MPV_FORMAT_NODE_ARRAY => {
                let list = node.u.list;
                if list.is_null() || (*list).num <= 0 || (*list).values.is_null() {
                    return serde_json::Value::Array(Vec::new());
                }
                let slice = core::slice::from_raw_parts((*list).values, (*list).num as usize);
                serde_json::Value::Array(slice.iter().map(|n| node_to_json(n)).collect())
            }
            MPV_FORMAT_NODE_MAP => {
                let list = node.u.list;
                if list.is_null()
                    || (*list).num <= 0
                    || (*list).values.is_null()
                    || (*list).keys.is_null()
                {
                    return serde_json::Value::Object(serde_json::Map::new());
                }
                let n = (*list).num as usize;
                let vals = core::slice::from_raw_parts((*list).values, n);
                let keys = core::slice::from_raw_parts((*list).keys, n);
                let mut map = serde_json::Map::with_capacity(n);
                for i in 0..n {
                    if !keys[i].is_null() {
                        let k = CStr::from_ptr(keys[i]).to_string_lossy().into_owned();
                        map.insert(k, node_to_json(&vals[i]));
                    }
                }
                serde_json::Value::Object(map)
            }
            _ => serde_json::Value::Null,
        }
    }
}

pub unsafe fn read_client_message(ev: &MpvEvent) -> Vec<String> {
    if ev.data.is_null() {
        return Vec::new();
    }
    unsafe {
        let msg = &*(ev.data as *const MpvEventClientMessage);
        if msg.num_args <= 0 || msg.args.is_null() {
            return Vec::new();
        }
        let slice = core::slice::from_raw_parts(msg.args, msg.num_args as usize);
        slice
            .iter()
            .filter_map(|&p| {
                if p.is_null() {
                    None
                } else {
                    Some(CStr::from_ptr(p).to_string_lossy().into_owned())
                }
            })
            .collect()
    }
}

pub unsafe fn read_property_name(ev: &MpvEvent) -> Option<String> {
    if ev.data.is_null() {
        return None;
    }
    unsafe {
        let prop = &*(ev.data as *const MpvEventProperty);
        if prop.name.is_null() {
            return None;
        }
        Some(CStr::from_ptr(prop.name).to_string_lossy().into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_struct_layouts_match_mpv_client_h_64bit() {
        use core::mem::{align_of, offset_of};
        assert_eq!(align_of::<MpvNode>(), 8);
        assert_eq!(offset_of!(MpvEvent, reply_userdata), 8);
        assert_eq!(offset_of!(MpvEvent, data), 16);
        assert_eq!(offset_of!(MpvEventProperty, data), 16);
        assert_eq!(offset_of!(MpvEventClientMessage, args), 8);
        assert_eq!(offset_of!(MpvNodeList, values), 8);
        assert_eq!(offset_of!(MpvNodeList, keys), 16);
        assert_eq!(offset_of!(MpvNode, format), 8);
        assert_eq!(core::mem::size_of::<MpvEvent>(), 24);
        assert_eq!(core::mem::size_of::<MpvNode>(), 16);
        assert_eq!(core::mem::size_of::<MpvNodeList>(), 24);
        assert_eq!(core::mem::size_of::<MpvEventProperty>(), 24);
        assert_eq!(core::mem::size_of::<MpvEventClientMessage>(), 16);
    }

    #[test]
    fn null_handle_returns_none_safely() {
        let handle = unsafe { MpvHandle::from_raw(core::ptr::null_mut()) };
        assert!(handle.is_none());
    }
}
