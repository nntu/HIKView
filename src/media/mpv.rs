//! Thin, dynamically loaded `libmpv` C ABI wrapper + OpenGL Render API.
//!
//! All `unsafe` FFI calls are confined to `src/media/`. Every `unsafe` block
//! documents its `SAFETY` invariants for ownership, callback userdata,
//! pointer lifetime, and thread affinity.

use std::ffi::{CStr, CString, c_char, c_double, c_int, c_void};
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use eframe::egui;
use libloading::Library;
use thiserror::Error;

const MPV_FORMAT_STRING: c_int = 1;
const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_INT64: c_int = 4;

const MPV_EVENT_NONE: c_int = 0;
const MPV_EVENT_END_FILE: c_int = 7;

const MPV_END_FILE_REASON_EOF: c_int = 0;
const MPV_END_FILE_REASON_ERROR: c_int = 4;

const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
const MPV_RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
const MPV_RENDER_PARAM_OPENGL_FBO: c_int = 3;
const MPV_RENDER_PARAM_FLIP_Y: c_int = 4;

const MPV_RENDER_API_TYPE_OPENGL: &[u8] = b"opengl\0";

#[repr(C)]
struct MpvHandle {
    _private: [u8; 0],
}

#[repr(C)]
struct MpvRenderContextRaw {
    _private: [u8; 0],
}

#[repr(C)]
struct MpvRenderParam {
    param_type: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct MpvOpenGlInitParams {
    get_proc_address:
        Option<unsafe extern "C" fn(ctx: *mut c_void, name: *const c_char) -> *mut c_void>,
    get_proc_address_ctx: *mut c_void,
}

#[repr(C)]
struct MpvOpenGlFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventEndFile {
    reason: c_int,
    error: c_int,
    playlist_entry_id: i64,
    playlist_insert_id: i64,
    playlist_insert_num_entries: c_int,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MpvEndFileEvent {
    Eof,
    Error(String),
    Other(c_int),
}

type FnMpvCreate = unsafe extern "C" fn() -> *mut MpvHandle;
type FnMpvInitialize = unsafe extern "C" fn(ctx: *mut MpvHandle) -> c_int;
type FnMpvTerminateDestroy = unsafe extern "C" fn(ctx: *mut MpvHandle);
type FnMpvSetOptionString =
    unsafe extern "C" fn(ctx: *mut MpvHandle, name: *const c_char, data: *const c_char) -> c_int;
type FnMpvGetProperty = unsafe extern "C" fn(
    ctx: *mut MpvHandle,
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
) -> c_int;
type FnMpvCommand = unsafe extern "C" fn(ctx: *mut MpvHandle, args: *mut *const c_char) -> c_int;
type FnMpvFree = unsafe extern "C" fn(data: *mut c_void);
type FnMpvErrorString = unsafe extern "C" fn(error: c_int) -> *const c_char;
type FnMpvWaitEvent = unsafe extern "C" fn(ctx: *mut MpvHandle, timeout: c_double) -> *mut MpvEvent;

type FnMpvRenderContextCreate = unsafe extern "C" fn(
    res: *mut *mut MpvRenderContextRaw,
    mpv: *mut MpvHandle,
    params: *mut MpvRenderParam,
) -> c_int;
type FnMpvRenderContextSetUpdateCallback = unsafe extern "C" fn(
    ctx: *mut MpvRenderContextRaw,
    callback: Option<unsafe extern "C" fn(cb_ctx: *mut c_void)>,
    callback_ctx: *mut c_void,
);
type FnMpvRenderContextRender =
    unsafe extern "C" fn(ctx: *mut MpvRenderContextRaw, params: *mut MpvRenderParam) -> c_int;
type FnMpvRenderContextFree = unsafe extern "C" fn(ctx: *mut MpvRenderContextRaw);

#[derive(Debug, Error)]
pub enum MpvError {
    #[error("failed to load native libmpv ({0}); install mpv/libmpv per README.md")]
    LibraryLoad(String),

    #[error("missing symbol in libmpv: {0}")]
    MissingSymbol(&'static str),

    #[error("mpv_create returned null")]
    CreateFailed,

    #[error("mpv error ({code}): {message}")]
    Api { code: c_int, message: String },

    #[error("invalid C string input")]
    InvalidNulByte,
}

/// Shared dynamically loaded `libmpv` library.
///
/// Kept alive via `Arc` by every `MpvCore` and `MpvRenderContext` so the native
/// library is never unloaded while handles or callbacks remain alive.
pub struct MpvLibrary {
    _lib: Library,
    mpv_create: FnMpvCreate,
    mpv_initialize: FnMpvInitialize,
    mpv_terminate_destroy: FnMpvTerminateDestroy,
    mpv_set_option_string: FnMpvSetOptionString,
    mpv_get_property: FnMpvGetProperty,
    mpv_command: FnMpvCommand,
    mpv_free: FnMpvFree,
    mpv_error_string: FnMpvErrorString,
    mpv_wait_event: FnMpvWaitEvent,
    mpv_render_context_create: FnMpvRenderContextCreate,
    mpv_render_context_set_update_callback: FnMpvRenderContextSetUpdateCallback,
    mpv_render_context_render: FnMpvRenderContextRender,
    mpv_render_context_free: FnMpvRenderContextFree,
}

impl MpvLibrary {
    /// Attempts to load `libmpv` from `<exe_dir>/libs/`, `./libs/`, or standard platform paths.
    pub fn load() -> Result<Arc<Self>, MpvError> {
        let base_names: &[&str] = if cfg!(target_os = "macos") {
            &[
                "libmpv.2.dylib",
                "libmpv.dylib",
                "/opt/homebrew/lib/libmpv.2.dylib",
                "/opt/homebrew/lib/libmpv.dylib",
                "/usr/local/lib/libmpv.2.dylib",
                "/usr/local/lib/libmpv.dylib",
            ]
        } else if cfg!(target_os = "windows") {
            &["libmpv-2.dll", "mpv-2.dll"]
        } else {
            &["libmpv.so.2", "libmpv.so"]
        };

        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(exe) = std::env::current_exe()
            && let Some(exe_dir) = exe.parent()
        {
            for &name in base_names {
                if !name.contains('/') && !name.contains('\\') {
                    candidates.push(exe_dir.join("libs").join(name));
                }
            }
        }
        for &name in base_names {
            if !name.contains('/') && !name.contains('\\') {
                candidates.push(PathBuf::from("libs").join(name));
            }
        }
        for &name in base_names {
            candidates.push(PathBuf::from(name));
        }

        let mut last_err = String::from("no candidates tried");
        let mut loaded = None;
        for candidate in &candidates {
            // SAFETY: Loading a system `libmpv` shared library; we only resolve documented C ABI symbols.
            match unsafe { Library::new(candidate) } {
                Ok(lib) => {
                    loaded = Some(lib);
                    break;
                }
                Err(e) => {
                    last_err = format!("{}: {e}", candidate.display());
                }
            }
        }

        let lib = loaded.ok_or(MpvError::LibraryLoad(last_err))?;

        unsafe fn sym<T: Copy>(lib: &Library, name: &'static [u8]) -> Result<T, MpvError> {
            // SAFETY: Caller ensures `name` is NUL-terminated and `T` matches the C ABI signature.
            let symbol = unsafe { lib.get::<T>(name) }.map_err(|_| {
                MpvError::MissingSymbol(std::str::from_utf8(name).unwrap_or("unknown"))
            })?;
            Ok(*symbol)
        }

        // SAFETY: All symbol signatures match `mpv/client.h` and `mpv/render.h` (libmpv v2).
        unsafe {
            Ok(Arc::new(Self {
                mpv_create: sym(&lib, b"mpv_create\0")?,
                mpv_initialize: sym(&lib, b"mpv_initialize\0")?,
                mpv_terminate_destroy: sym(&lib, b"mpv_terminate_destroy\0")?,
                mpv_set_option_string: sym(&lib, b"mpv_set_option_string\0")?,
                mpv_get_property: sym(&lib, b"mpv_get_property\0")?,
                mpv_command: sym(&lib, b"mpv_command\0")?,
                mpv_free: sym(&lib, b"mpv_free\0")?,
                mpv_error_string: sym(&lib, b"mpv_error_string\0")?,
                mpv_wait_event: sym(&lib, b"mpv_wait_event\0")?,
                mpv_render_context_create: sym(&lib, b"mpv_render_context_create\0")?,
                mpv_render_context_set_update_callback: sym(
                    &lib,
                    b"mpv_render_context_set_update_callback\0",
                )?,
                mpv_render_context_render: sym(&lib, b"mpv_render_context_render\0")?,
                mpv_render_context_free: sym(&lib, b"mpv_render_context_free\0")?,
                _lib: lib,
            }))
        }
    }

    fn err(&self, code: c_int) -> MpvError {
        // SAFETY: `mpv_error_string` returns a static NUL-terminated C string for any error code.
        let msg = unsafe {
            let ptr = (self.mpv_error_string)(code);
            if ptr.is_null() {
                "unknown mpv error".to_string()
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        };
        MpvError::Api { code, message: msg }
    }
}

/// Owned `mpv_handle` configured for headless RTSP decoding into OpenGL render contexts.
pub struct MpvCore {
    lib: Arc<MpvLibrary>,
    handle: NonNull<MpvHandle>,
}

// SAFETY: `libmpv` client handle APIs are thread-safe after `mpv_initialize`.
unsafe impl Send for MpvCore {}

impl MpvCore {
    pub fn new(lib: Arc<MpvLibrary>, rtsp_tcp: bool) -> Result<Self, MpvError> {
        Self::new_with_options(lib, rtsp_tcp, None, false)
    }

    /// Creates a Live-View-optimized `mpv` core with CPU-tuned decoder threads and minimal
    /// demuxer buffering to keep 9/16-camera grids smooth and low-memory.
    pub fn new_live(
        lib: Arc<MpvLibrary>,
        rtsp_tcp: bool,
        decoder_threads: usize,
    ) -> Result<Self, MpvError> {
        Self::new_with_options(lib, rtsp_tcp, Some(decoder_threads.max(1)), true)
    }

    fn new_with_options(
        lib: Arc<MpvLibrary>,
        rtsp_tcp: bool,
        decoder_threads: Option<usize>,
        low_latency_live: bool,
    ) -> Result<Self, MpvError> {
        // SAFETY: `mpv_create` allocates a new uninitialized handle.
        let raw = unsafe { (lib.mpv_create)() };
        let handle = NonNull::new(raw).ok_or(MpvError::CreateFailed)?;
        let core = Self { lib, handle };

        // Baseline options per `.agents/rules/03-media-live-playback.md`.
        core.set_option_string("vo", "libmpv")?;
        core.set_option_string("hwdec", "auto")?;
        core.set_option_string("audio", "no")?;
        core.set_option_string("osc", "no")?;
        core.set_option_string("osd-level", "0")?;
        core.set_option_string("input-default-bindings", "no")?;
        core.set_option_string("terminal", "no")?;
        core.set_option_string("keep-open", "no")?;
        if rtsp_tcp {
            core.set_option_string("rtsp-transport", "tcp")?;
        }
        if let Some(threads) = decoder_threads {
            let t = threads.to_string();
            let _ = core.set_option_string("vd-lavc-threads", &t);
        }
        if low_latency_live {
            let _ = core.set_option_string("cache", "no");
            let _ = core.set_option_string("demuxer-max-bytes", "4MiB");
            let _ = core.set_option_string("demuxer-max-back-bytes", "0");
            let _ = core.set_option_string("demuxer-readahead-secs", "0.3");
            let _ = core.set_option_string("framedrop", "vo");
        }

        // SAFETY: `handle` is valid and configured; `mpv_initialize` initializes the core once.
        let rc = unsafe { (core.lib.mpv_initialize)(core.handle.as_ptr()) };
        if rc < 0 {
            return Err(core.lib.err(rc));
        }

        Ok(core)
    }

    pub fn set_option_string(&self, name: &str, value: &str) -> Result<(), MpvError> {
        let c_name = CString::new(name).map_err(|_| MpvError::InvalidNulByte)?;
        let c_val = CString::new(value).map_err(|_| MpvError::InvalidNulByte)?;
        // SAFETY: Both CStrings are valid NUL-terminated pointers for the duration of the call.
        let rc = unsafe {
            (self.lib.mpv_set_option_string)(self.handle.as_ptr(), c_name.as_ptr(), c_val.as_ptr())
        };
        if rc < 0 {
            return Err(self.lib.err(rc));
        }
        Ok(())
    }

    /// Loads an RTSP/media URL into mpv. Caller MUST ensure URLs are never logged unredacted.
    pub fn load_file(&self, url: &str) -> Result<(), MpvError> {
        let cmd = CString::new("loadfile").map_err(|_| MpvError::InvalidNulByte)?;
        let target = CString::new(url).map_err(|_| MpvError::InvalidNulByte)?;
        let mut args = [cmd.as_ptr(), target.as_ptr(), std::ptr::null()];
        // SAFETY: `args` is a valid NULL-terminated array of NUL-terminated C strings.
        let rc = unsafe { (self.lib.mpv_command)(self.handle.as_ptr(), args.as_mut_ptr()) };
        if rc < 0 {
            return Err(self.lib.err(rc));
        }
        Ok(())
    }

    pub fn stop(&self) -> Result<(), MpvError> {
        let cmd = CString::new("stop").map_err(|_| MpvError::InvalidNulByte)?;
        let mut args = [cmd.as_ptr(), std::ptr::null()];
        // SAFETY: `args` is NULL-terminated.
        let rc = unsafe { (self.lib.mpv_command)(self.handle.as_ptr(), args.as_mut_ptr()) };
        if rc < 0 {
            return Err(self.lib.err(rc));
        }
        Ok(())
    }

    pub fn get_property_string(&self, name: &str) -> Option<String> {
        let c_name = CString::new(name).ok()?;
        let mut ptr: *mut c_char = std::ptr::null_mut();
        // SAFETY: `ptr` receives a heap-allocated C string from mpv, which we free via `mpv_free`.
        let rc = unsafe {
            (self.lib.mpv_get_property)(
                self.handle.as_ptr(),
                c_name.as_ptr(),
                MPV_FORMAT_STRING,
                (&mut ptr as *mut *mut c_char).cast::<c_void>(),
            )
        };
        if rc < 0 || ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` is non-null and NUL-terminated until `mpv_free`.
        let value = unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() };
        // SAFETY: Allocated by `mpv_get_property` with `MPV_FORMAT_STRING`.
        unsafe { (self.lib.mpv_free)(ptr.cast::<c_void>()) };
        Some(value)
    }

    pub fn get_property_flag(&self, name: &str) -> Option<bool> {
        let c_name = CString::new(name).ok()?;
        let mut flag: c_int = 0;
        // SAFETY: `flag` is a valid `c_int` out-pointer for `MPV_FORMAT_FLAG`.
        let rc = unsafe {
            (self.lib.mpv_get_property)(
                self.handle.as_ptr(),
                c_name.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut flag as *mut c_int).cast::<c_void>(),
            )
        };
        if rc < 0 { None } else { Some(flag != 0) }
    }

    pub fn get_property_i64(&self, name: &str) -> Option<i64> {
        let c_name = CString::new(name).ok()?;
        let mut val: i64 = 0;
        // SAFETY: `val` is a valid `i64` out-pointer for `MPV_FORMAT_INT64`.
        let rc = unsafe {
            (self.lib.mpv_get_property)(
                self.handle.as_ptr(),
                c_name.as_ptr(),
                MPV_FORMAT_INT64,
                (&mut val as *mut i64).cast::<c_void>(),
            )
        };
        if rc < 0 { None } else { Some(val) }
    }

    pub fn lib(&self) -> &Arc<MpvLibrary> {
        &self.lib
    }

    /// Drains pending `libmpv` events non-blockingly and returns the latest `END_FILE` if any.
    pub fn poll_end_file(&self) -> Option<MpvEndFileEvent> {
        let mut last_end: Option<MpvEndFileEvent> = None;
        for _ in 0..64 {
            // SAFETY: `self.handle` is initialized; `timeout = 0.0` is non-blocking.
            let ev_ptr = unsafe { (self.lib.mpv_wait_event)(self.handle.as_ptr(), 0.0) };
            if ev_ptr.is_null() {
                break;
            }
            // SAFETY: `ev_ptr` is valid until the next `mpv_wait_event` call.
            let ev = unsafe { &*ev_ptr };
            if ev.event_id == MPV_EVENT_NONE {
                break;
            }
            if ev.event_id == MPV_EVENT_END_FILE && !ev.data.is_null() {
                // SAFETY: Per `mpv/client.h`, `MPV_EVENT_END_FILE.data` points to `mpv_event_end_file`.
                let end = unsafe { &*(ev.data as *const MpvEventEndFile) };
                last_end = Some(match end.reason {
                    MPV_END_FILE_REASON_EOF => MpvEndFileEvent::Eof,
                    MPV_END_FILE_REASON_ERROR => {
                        let detail = self.lib.err(end.error).to_string();
                        MpvEndFileEvent::Error(detail)
                    }
                    other => MpvEndFileEvent::Other(other),
                });
            }
        }
        last_end
    }
}

impl Drop for MpvCore {
    fn drop(&mut self) {
        // SAFETY: `MpvRenderContext` is always dropped before `MpvCore` by struct field order
        // or explicit teardown; `handle` is valid and terminated exactly once here.
        unsafe { (self.lib.mpv_terminate_destroy)(self.handle.as_ptr()) };
    }
}

/// Shared repaint-coalescing state across a group of `MpvRenderContext`s (e.g. Live grid).
pub struct RepaintPacer {
    interval_ms: AtomicU64,
    scheduled: AtomicBool,
}

impl RepaintPacer {
    pub fn new(interval_ms: u64) -> Self {
        Self {
            interval_ms: AtomicU64::new(interval_ms),
            scheduled: AtomicBool::new(false),
        }
    }

    pub fn set_interval_ms(&self, interval_ms: u64) {
        self.interval_ms.store(interval_ms, Ordering::Relaxed);
    }

    pub fn clear_scheduled(&self) {
        self.scheduled.store(false, Ordering::Release);
    }
}

/// Callback state shared with `mpv_render_context_set_update_callback`.
pub struct RenderWakeupState {
    pub needs_render: AtomicBool,
    pub egui_ctx: egui::Context,
    pub pacer: Option<Arc<RepaintPacer>>,
}

unsafe extern "C" fn mpv_update_callback(cb_ctx: *mut c_void) {
    if cb_ctx.is_null() {
        return;
    }
    // SAFETY: `cb_ctx` points to a heap-allocated `Arc<RenderWakeupState>` kept alive until
    // `mpv_render_context_set_update_callback(None, null_mut())` completes in `Drop`.
    // Per libmpv rules, we ONLY set an atomic flag and request repaint; never call mpv/GL here.
    let state = unsafe { &*cb_ctx.cast::<RenderWakeupState>() };
    state.needs_render.store(true, Ordering::Release);
    if let Some(ref pacer) = state.pacer {
        let interval = pacer.interval_ms.load(Ordering::Relaxed);
        if interval == 0 {
            state.egui_ctx.request_repaint();
        } else if !pacer.scheduled.swap(true, Ordering::AcqRel) {
            state
                .egui_ctx
                .request_repaint_after(std::time::Duration::from_millis(interval));
        }
    } else {
        state.egui_ctx.request_repaint();
    }
}

/// OpenGL render context bound to the UI/GL thread.
///
/// MUST be created, rendered, and dropped on the active OpenGL thread, and MUST
/// be dropped BEFORE the associated `MpvCore`.
pub struct MpvRenderContext {
    lib: Arc<MpvLibrary>,
    ctx: NonNull<MpvRenderContextRaw>,
    wakeup_ptr: *const RenderWakeupState,
}

impl MpvRenderContext {
    /// Creates an OpenGL render context using the provided `get_proc_address` trampoline.
    ///
    /// # Safety
    /// Must be called on the thread with the active OpenGL context.
    pub unsafe fn new_opengl(
        core: &MpvCore,
        get_proc_address: unsafe extern "C" fn(
            ctx: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void,
        get_proc_address_ctx: *mut c_void,
        egui_ctx: egui::Context,
    ) -> Result<Self, MpvError> {
        unsafe {
            Self::new_opengl_paced(core, get_proc_address, get_proc_address_ctx, egui_ctx, None)
        }
    }

    /// Creates an OpenGL render context with an optional shared `RepaintPacer` to coalesce
    /// UI repaints across many concurrent streams.
    ///
    /// # Safety
    /// Must be called on the thread with the active OpenGL context.
    pub unsafe fn new_opengl_paced(
        core: &MpvCore,
        get_proc_address: unsafe extern "C" fn(
            ctx: *mut c_void,
            name: *const c_char,
        ) -> *mut c_void,
        get_proc_address_ctx: *mut c_void,
        egui_ctx: egui::Context,
        pacer: Option<Arc<RepaintPacer>>,
    ) -> Result<Self, MpvError> {
        let mut init_params = MpvOpenGlInitParams {
            get_proc_address: Some(get_proc_address),
            get_proc_address_ctx,
        };

        let mut params = [
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_API_TYPE,
                data: MPV_RENDER_API_TYPE_OPENGL.as_ptr().cast_mut().cast(),
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: (&mut init_params as *mut MpvOpenGlInitParams).cast(),
            },
            MpvRenderParam {
                param_type: 0,
                data: std::ptr::null_mut(),
            },
        ];

        let mut raw_ctx: *mut MpvRenderContextRaw = std::ptr::null_mut();
        // SAFETY: Active GL context is current on this thread; `core.handle` is initialized.
        let rc = unsafe {
            (core.lib.mpv_render_context_create)(
                &mut raw_ctx,
                core.handle.as_ptr(),
                params.as_mut_ptr(),
            )
        };
        if rc < 0 {
            return Err(core.lib.err(rc));
        }
        let ctx = NonNull::new(raw_ctx).ok_or(MpvError::CreateFailed)?;

        let wakeup = Arc::new(RenderWakeupState {
            needs_render: AtomicBool::new(false),
            egui_ctx,
            pacer,
        });
        let wakeup_ptr = Arc::into_raw(wakeup);

        // SAFETY: `wakeup_ptr` remains valid until `Drop` unregisters the callback and reclaims the `Arc`.
        unsafe {
            (core.lib.mpv_render_context_set_update_callback)(
                ctx.as_ptr(),
                Some(mpv_update_callback),
                wakeup_ptr.cast_mut().cast(),
            );
        }

        Ok(Self {
            lib: Arc::clone(core.lib()),
            ctx,
            wakeup_ptr,
        })
    }

    /// Safe wrapper creating an OpenGL render context on the active GL thread for an `eframe::Frame`.
    pub fn new_opengl_for_frame(
        core: &MpvCore,
        frame: &eframe::Frame,
        egui_ctx: egui::Context,
    ) -> Result<Self, MpvError> {
        Self::new_opengl_for_frame_paced(core, frame, egui_ctx, None)
    }

    pub fn new_opengl_for_frame_paced(
        core: &MpvCore,
        frame: &eframe::Frame,
        egui_ctx: egui::Context,
        pacer: Option<Arc<RepaintPacer>>,
    ) -> Result<Self, MpvError> {
        let gl_ctx = frame.gl().cloned().ok_or(MpvError::CreateFailed)?;
        let gl_ptr: *const eframe::glow::Context = Arc::as_ptr(&gl_ctx);
        // SAFETY: Called on the active UI/GL thread with a live `glow::Context`.
        unsafe {
            Self::new_opengl_paced(
                core,
                gl_proc_address_resolver,
                gl_ptr.cast_mut().cast(),
                egui_ctx,
                pacer,
            )
        }
    }

    pub fn take_needs_render(&self) -> bool {
        // SAFETY: `wakeup_ptr` is alive for the entire lifetime of `Self`.
        let state = unsafe { &*self.wakeup_ptr };
        state.needs_render.swap(false, Ordering::AcqRel)
    }

    /// Renders the current mpv video frame into the given OpenGL FBO.
    ///
    /// # Safety
    /// Must be called on the active OpenGL thread with `fbo` valid for `width x height`.
    pub unsafe fn render_to_fbo(
        &self,
        fbo: c_int,
        width: c_int,
        height: c_int,
    ) -> Result<(), MpvError> {
        let mut fbo_param = MpvOpenGlFbo {
            fbo,
            w: width,
            h: height,
            internal_format: 0,
        };
        let mut flip_y: c_int = 0;
        let mut params = [
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_OPENGL_FBO,
                data: (&mut fbo_param as *mut MpvOpenGlFbo).cast(),
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_FLIP_Y,
                data: (&mut flip_y as *mut c_int).cast(),
            },
            MpvRenderParam {
                param_type: 0,
                data: std::ptr::null_mut(),
            },
        ];

        // SAFETY: Active GL context on UI/GL thread; `params` is valid for the duration of the call.
        let rc =
            unsafe { (self.lib.mpv_render_context_render)(self.ctx.as_ptr(), params.as_mut_ptr()) };
        if rc < 0 {
            return Err(self.lib.err(rc));
        }
        Ok(())
    }
}

impl Drop for MpvRenderContext {
    fn drop(&mut self) {
        // SAFETY:
        // 1. Unregister callback first so no new callback invocations occur.
        // 2. Free render context on GL thread (blocks until in-flight callbacks finish per libmpv contract).
        // 3. Reclaim `Arc<RenderWakeupState>` after render context is freed.
        unsafe {
            (self.lib.mpv_render_context_set_update_callback)(
                self.ctx.as_ptr(),
                None,
                std::ptr::null_mut(),
            );
            (self.lib.mpv_render_context_free)(self.ctx.as_ptr());
            drop(Arc::from_raw(self.wakeup_ptr));
        }
    }
}

// Unused helper kept available for future property polling if needed.
#[allow(dead_code)]
fn _unused_c_double(_: c_double) {}

unsafe extern "C" fn gl_proc_address_resolver(
    _ctx: *mut c_void,
    name: *const c_char,
) -> *mut c_void {
    if name.is_null() {
        return std::ptr::null_mut();
    }
    #[cfg(windows)]
    {
        #[link(name = "opengl32")]
        unsafe extern "system" {
            fn wglGetProcAddress(lpsz_proc: *const c_char) -> *mut c_void;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetModuleHandleA(lp_module_name: *const c_char) -> *mut c_void;
            fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
        }

        // SAFETY: `name` is a NUL-terminated OpenGL function name from libmpv.
        unsafe {
            let p = wglGetProcAddress(name);
            let p_val = p as usize;
            // Per MSDN, wglGetProcAddress returns 0, 1, 2, 3, or -1 on failure; fall back to opengl32.dll.
            if p_val != 0 && p_val != 1 && p_val != 2 && p_val != 3 && p_val != usize::MAX {
                return p;
            }
            let hmod = GetModuleHandleA(c"opengl32.dll".as_ptr());
            if !hmod.is_null() {
                return GetProcAddress(hmod, name);
            }
            std::ptr::null_mut()
        }
    }
    #[cfg(unix)]
    {
        // SAFETY: `name` is a NUL-terminated OpenGL symbol name from libmpv.
        unsafe { libc::dlsym(libc::RTLD_DEFAULT, name) }
    }
    #[cfg(not(any(windows, unix)))]
    {
        std::ptr::null_mut()
    }
}
