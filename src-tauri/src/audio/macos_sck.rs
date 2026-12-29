// macOS ScreenCaptureKit & AVFoundation permission/stream FFI wrapper (`src/macos_sck.m`).

#[cfg(target_os = "macos")]
mod imp {
    use crate::audio::CaptureErrorPayload;
    use std::ffi::{c_char, c_void, CStr};

    type AudioCb = unsafe extern "C" fn(*const f32, usize, u32, *mut c_void);
    type StopCb = unsafe extern "C" fn(*const c_char, *mut c_void);

    unsafe extern "C" {
        fn enaga_sck_screen_access() -> i32;
        fn enaga_mic_request_access() -> i32;
        fn enaga_sck_start(
            on_audio: AudioCb,
            on_stop: StopCb,
            userdata: *mut c_void,
            err_buf: *mut c_char,
            err_cap: usize,
        ) -> *mut c_void;
        fn enaga_sck_stop(handle: *mut c_void);
    }

    /// Prompts on first use and blocks until answered.
    pub fn request_mic_access() -> bool {
        unsafe { enaga_mic_request_access() != 0 }
    }

    pub fn screen_access_status() -> &'static str {
        if unsafe { enaga_sck_screen_access() } != 0 {
            "granted"
        } else {
            // Note: CGPreflightScreenCaptureAccess returns false both when denied and not-determined;
            // attempting SCShareableContent triggers the macOS system prompt on first run and returns -3801 if denied.
            "unknown"
        }
    }

    type AudioCallback = Box<dyn Fn(&[f32], u32) + Send + Sync>;
    type StopCallback = Box<dyn Fn(String) + Send + Sync>;

    struct CallbackCtx {
        on_audio: AudioCallback,
        on_stop: StopCallback,
    }

    unsafe extern "C" fn audio_trampoline(
        samples: *const f32,
        count: usize,
        sample_rate: u32,
        udata: *mut c_void,
    ) {
        if samples.is_null() || udata.is_null() || count == 0 {
            return;
        }
        let ctx = unsafe { &*(udata as *const CallbackCtx) };
        let slice = unsafe { std::slice::from_raw_parts(samples, count) };
        (ctx.on_audio)(slice, sample_rate);
    }

    unsafe extern "C" fn stop_trampoline(err: *const c_char, udata: *mut c_void) {
        if udata.is_null() {
            return;
        }
        let ctx = unsafe { &*(udata as *const CallbackCtx) };
        let msg = if err.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(err) }
                .to_string_lossy()
                .into_owned()
        };
        (ctx.on_stop)(msg);
    }

    pub struct SckStream {
        handle: *mut c_void,
        ctx_ptr: *mut CallbackCtx,
    }

    unsafe impl Send for SckStream {}

    impl SckStream {
        pub fn start(
            on_audio: impl Fn(&[f32], u32) + Send + Sync + 'static,
            on_stop: impl Fn(String) + Send + Sync + 'static,
        ) -> Result<Self, CaptureErrorPayload> {
            let ctx = Box::new(CallbackCtx {
                on_audio: Box::new(on_audio),
                on_stop: Box::new(on_stop),
            });
            let ctx_ptr = Box::into_raw(ctx);
            let mut err_buf = [0u8; 512];
            let handle = unsafe {
                enaga_sck_start(
                    audio_trampoline,
                    stop_trampoline,
                    ctx_ptr as *mut c_void,
                    err_buf.as_mut_ptr() as *mut c_char,
                    err_buf.len(),
                )
            };
            if handle.is_null() {
                unsafe { drop(Box::from_raw(ctx_ptr)) };
                let nul = err_buf
                    .iter()
                    .position(|&b| b == 0)
                    .unwrap_or(err_buf.len());
                let raw = String::from_utf8_lossy(&err_buf[..nul]).into_owned();
                let code = if raw == "PERMISSION_DENIED" {
                    "permission"
                } else if raw == "NO_DISPLAY" {
                    "no-audio"
                } else if raw == "UNSUPPORTED_MACOS" {
                    "unsupported"
                } else {
                    "busy"
                };
                return Err(CaptureErrorPayload::new(code, "system", raw));
            }
            Ok(Self { handle, ctx_ptr })
        }
    }

    impl Drop for SckStream {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe { enaga_sck_stop(self.handle) };
                self.handle = std::ptr::null_mut();
            }
            if !self.ctx_ptr.is_null() {
                unsafe { drop(Box::from_raw(self.ctx_ptr)) };
                self.ctx_ptr = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) use imp::{request_mic_access, SckStream};

pub fn check_screen_access() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        imp::screen_access_status()
    }
    #[cfg(not(target_os = "macos"))]
    {
        "granted"
    }
}
