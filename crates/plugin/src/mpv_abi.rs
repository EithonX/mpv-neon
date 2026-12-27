#![allow(non_camel_case_types, non_upper_case_globals)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_double, c_int, c_ulong, c_void};
use std::time::{Duration, Instant};

pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_OSD_STRING: c_int = 2;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;
pub const MPV_FORMAT_NODE: c_int = 6;
pub const MPV_FORMAT_NODE_ARRAY: c_int = 7;
pub const MPV_FORMAT_NODE_MAP: c_int = 8;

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

#[derive(Debug, Clone, PartialEq)]
pub enum OwnedMpvEvent {
    Timeout,
    Shutdown,
    FileLoaded,
    StartFile(Option<i64>),
    LoadHook(u64),
    AfterEndHook(u64),
    EndFile,
    VideoReconfig,
    AudioReconfig,
    Seek,
    PlaybackRestart,
    PropertyChange(String),
    HistoryPosition(f64),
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

type FnClientApiVersion = unsafe extern "C" fn() -> c_ulong;
type FnWaitEvent = unsafe extern "C" fn(*mut c_void, c_double) -> *mut MpvEvent;
type FnWakeup = unsafe extern "C" fn(*mut c_void);
type FnCommand = unsafe extern "C" fn(*mut c_void, *const *const c_char) -> c_int;
type FnCommandNode = unsafe extern "C" fn(*mut c_void, *mut MpvNode, *mut MpvNode) -> c_int;
type FnSetPropertyString = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int;
type FnGetPropertyString = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char;
type FnGetProperty = unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int;
type FnObserveProperty = unsafe extern "C" fn(*mut c_void, u64, *const c_char, c_int) -> c_int;
type FnFree = unsafe extern "C" fn(*mut c_void);
type FnFreeNodeContents = unsafe extern "C" fn(*mut MpvNode);

type FnHookAdd = unsafe extern "C" fn(*mut c_void, u64, *const c_char, c_int) -> c_int;
type FnHookContinue = unsafe extern "C" fn(*mut c_void, u64) -> c_int;

#[unsafe(no_mangle)]
pub static pfn_mpv_hook_add: std::sync::atomic::AtomicPtr<c_void> =
    std::sync::atomic::AtomicPtr::new(core::ptr::null_mut());
#[unsafe(no_mangle)]
pub static pfn_mpv_hook_continue: std::sync::atomic::AtomicPtr<c_void> =
    std::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

const AFTER_END_HOOK: u64 = 1;

pub struct FileHook {
    handle: *mut c_void,
    resume: FnHookContinue,
}

impl FileHook {
    fn register(handle: *mut c_void, tag: u64, name: &CStr, priority: c_int) -> Option<Self> {
        use std::sync::atomic::Ordering;
        let add = pfn_mpv_hook_add.load(Ordering::Acquire);
        let resume = pfn_mpv_hook_continue.load(Ordering::Acquire);
        if add.is_null() || resume.is_null() {
            return None;
        }
        // SAFETY: mpv initializes the exported API pointers before plugin entry.
        unsafe {
            let add: FnHookAdd = core::mem::transmute(add);
            let resume: FnHookContinue = core::mem::transmute(resume);
            (add(handle, tag, name.as_ptr(), priority) >= 0).then_some(Self { handle, resume })
        }
    }

    pub fn load(handle: *mut c_void) -> Option<Self> {
        Self::register(handle, 0, c"on_load", 30)
    }

    pub fn after_end(handle: *mut c_void) -> Option<Self> {
        Self::register(handle, AFTER_END_HOOK, c"on_after_end_file", 30)
    }

    pub fn resume(&self, id: u64) {
        // SAFETY: invoked from the host event loop with the live hook ID.
        if unsafe { (self.resume)(self.handle, id) } < 0 {
            eprintln!("neon: could not continue mpv file hook");
        }
    }
}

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

pub const MIN_CLIENT_API_VERSION: c_ulong = (2 << 16) | 6;

pub fn client_api_supported(raw: c_ulong) -> bool {
    raw >> 16 == 2 && raw >= MIN_CLIENT_API_VERSION
}

pub fn client_api_version_parts(raw: c_ulong) -> (c_ulong, c_ulong) {
    (raw >> 16, raw & 0xffff)
}

#[derive(Clone, Copy)]
pub struct MpvApi {
    client_api_version: FnClientApiVersion,
    wait_event: FnWaitEvent,
    wakeup: FnWakeup,
    command: FnCommand,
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
        // SAFETY: caller guarantees an active mpv host; each non-null symbol has its declared libmpv signature.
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
                        concat!($name, "\0").as_ptr().cast::<c_char>(),
                    );
                    if ptr.is_null() {
                        return None;
                    }
                    core::mem::transmute::<*mut c_void, $ty>(ptr)
                }};
            }

            Some(Self {
                client_api_version: load_fn!(
                    pfn_mpv_client_api_version,
                    "mpv_client_api_version",
                    FnClientApiVersion
                ),
                wait_event: load_fn!(pfn_mpv_wait_event, "mpv_wait_event", FnWaitEvent),
                wakeup: load_fn!(pfn_mpv_wakeup, "mpv_wakeup", FnWakeup),
                command: load_fn!(pfn_mpv_command, "mpv_command", FnCommand),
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

#[derive(Default)]
pub struct PropertyHealth {
    failures: u64,
    last_failure: Option<String>,
    last_logged_at: Option<Instant>,
    suppressed: u64,
}

impl PropertyHealth {
    pub fn record(&mut self, name: &str, rc: c_int, now: Instant) -> Option<String> {
        if rc == 0 {
            return None;
        }
        self.failures += 1;
        self.last_failure = Some(format!("{name} (mpv error {rc})"));
        let due = self
            .last_logged_at
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(60));
        if !due {
            self.suppressed += 1;
            return None;
        }
        self.last_logged_at = Some(now);
        let suppressed = std::mem::take(&mut self.suppressed);
        Some(if suppressed > 0 {
            format!(
                "neon: set_property {name} failed (mpv error {rc}); {suppressed} more failures suppressed, {} total",
                self.failures
            )
        } else {
            format!(
                "neon: set_property {name} failed (mpv error {rc}); {} total",
                self.failures
            )
        })
    }

    pub fn failures(&self) -> u64 {
        self.failures
    }

    pub fn last_failure(&self) -> Option<String> {
        self.last_failure.clone()
    }
}

const MANAGED_PROPERTIES: &[&str] = &[
    "glsl-shaders",
    "scale",
    "cscale",
    "dscale",
    "linear-downscaling",
    "deband",
    "af",
    "interpolation",
    "video-sync",
    "tscale",
    "sid",
    "secondary-sid",
    "sub-visibility",
    "secondary-sub-visibility",
    "force-media-title",
    "cache-on-disk",
    "demuxer-max-bytes",
    "demuxer-max-back-bytes",
    "cache-secs",
    "demuxer-cache-dir",
];

#[derive(Default)]
pub struct TrackedProperties {
    initial: HashMap<String, Option<String>>,
    current: HashMap<String, String>,
}

impl TrackedProperties {
    pub fn note_initial(&mut self, name: &str, value: Option<String>) {
        if MANAGED_PROPERTIES.contains(&name) {
            self.initial.entry(name.to_string()).or_insert(value);
        }
    }

    pub fn note_set(&mut self, name: &str, value: &str) {
        if MANAGED_PROPERTIES.contains(&name) {
            self.current.insert(name.to_string(), value.to_string());
        }
    }

    pub fn overridden(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .current
            .iter()
            .filter(|(name, value)| self.initial.get(*name) != Some(&Some((*value).clone())))
            .map(|(name, _)| name.clone())
            .collect();
        names.sort();
        names
    }

    pub fn restore_value(&self, name: &str) -> Option<String> {
        self.initial.get(name).cloned().flatten()
    }

    /// Returns the saved pre-write value only if the currently observed mpv
    /// property still matches the last value Neon applied (ownership check).
    pub fn restore_if_still_owned(&self, name: &str, observed: Option<&str>) -> Option<String> {
        let applied = self.current.get(name)?;
        if observed == Some(applied.as_str()) {
            self.restore_value(name)
        } else {
            None
        }
    }
}

pub struct MpvHandle {
    raw: *mut c_void,
    api: MpvApi,
    health: RefCell<PropertyHealth>,
    tracked: RefCell<TrackedProperties>,
    user_options: RefCell<crate::option_ownership::UserOptions>,
}

// SAFETY: libmpv documents mpv_wakeup as thread-safe; only the handle and that fn pointer are shared.
unsafe impl Send for MpvWakeup {}

#[derive(Clone, Copy)]
pub struct MpvWakeup {
    raw: *mut c_void,
    wakeup_fn: FnWakeup,
}

impl MpvWakeup {
    #[cfg(test)]
    pub(crate) fn from_test(
        raw: *mut c_void,
        wakeup_fn: unsafe extern "C" fn(*mut c_void),
    ) -> Self {
        Self { raw, wakeup_fn }
    }

    pub fn wakeup(&self) {
        if !self.raw.is_null() {
            // SAFETY: raw is the non-null live handle from from_raw; mpv_wakeup may be called from any thread.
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
        // SAFETY: caller guarantees raw is a valid handle inside the active mpv host.
        let api = unsafe { MpvApi::resolve()? };
        Some(Self {
            raw,
            api,
            health: RefCell::new(PropertyHealth::default()),
            tracked: RefCell::new(TrackedProperties::default()),
            user_options: RefCell::new(crate::option_ownership::UserOptions::default()),
        })
    }

    pub fn client_api_version(&self) -> c_ulong {
        // SAFETY: resolved libmpv fn taking no arguments, callable while the host is active.
        unsafe { (self.api.client_api_version)() }
    }

    pub fn waker(&self) -> MpvWakeup {
        MpvWakeup {
            raw: self.raw,
            wakeup_fn: self.api.wakeup,
        }
    }

    pub fn wait_event(&self, timeout_secs: f64) -> Result<OwnedMpvEvent, ()> {
        // SAFETY: raw is valid for the plugin lifetime; the event is borrowed until the next wait and copied out here.
        let ev_ptr = unsafe { (self.api.wait_event)(self.raw, timeout_secs) };
        unsafe { decode_event(ev_ptr.as_ref()) }
    }
}

/// # Safety
/// `ev` must come from `mpv_wait_event`, so its data payload matches `event_id`.
unsafe fn decode_event(ev: Option<&MpvEvent>) -> Result<OwnedMpvEvent, ()> {
    let ev = ev.ok_or(())?;
    Ok(match ev.event_id {
        25 if !ev.data.is_null() => {
            #[repr(C)]
            struct Hook {
                name: *const c_char,
                id: u64,
            }
            // SAFETY: MPV_EVENT_HOOK carries a borrowed mpv_event_hook.
            let id = unsafe { (*ev.data.cast::<Hook>()).id };
            if ev.reply_userdata == AFTER_END_HOOK {
                OwnedMpvEvent::AfterEndHook(id)
            } else {
                OwnedMpvEvent::LoadHook(id)
            }
        }
        MPV_EVENT_NONE => OwnedMpvEvent::Timeout,
        MPV_EVENT_SHUTDOWN => OwnedMpvEvent::Shutdown,
        MPV_EVENT_START_FILE => {
            // SAFETY: mpv_event_start_file carries the signed playlist entry ID.
            let entry = (!ev.data.is_null()).then(|| unsafe { *ev.data.cast::<i64>() });
            OwnedMpvEvent::StartFile(entry.filter(|id| *id > 0))
        }
        MPV_EVENT_FILE_LOADED => OwnedMpvEvent::FileLoaded,
        MPV_EVENT_END_FILE => OwnedMpvEvent::EndFile,
        MPV_EVENT_VIDEO_RECONFIG => OwnedMpvEvent::VideoReconfig,
        MPV_EVENT_AUDIO_RECONFIG => OwnedMpvEvent::AudioReconfig,
        MPV_EVENT_SEEK => OwnedMpvEvent::Seek,
        MPV_EVENT_PLAYBACK_RESTART => OwnedMpvEvent::PlaybackRestart,
        // SAFETY: caller guarantees the data payload matches event_id per libmpv.
        MPV_EVENT_PROPERTY_CHANGE => {
            let name = unsafe { read_property_name(ev).unwrap_or_default() };
            if name == "time-pos" && !ev.data.is_null() {
                // SAFETY: mpv reports the actual format and supplies a double
                // pointer only for available observations of MPV_FORMAT_DOUBLE.
                let prop = unsafe { &*ev.data.cast::<MpvEventProperty>() };
                if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() {
                    return Ok(OwnedMpvEvent::HistoryPosition(unsafe {
                        *prop.data.cast::<f64>()
                    }));
                }
            }
            OwnedMpvEvent::PropertyChange(name)
        }
        MPV_EVENT_CLIENT_MESSAGE => {
            OwnedMpvEvent::ClientMessage(unsafe { read_client_message(ev) })
        }
        other => OwnedMpvEvent::Other(other),
    })
}

impl MpvHandle {
    pub fn observe_property(&self, userdata: u64, name: &str, format: c_int) -> c_int {
        let Ok(c_name) = CString::new(name) else {
            return -4;
        };
        // SAFETY: raw is valid; c_name lives for the call.
        unsafe { (self.api.observe_property)(self.raw, userdata, c_name.as_ptr(), format) }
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
        // SAFETY: raw is valid; ptrs is null-terminated and borrows c_args, which live for the call.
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
                    string: cs.as_ptr().cast_mut(),
                },
                format: MPV_FORMAT_STRING,
            })
            .collect();
        let mut list = MpvNodeList {
            num: c_int::try_from(nodes.len()).unwrap_or(c_int::MAX),
            values: nodes.as_mut_ptr(),
            keys: core::ptr::null_mut(),
        };
        let mut arg_node = MpvNode {
            u: MpvNodeUnion {
                list: &raw mut list,
            },
            format: MPV_FORMAT_NODE_ARRAY,
        };
        let mut result_node = MpvNode {
            u: MpvNodeUnion { int64: 0 },
            format: MPV_FORMAT_NONE,
        };

        // SAFETY: arg nodes borrow c_args/list for the call; result_node is mpv-owned, copied out, then freed once.
        let rc =
            unsafe { (self.api.command_node)(self.raw, &raw mut arg_node, &raw mut result_node) };
        if rc != 0 {
            return None;
        }
        let val = unsafe { node_to_json(&result_node) };
        unsafe { (self.api.free_node_contents)(&raw mut result_node) };
        Some(val)
    }

    pub(crate) fn load_user_options(&self, dir: &std::path::Path) {
        *self.user_options.borrow_mut() = crate::option_ownership::UserOptions::load(self, dir);
    }

    pub(crate) fn user_config_overrides(&self) -> Vec<String> {
        self.user_options.borrow().keys()
    }

    pub(crate) fn user_config_uncertain(&self) -> bool {
        self.user_options.borrow().uncertain()
    }

    pub(crate) fn explicit_option(&self, name: &str) -> bool {
        self.user_options.borrow().contains(name)
            || ["set-from-commandline", "set-locally"].iter().any(|flag| {
                self.get_property_flag(&format!("option-info/{name}/{flag}")) == Some(true)
            })
    }

    pub fn automatic_allowed(&self, name: &str) -> bool {
        if self.explicit_option(name) {
            return false;
        }
        let current = self.get_property_string(name);
        if let Some(last) = self.tracked.borrow().current.get(name) {
            return current.as_ref() == Some(last);
        }
        !(name == "glsl-shaders" && current.is_some_and(|s| !s.trim().is_empty()))
    }

    pub fn set_automatic(&self, name: &str, value: &str) {
        if !self.automatic_allowed(name) {
            return;
        }
        let observed = self.get_property_string(name);
        if observed.as_deref() == Some(value) {
            let mut tracked = self.tracked.borrow_mut();
            tracked.note_initial(name, observed);
            tracked.note_set(name, value);
        } else {
            let _ = self.set_property_string(name, value);
        }
    }

    pub fn set_property_string(&self, name: &str, value: &str) -> c_int {
        let needs_initial =
            MANAGED_PROPERTIES.contains(&name) && !self.tracked.borrow().initial.contains_key(name);
        if needs_initial {
            let initial = self.get_property_string(name);
            self.tracked.borrow_mut().note_initial(name, initial);
        }
        let rc = self.set_property_string_raw(name, value);
        if rc == 0 && MANAGED_PROPERTIES.contains(&name) {
            let observed = self.get_property_string(name);
            self.tracked
                .borrow_mut()
                .note_set(name, observed.as_deref().unwrap_or(value));
        }
        rc
    }

    fn set_property_string_raw(&self, name: &str, value: &str) -> c_int {
        if name == "glsl-shaders" && value.is_empty() {
            let rc = self.command(&["change-list", name, "clr", ""]);
            self.record_property_failure(name, rc);
            return rc;
        }
        let (Ok(c_name), Ok(c_val)) = (CString::new(name), CString::new(value)) else {
            self.record_property_failure(name, -4);
            return -4;
        };
        // SAFETY: raw is valid; both CStrings live for the call.
        let rc =
            unsafe { (self.api.set_property_string)(self.raw, c_name.as_ptr(), c_val.as_ptr()) };
        self.record_property_failure(name, rc);
        rc
    }

    pub fn overridden_properties(&self) -> Vec<String> {
        self.tracked.borrow().overridden()
    }

    pub fn restore_initial_properties(&self, names: &[&str]) {
        let _ = self.restore_initial_properties_checked(names, false);
    }

    pub fn restore_initial_properties_checked(
        &self,
        names: &[&str],
        keep_external_override: bool,
    ) -> bool {
        let mut restored = true;
        for &name in names {
            let observed = self.get_property_string(name);
            let (owned, value) = {
                let tracked = self.tracked.borrow();
                let current = tracked.current.get(name);
                (
                    current.is_some(),
                    tracked.restore_if_still_owned(name, observed.as_deref()),
                )
            };
            if owned && observed.is_none() {
                restored = false;
                continue;
            }
            if let Some(value) = value {
                if observed.as_ref() != Some(&value)
                    && (self.set_property_string_raw(name, &value) < 0
                        || self.get_property_string(name).as_deref() != Some(value.as_str()))
                {
                    restored = false;
                    continue;
                }
            } else if keep_external_override && owned {
                continue;
            }
            let mut tracked = self.tracked.borrow_mut();
            tracked.initial.remove(name);
            tracked.current.remove(name);
        }
        restored
    }

    fn record_property_failure(&self, name: &str, rc: c_int) {
        let line = self.health.borrow_mut().record(name, rc, Instant::now());
        if let Some(line) = line {
            eprintln!("{line}");
        }
    }

    pub fn property_failures(&self) -> u64 {
        self.health.borrow().failures()
    }

    pub fn last_property_failure(&self) -> Option<String> {
        self.health.borrow().last_failure()
    }

    pub fn get_property_string(&self, name: &str) -> Option<String> {
        let c_name = CString::new(name).ok()?;
        // SAFETY: raw is valid and c_name lives for the call; the returned string is mpv-owned, copied, then freed once.
        let ptr = unsafe { (self.api.get_property_string)(self.raw, c_name.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { (self.api.free)(ptr.cast::<c_void>()) };
        Some(s)
    }

    pub fn get_property_i64(&self, name: &str) -> Option<i64> {
        let c_name = CString::new(name).ok()?;
        let mut val: i64 = 0;
        // SAFETY: raw is valid, c_name lives for the call, and the out-param type matches the format tag.
        let rc = unsafe {
            (self.api.get_property)(
                self.raw,
                c_name.as_ptr(),
                MPV_FORMAT_INT64,
                (&raw mut val).cast::<c_void>(),
            )
        };
        if rc == 0 { Some(val) } else { None }
    }

    pub fn observed_frame_drops(&self) -> Option<u64> {
        self.get_property_i64("frame-drop-count")
            .and_then(|n| u64::try_from(n).ok())
    }

    pub fn frame_drops(&self) -> u64 {
        self.observed_frame_drops().unwrap_or(0)
    }

    pub fn get_property_f64(&self, name: &str) -> Option<f64> {
        let c_name = CString::new(name).ok()?;
        let mut val: f64 = 0.0;
        // SAFETY: raw is valid, c_name lives for the call, and the out-param type matches the format tag.
        let rc = unsafe {
            (self.api.get_property)(
                self.raw,
                c_name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&raw mut val).cast::<c_void>(),
            )
        };
        if rc == 0 { Some(val) } else { None }
    }

    pub fn get_property_flag(&self, name: &str) -> Option<bool> {
        let c_name = CString::new(name).ok()?;
        let mut val: c_int = 0;
        // SAFETY: raw is valid, c_name lives for the call, and the out-param type matches the format tag.
        let rc = unsafe {
            (self.api.get_property)(
                self.raw,
                c_name.as_ptr(),
                MPV_FORMAT_FLAG,
                (&raw mut val).cast::<c_void>(),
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
        // SAFETY: raw is valid and c_name lives for the call; on success mpv fills node, copied out then freed once.
        let rc = unsafe {
            (self.api.get_property)(
                self.raw,
                c_name.as_ptr(),
                MPV_FORMAT_NODE,
                (&raw mut node).cast::<c_void>(),
            )
        };
        if rc != 0 {
            return None;
        }
        let val = unsafe { node_to_json(&node) };
        unsafe { (self.api.free_node_contents)(&raw mut node) };
        Some(val)
    }

    pub fn expand_path(&self, path: &str) -> Option<String> {
        let val = self.command_node(&["expand-path", path])?;
        val.as_str().filter(|s| !s.is_empty()).map(str::to_string)
    }

    pub fn show_text(&self, text: &str, duration_ms: u32) {
        let dur = bounded_notice_ms(duration_ms).to_string();
        let _ = self.command(&["show-text", text, &dur]);
    }
}

fn bounded_notice_ms(duration_ms: u32) -> u32 {
    if (500..=6000).contains(&duration_ms) {
        duration_ms
    } else {
        1500
    }
}

#[test]
fn notice_duration_is_bounded_in_milliseconds() {
    assert_eq!(bounded_notice_ms(1400), 1400);
    assert_eq!(bounded_notice_ms(6000), 6000);
    for invalid in [0, 1, 499, 6001, u32::MAX] {
        assert_eq!(bounded_notice_ms(invalid), 1500);
    }
}

const MAX_NODE_DEPTH: usize = 32;

/// # Safety
/// `node` and everything it points to must be a valid mpv_node tree for the call.
unsafe fn node_to_json(node: &MpvNode) -> serde_json::Value {
    // SAFETY: caller guarantees the node tree is valid.
    unsafe { node_to_json_at(node, 0) }
}

/// # Safety
/// Same contract as `node_to_json`; `depth` only bounds recursion.
unsafe fn node_to_json_at(node: &MpvNode, depth: usize) -> serde_json::Value {
    if depth > MAX_NODE_DEPTH {
        return serde_json::Value::Null;
    }
    // SAFETY: format selects the active union field; string/list pointers are valid per the caller contract.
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
                .map_or(serde_json::Value::Null, serde_json::Value::Number),
            MPV_FORMAT_NODE_ARRAY => {
                let list = node.u.list;
                if list.is_null() || (*list).num <= 0 || (*list).values.is_null() {
                    return serde_json::Value::Array(Vec::new());
                }
                let slice = core::slice::from_raw_parts(
                    (*list).values,
                    usize::try_from((*list).num).unwrap_or(0),
                );
                serde_json::Value::Array(
                    slice
                        .iter()
                        .map(|n| node_to_json_at(n, depth + 1))
                        .collect(),
                )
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
                let n = usize::try_from((*list).num).unwrap_or(0);
                let vals = core::slice::from_raw_parts((*list).values, n);
                let keys = core::slice::from_raw_parts((*list).keys, n);
                let mut map = serde_json::Map::with_capacity(n);
                for i in 0..n {
                    if !keys[i].is_null() {
                        let k = CStr::from_ptr(keys[i]).to_string_lossy().into_owned();
                        map.insert(k, node_to_json_at(&vals[i], depth + 1));
                    }
                }
                serde_json::Value::Object(map)
            }
            _ => serde_json::Value::Null,
        }
    }
}

/// # Safety
/// `ev` must be a client-message event from `mpv_wait_event`.
pub unsafe fn read_client_message(ev: &MpvEvent) -> Vec<String> {
    if ev.data.is_null() {
        return Vec::new();
    }
    // SAFETY: data points to an mpv_event_client_message whose args are num_args valid C strings.
    unsafe {
        let msg = &*ev.data.cast::<MpvEventClientMessage>();
        if msg.num_args <= 0 || msg.args.is_null() {
            return Vec::new();
        }
        let slice =
            core::slice::from_raw_parts(msg.args, usize::try_from(msg.num_args).unwrap_or(0));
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

/// # Safety
/// `ev` must be a property-change event from `mpv_wait_event`.
pub unsafe fn read_property_name(ev: &MpvEvent) -> Option<String> {
    if ev.data.is_null() {
        return None;
    }
    // SAFETY: data points to an mpv_event_property whose name is null or a valid C string.
    unsafe {
        let prop = &*ev.data.cast::<MpvEventProperty>();
        if prop.name.is_null() {
            return None;
        }
        Some(CStr::from_ptr(prop.name).to_string_lossy().into_owned())
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    pub(crate) struct MockHost {
        pub(crate) props: HashMap<String, String>,
        pub(crate) handle: *const MpvHandle,
        pub(crate) fail_rc: c_int,
        pub(crate) fail_key: Option<String>,
        pub(crate) ignore_key: Option<String>,
        pub(crate) writes: usize,
        pub(crate) shader_writes: Vec<String>,
    }

    pub(crate) struct MockMpv {
        host: Box<MockHost>,
        handle: MpvHandle,
    }

    impl MockMpv {
        pub(crate) fn new(initial: &[(&str, &str)]) -> Self {
            let mut host = Box::new(test_support::MockHost {
                props: initial
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
                handle: core::ptr::null(),
                fail_rc: 0,
                fail_key: None,
                ignore_key: None,
                writes: 0,
                shader_writes: Vec::new(),
            });
            let handle = MpvHandle {
                raw: (&raw mut *host).cast::<c_void>(),
                api: test_support::mock_api(),
                health: RefCell::new(PropertyHealth::default()),
                tracked: RefCell::new(TrackedProperties::default()),
                user_options: RefCell::new(crate::option_ownership::UserOptions::default()),
            };
            Self { host, handle }
        }

        pub(crate) fn handle(&self) -> &MpvHandle {
            &self.handle
        }

        pub(crate) fn fail_writes(&mut self, rc: c_int) {
            self.host.fail_rc = rc;
            self.host.fail_key = None;
        }

        pub(crate) fn fail_property(&mut self, name: &str, rc: c_int) {
            self.host.fail_rc = rc;
            self.host.fail_key = Some(name.into());
        }

        pub(crate) fn ignore_property(&mut self, name: Option<&str>) {
            self.host.ignore_key = name.map(str::to_string);
        }

        pub(crate) fn prop(&self, key: &str) -> Option<String> {
            self.host.props.get(key).cloned()
        }
        pub(crate) fn set_prop(&mut self, key: &str, value: &str) {
            self.host.props.insert(key.to_string(), value.to_string());
        }
        pub(crate) fn remove_prop(&mut self, key: &str) {
            self.host.props.remove(key);
        }

        pub(crate) fn mark_local_option(&mut self, key: &str) {
            self.host
                .props
                .insert(format!("option-info/{key}/set-locally"), "yes".to_string());
        }
        pub(crate) fn write_count(&self) -> usize {
            self.host.writes
        }

        pub(crate) fn shader_writes(&self) -> &[String] {
            &self.host.shader_writes
        }
        pub(crate) fn set_track_list(
            &mut self,
            tracks: &[(i64, &str, &str, &str, bool, bool, bool)],
        ) {
            let list: Vec<serde_json::Value> = tracks
                .iter()
                .map(|&(id, kind, lang, title, selected, default, forced)| {
                    serde_json::json!({
                        "id": id,
                        "type": kind,
                        "lang": lang,
                        "title": title,
                        "selected": selected,
                        "default": default,
                        "forced": forced,
                    })
                })
                .collect();
            self.host.props.insert(
                "track-list".to_string(),
                serde_json::json!(list).to_string(),
            );
        }
    }

    unsafe extern "C" fn mock_get_prop(raw: *mut c_void, name: *const c_char) -> *mut c_char {
        // SAFETY: raw points to MockHost and name is a valid C string from MpvHandle.
        let (host, key) = unsafe { (&*(raw.cast::<MockHost>()), CStr::from_ptr(name)) };
        let Ok(key) = key.to_str() else {
            return core::ptr::null_mut();
        };
        host.props
            .get(key)
            .and_then(|value| {
                if key.starts_with("user-data/") {
                    CString::new(serde_json::to_string(value).ok()?).ok()
                } else {
                    CString::new(value.as_str()).ok()
                }
            })
            .map_or(core::ptr::null_mut(), CString::into_raw)
    }

    unsafe extern "C" fn mock_set_prop(
        raw: *mut c_void,
        name: *const c_char,
        val: *const c_char,
    ) -> c_int {
        // SAFETY: raw points to MockHost; name and val are valid C strings from MpvHandle.
        let (host, key, value) = unsafe {
            (
                &mut *(raw.cast::<MockHost>()),
                CStr::from_ptr(name),
                CStr::from_ptr(val),
            )
        };
        if !host.handle.is_null() {
            // SAFETY: test sets handle to the live MpvHandle for the duration of the call.
            let handle = unsafe { &*host.handle };
            let _ = handle.overridden_properties();
            let _ = handle.property_failures();
        }
        if let (Ok(k), Ok(v)) = (key.to_str(), value.to_str()) {
            if k == "glsl-shaders" {
                host.shader_writes.push(v.into());
            }
            if host.fail_rc != 0 && host.fail_key.as_deref().is_none_or(|name| name == k) {
                return host.fail_rc;
            }
            host.writes += 1;
            if host.ignore_key.as_deref() != Some(k) {
                host.props.insert(k.to_string(), v.to_string());
            }
        }
        0
    }

    pub(crate) fn mock_api() -> MpvApi {
        unsafe extern "C" fn version() -> c_ulong {
            MIN_CLIENT_API_VERSION
        }
        unsafe extern "C" fn wait_event(_: *mut c_void, _: c_double) -> *mut MpvEvent {
            core::ptr::null_mut()
        }
        unsafe extern "C" fn wakeup(_: *mut c_void) {}
        unsafe extern "C" fn command(raw: *mut c_void, args: *const *const c_char) -> c_int {
            if raw.is_null() || args.is_null() {
                return 0;
            }
            let mut items = Vec::new();
            let mut i = 0;
            unsafe {
                while !(*args.add(i)).is_null() && i < 8 {
                    if let Ok(s) = CStr::from_ptr(*args.add(i)).to_str() {
                        items.push(s);
                    }
                    i += 1;
                }
                if items.first() == Some(&"seek") {
                    let host = &*(raw.cast::<MockHost>());
                    if host.fail_key.as_deref() == Some("seek") && host.fail_rc != 0 {
                        return host.fail_rc;
                    }
                }
                if let ["af", operation, argument] = items.as_slice() {
                    let host = &mut *(raw.cast::<MockHost>());
                    if host.fail_rc != 0 && host.fail_key.as_deref().is_none_or(|name| name == "af")
                    {
                        return host.fail_rc;
                    }
                    if host.ignore_key.as_deref() == Some("af") {
                        return 0;
                    }
                    let mut filters = host
                        .props
                        .get("af")
                        .and_then(|text| serde_json::from_str::<Vec<serde_json::Value>>(text).ok())
                        .unwrap_or_default();
                    if *operation == "remove" && *argument == "@neon" {
                        filters.retain(|f| f["label"] != "neon");
                    } else if *operation == "add"
                        && let Some(graph) = argument
                            .strip_prefix("@neon:lavfi=[")
                            .and_then(|s| s.strip_suffix(']'))
                    {
                        filters.retain(|f| f["label"] != "neon");
                        filters.push(serde_json::json!({
                            "label":"neon","name":"lavfi","enabled":true,"params":{"graph":graph}
                        }));
                    } else {
                        return -1;
                    }
                    host.props
                        .insert("af".into(), serde_json::json!(filters).to_string());
                    host.props.remove("af-metadata/neon");
                    host.writes += 1;
                }
                if items.as_slice() == ["change-list", "glsl-shaders", "clr", ""] {
                    let host = &mut *(raw.cast::<MockHost>());
                    host.shader_writes.push(String::new());
                    if host.fail_rc != 0
                        && host
                            .fail_key
                            .as_deref()
                            .is_none_or(|name| name == "glsl-shaders")
                    {
                        return host.fail_rc;
                    }
                    host.writes += 1;
                    if host.ignore_key.as_deref() != Some("glsl-shaders") {
                        host.props.insert("glsl-shaders".to_string(), String::new());
                    }
                }
            }
            0
        }
        unsafe extern "C" fn command_node(
            _: *mut c_void,
            _: *mut MpvNode,
            _: *mut MpvNode,
        ) -> c_int {
            0
        }
        fn mock_node(value: serde_json::Value) -> MpvNode {
            use serde_json::Value;
            let (format, u) = match value {
                Value::Null => (MPV_FORMAT_NONE, MpvNodeUnion { int64: 0 }),
                Value::Bool(value) => (
                    MPV_FORMAT_FLAG,
                    MpvNodeUnion {
                        flag: i32::from(value),
                    },
                ),
                Value::Number(value) => {
                    if let Some(n) = value.as_i64() {
                        (MPV_FORMAT_INT64, MpvNodeUnion { int64: n })
                    } else {
                        (
                            MPV_FORMAT_DOUBLE,
                            MpvNodeUnion {
                                double: value.as_f64().unwrap(),
                            },
                        )
                    }
                }
                Value::String(value) => (
                    MPV_FORMAT_STRING,
                    MpvNodeUnion {
                        string: CString::new(value).unwrap().into_raw(),
                    },
                ),
                Value::Array(items) => {
                    let num = items.len() as c_int;
                    let values = Box::into_raw(
                        items
                            .into_iter()
                            .map(mock_node)
                            .collect::<Vec<_>>()
                            .into_boxed_slice(),
                    )
                    .cast::<MpvNode>();
                    let list = Box::into_raw(Box::new(MpvNodeList {
                        num,
                        values,
                        keys: core::ptr::null_mut(),
                    }));
                    (MPV_FORMAT_NODE_ARRAY, MpvNodeUnion { list })
                }
                Value::Object(items) => {
                    let num = items.len() as c_int;
                    let (keys, values): (Vec<_>, Vec<_>) = items
                        .into_iter()
                        .map(|(key, value)| {
                            (CString::new(key).unwrap().into_raw(), mock_node(value))
                        })
                        .unzip();
                    let keys = Box::into_raw(keys.into_boxed_slice()).cast::<*mut c_char>();
                    let values = Box::into_raw(values.into_boxed_slice()).cast::<MpvNode>();
                    let list = Box::into_raw(Box::new(MpvNodeList { num, values, keys }));
                    (MPV_FORMAT_NODE_MAP, MpvNodeUnion { list })
                }
            };
            MpvNode { format, u }
        }

        unsafe extern "C" fn get_property(
            raw: *mut c_void,
            name: *const c_char,
            format: c_int,
            out: *mut c_void,
        ) -> c_int {
            if raw.is_null() || name.is_null() || out.is_null() {
                return -1;
            }
            // SAFETY: the test handle supplies a MockHost, property name and typed out pointer.
            let (host, key) = unsafe { (&*raw.cast::<MockHost>(), CStr::from_ptr(name)) };
            let Some(value) = key.to_str().ok().and_then(|k| host.props.get(k)) else {
                return -1;
            };
            match format {
                MPV_FORMAT_INT64 => {
                    let Ok(value) = value.parse::<i64>() else {
                        return -1;
                    };
                    unsafe { out.cast::<i64>().write(value) };
                }
                MPV_FORMAT_DOUBLE => {
                    let Ok(value) = value.parse::<f64>() else {
                        return -1;
                    };
                    unsafe { out.cast::<f64>().write(value) };
                }
                MPV_FORMAT_FLAG => {
                    let value: c_int = match value.as_str() {
                        "yes" => 1,
                        "no" => 0,
                        _ => return -1,
                    };
                    unsafe { out.cast::<c_int>().write(value) };
                }
                MPV_FORMAT_NODE => {
                    let value = if key.to_bytes().starts_with(b"user-data/") {
                        serde_json::Value::String(value.clone())
                    } else {
                        serde_json::from_str(value)
                            .unwrap_or_else(|_| serde_json::Value::String(value.clone()))
                    };
                    unsafe { out.cast::<MpvNode>().write(mock_node(value)) };
                }
                _ => return -1,
            }
            0
        }
        unsafe extern "C" fn observe_property(
            _: *mut c_void,
            _: u64,
            _: *const c_char,
            _: c_int,
        ) -> c_int {
            0
        }
        unsafe extern "C" fn free_cstr(ptr: *mut c_void) {
            if !ptr.is_null() {
                // SAFETY: ptr came from CString::into_raw in mock_get_prop.
                drop(unsafe { CString::from_raw(ptr.cast::<c_char>()) });
            }
        }
        unsafe extern "C" fn free_node(node: *mut MpvNode) {
            // SAFETY: only test-owned nodes constructed by mock_node reach this callback.
            unsafe {
                match (*node).format {
                    MPV_FORMAT_STRING => drop(CString::from_raw((*node).u.string)),
                    MPV_FORMAT_NODE_ARRAY | MPV_FORMAT_NODE_MAP => {
                        let list = Box::from_raw((*node).u.list);
                        let len = list.num as usize;
                        let mut values =
                            Box::from_raw(core::ptr::slice_from_raw_parts_mut(list.values, len));
                        for value in &mut values {
                            free_node(value);
                        }
                        if !list.keys.is_null() {
                            let keys =
                                Box::from_raw(core::ptr::slice_from_raw_parts_mut(list.keys, len));
                            for key in keys.iter() {
                                drop(CString::from_raw(*key));
                            }
                        }
                    }
                    _ => {}
                }
                (*node).format = MPV_FORMAT_NONE;
            }
        }

        MpvApi {
            client_api_version: version,
            wait_event,
            wakeup,
            command,
            command_node,
            set_property_string: mock_set_prop,
            get_property_string: mock_get_prop,
            get_property,
            observe_property,
            free: free_cstr,
            free_node_contents: free_node,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{MockHost, mock_api};
    use super::*;

    #[test]
    fn mock_exposes_native_nodes_and_json_encoded_user_data_strings() {
        let mock = test_support::MockMpv::new(&[
            ("user-data/neon/reload-entry", "10"),
            ("track-list", r#"[{"id":1,"type":"sub","selected":true}]"#),
        ]);
        assert_eq!(
            mock.handle()
                .get_property_string("user-data/neon/reload-entry")
                .as_deref(),
            Some("\"10\"")
        );
        assert_eq!(
            mock.handle()
                .get_property_json("user-data/neon/reload-entry"),
            Some(serde_json::json!("10"))
        );
        assert_eq!(
            mock.handle().get_property_json("track-list"),
            Some(serde_json::json!([{"id":1,"type":"sub","selected":true}]))
        );
    }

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
    fn property_failures_are_counted_and_rate_limited() {
        let mut health = PropertyHealth::default();
        let t0 = Instant::now();
        assert!(health.record("scale", 0, t0).is_none());
        assert_eq!(health.failures(), 0);
        let first = health.record("scale", -8, t0).expect("first failure logs");
        assert!(first.contains("scale"));
        for i in 1..50 {
            assert!(
                health
                    .record("scale", -8, t0 + Duration::from_secs(i))
                    .is_none()
            );
        }
        assert_eq!(health.failures(), 50);
        assert_eq!(
            health.last_failure().as_deref(),
            Some("scale (mpv error -8)")
        );
        let later = health
            .record("deband", -8, t0 + Duration::from_secs(61))
            .expect("failure after the window logs again");
        assert!(later.contains("49 more failures suppressed"));
        assert!(later.contains("51 total"));
    }

    #[test]
    fn external_edits_survive_automatic_refresh_and_end_file() {
        let host =
            test_support::MockMpv::new(&[("scale", "lanczos"), ("glsl-shaders", "user.glsl")]);
        let mpv = host.handle();
        mpv.set_automatic("glsl-shaders", "neon.glsl");
        assert_eq!(host.prop("glsl-shaders").as_deref(), Some("user.glsl"));
        mpv.set_automatic("scale", "spline36");
        assert_eq!(host.prop("scale").as_deref(), Some("spline36"));
        assert_eq!(mpv.set_property_string_raw("scale", "bilinear"), 0);
        mpv.set_automatic("scale", "lanczos");
        mpv.restore_initial_properties(&["scale"]);
        assert_eq!(host.prop("scale").as_deref(), Some("bilinear"));
        mpv.set_automatic("scale", "spline36");
        mpv.restore_initial_properties(&["scale"]);
        assert_eq!(host.prop("scale").as_deref(), Some("bilinear"));
    }

    #[test]
    fn tracked_properties_record_overrides_and_restore_values() {
        let mut tracked = TrackedProperties::default();
        tracked.note_initial("scale", Some("lanczos".to_string()));
        tracked.note_initial("glsl-shaders", Some(String::new()));
        tracked.note_initial("volume", Some("70".to_string()));
        tracked.note_set("scale", "ewa_lanczossharp");
        tracked.note_set("glsl-shaders", "~~/shaders/a.glsl");
        tracked.note_set("volume", "80");
        tracked.note_set("user-data/neon/state", "{}");
        assert_eq!(tracked.overridden(), vec!["glsl-shaders", "scale"]);
        assert_eq!(tracked.restore_value("scale").as_deref(), Some("lanczos"));
        tracked.note_set("scale", "lanczos");
        assert_eq!(tracked.overridden(), vec!["glsl-shaders"]);
        assert_eq!(tracked.restore_value("deband"), None);
    }

    #[test]
    fn tracked_properties_release_ownership_on_external_edit_and_partial_failure() {
        let mut tracked = TrackedProperties::default();
        tracked.note_initial("sid", Some("no".to_string()));
        tracked.note_initial("secondary-sid", Some("no".to_string()));
        // First write succeeds, second write fails (never noted as applied).
        tracked.note_set("sid", "2");
        assert_eq!(
            tracked.restore_if_still_owned("sid", Some("2")).as_deref(),
            Some("no")
        );
        // External user edit changes sid to 3: Neon releases ownership and refuses restore.
        assert_eq!(tracked.restore_if_still_owned("sid", Some("3")), None);
        // Failed secondary-sid write was never applied by Neon.
        assert_eq!(
            tracked.restore_if_still_owned("secondary-sid", Some("4")),
            None
        );
    }

    #[test]
    fn client_api_version_gate_requires_mpv_042() {
        assert!(!client_api_supported((1 << 16) | 109));
        assert!(!client_api_supported((2 << 16) | 5));
        assert!(client_api_supported((2 << 16) | 6));
        assert!(client_api_supported((2 << 16) | 9));
        assert!(!client_api_supported(3 << 16));
        assert_eq!(client_api_version_parts((2 << 16) | 6), (2, 6));
    }

    #[test]
    fn node_conversion_stops_at_depth_limit() {
        fn nested(depth: usize) -> MpvNode {
            if depth == 0 {
                return MpvNode {
                    u: MpvNodeUnion { int64: 7 },
                    format: MPV_FORMAT_INT64,
                };
            }
            let values = Box::leak(Box::new([nested(depth - 1)]));
            let list = Box::leak(Box::new(MpvNodeList {
                num: 1,
                values: values.as_mut_ptr(),
                keys: core::ptr::null_mut(),
            }));
            MpvNode {
                u: MpvNodeUnion { list },
                format: MPV_FORMAT_NODE_ARRAY,
            }
        }
        fn json_depth(value: &serde_json::Value) -> usize {
            match value {
                serde_json::Value::Array(items) if !items.is_empty() => 1 + json_depth(&items[0]),
                _ => 0,
            }
        }
        // SAFETY: nested builds a valid leaked node tree for the call.
        let shallow = unsafe { node_to_json(&nested(3)) };
        assert_eq!(json_depth(&shallow), 3);
        // SAFETY: nested builds a valid leaked node tree for the call.
        let deep = unsafe { node_to_json(&nested(500)) };
        assert!(json_depth(&deep) <= MAX_NODE_DEPTH + 1);
    }

    #[test]
    fn null_wait_event_is_an_error_not_a_timeout() {
        // SAFETY: None carries no payload to read.
        assert!(unsafe { decode_event(None) }.is_err());
        let timeout = MpvEvent {
            event_id: MPV_EVENT_NONE,
            error: 0,
            reply_userdata: 0,
            data: core::ptr::null_mut(),
        };
        // SAFETY: stack event with a payload-free event_id and null data.
        assert_eq!(
            unsafe { decode_event(Some(&timeout)) },
            Ok(OwnedMpvEvent::Timeout)
        );
        let shutdown = MpvEvent {
            event_id: MPV_EVENT_SHUTDOWN,
            ..timeout
        };
        // SAFETY: stack event with a payload-free event_id and null data.
        assert_eq!(
            unsafe { decode_event(Some(&shutdown)) },
            Ok(OwnedMpvEvent::Shutdown)
        );
    }

    #[test]
    fn null_handle_returns_none_safely() {
        // SAFETY: null is rejected before any symbol resolution or dereference.
        let handle = unsafe { MpvHandle::from_raw(core::ptr::null_mut()) };
        assert!(handle.is_none());
    }

    #[test]
    fn hook_events_keep_load_and_after_end_ids_distinct() {
        #[repr(C)]
        struct Hook {
            name: *const c_char,
            id: u64,
        }
        let mut hook = Hook {
            name: c"on_after_end_file".as_ptr(),
            id: 47,
        };
        let mut event = MpvEvent {
            event_id: 25,
            error: 0,
            reply_userdata: AFTER_END_HOOK,
            data: (&raw mut hook).cast(),
        };
        assert_eq!(
            unsafe { decode_event(Some(&event)) },
            Ok(OwnedMpvEvent::AfterEndHook(47))
        );
        event.reply_userdata = 0;
        assert_eq!(
            unsafe { decode_event(Some(&event)) },
            Ok(OwnedMpvEvent::LoadHook(47))
        );
    }

    #[test]
    fn start_file_event_copies_valid_playlist_entry_identity() {
        let mut entry = 17_i64;
        let mut event = MpvEvent {
            event_id: MPV_EVENT_START_FILE,
            error: 0,
            reply_userdata: 0,
            data: (&raw mut entry).cast(),
        };
        assert_eq!(
            unsafe { decode_event(Some(&event)) },
            Ok(OwnedMpvEvent::StartFile(Some(17)))
        );
        let mut invalid = -1_i64;
        event.data = (&raw mut invalid).cast();
        assert_eq!(
            unsafe { decode_event(Some(&event)) },
            Ok(OwnedMpvEvent::StartFile(None))
        );
        event.data = core::ptr::null_mut();
        assert_eq!(
            unsafe { decode_event(Some(&event)) },
            Ok(OwnedMpvEvent::StartFile(None))
        );
    }

    #[test]
    fn restore_initial_properties_does_not_reborrow_tracked() {
        let mut host = Box::new(MockHost {
            props: HashMap::from([
                ("scale".to_string(), "lanczos".to_string()),
                ("deband".to_string(), "no".to_string()),
            ]),
            handle: core::ptr::null(),
            fail_rc: 0,
            fail_key: None,
            ignore_key: None,
            writes: 0,
            shader_writes: Vec::new(),
        });
        let handle = MpvHandle {
            raw: (&raw mut *host).cast::<c_void>(),
            api: mock_api(),
            health: RefCell::new(PropertyHealth::default()),
            tracked: RefCell::new(TrackedProperties::default()),
            user_options: RefCell::new(crate::option_ownership::UserOptions::default()),
        };
        host.handle = &raw const handle;

        assert_eq!(handle.set_property_string("scale", "ewa_lanczossharp"), 0);
        assert_eq!(handle.set_property_string("deband", "yes"), 0);
        assert_eq!(handle.overridden_properties(), vec!["deband", "scale"]);

        handle.restore_initial_properties(&["scale", "deband", "glsl-shaders"]);
        assert!(handle.overridden_properties().is_empty());
        assert_eq!(host.props.get("scale").map(String::as_str), Some("lanczos"));
        assert_eq!(host.props.get("deband").map(String::as_str), Some("no"));

        host.fail_rc = -8;
        assert_eq!(handle.set_property_string("scale", "bilinear"), -8);
        assert_eq!(handle.property_failures(), 1);
    }
}
