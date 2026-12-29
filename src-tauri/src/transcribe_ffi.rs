// Safe dynamic FFI binding to transcribe.cpp shared library (libtranscribe.dylib / transcribe.dll / libtranscribe.so).
use libloading::{Library, Symbol};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

pub const TRANSCRIBE_OK: c_int = 0;
pub const TRANSCRIBE_ERR_ABORTED: c_int = 13;

pub const TRANSCRIBE_ABI_MODEL_LOAD_PARAMS: c_int = 0;
pub const TRANSCRIBE_ABI_SESSION_PARAMS: c_int = 1;
pub const TRANSCRIBE_ABI_RUN_PARAMS: c_int = 2;
pub const TRANSCRIBE_ABI_DEVICE_INFO: c_int = 13;

pub const TRANSCRIBE_TASK_TRANSCRIBE: c_int = 0;
pub const TRANSCRIBE_TIMESTAMPS_NONE: c_int = 0;
pub const TRANSCRIBE_TIMESTAMPS_WORD: c_int = 3;
const TRANSCRIBE_ERR_UNSUPPORTED_TIMESTAMPS: c_int = 12;
const TRANSCRIBE_ERR_OUTPUT_TRUNCATED: c_int = 18;
const TRANSCRIBE_ERR_OUTPUT_REPETITION: c_int = 19;

/// The error of a run that never came to an end, which happens when the model keeps repeating the same words.
pub const STUCK: &str = "音声認識が同じ言葉の繰り返しで止まりました";
pub const TRANSCRIBE_PNC_MODE_DEFAULT: c_int = 0;
pub const TRANSCRIBE_PNC_MODE_ON: c_int = 2;

pub const TRANSCRIBE_BACKEND_AUTO: c_int = 0;
pub const TRANSCRIBE_BACKEND_CPU: c_int = 1;
pub const TRANSCRIBE_BACKEND_METAL: c_int = 2;
pub const TRANSCRIBE_BACKEND_VULKAN: c_int = 3;
pub const TRANSCRIBE_BACKEND_CUDA: c_int = 5;

pub const TRANSCRIBE_FEATURE_CANCELLATION: c_int = 3;
pub const TRANSCRIBE_FEATURE_PNC: c_int = 4;

#[repr(C)]
pub struct TranscribeDeviceInfo {
    pub struct_size: u64,
    pub name: *const c_char,
    pub description: *const c_char,
    pub kind: *const c_char,
    pub device_id: *const c_char,
    pub memory_total: u64,
    pub memory_free: u64,
    pub device_type: c_int,
    pub device_uuid: *const c_char,
}

#[repr(C)]
pub struct TranscribeModelLoadParams {
    pub struct_size: u64,
    pub backend: c_int,
    pub device: *mut c_void,
    pub no_mmap: bool,
    pub metadata_only: bool,
}

#[repr(C)]
pub struct TranscribeSessionParams {
    pub struct_size: u64,
    pub n_threads: c_int,
    pub kv_type: c_int,
    pub n_ctx: i32,
}

#[repr(C)]
pub struct TranscribeRunParams {
    pub struct_size: u64,
    pub task: c_int,
    pub timestamps: c_int,
    pub pnc: c_int,
    pub itn: c_int,
    pub diarize: c_int,
    pub language: *const c_char,
    pub target_language: *const c_char,
    pub keep_special_tags: bool,
    pub family: *const c_void,
    pub spec_k_drafts: i32,
    pub vocabulary: *const c_void,
    pub n_vocabulary: i32,
    pub prompt: *const c_char,
    pub prefix: *const c_char,
    pub transcript_style: c_int,
}

type AbortCallback = unsafe extern "C" fn(*mut c_void) -> bool;

unsafe extern "C" fn atomic_abort_trampoline(udata: *mut c_void) -> bool {
    if udata.is_null() {
        return false;
    }
    let flag = unsafe { &*(udata as *const AtomicBool) };
    flag.load(Ordering::SeqCst)
}

#[repr(C)]
struct TranscribeWord {
    struct_size: u64,
    t0_ms: i64,
    t1_ms: i64,
    seg_index: c_int,
    first_token: c_int,
    n_tokens: c_int,
    text: *const c_char,
}

/// A recognized word and when it was spoken, in ms from the start of the audio given.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Word {
    pub text: String,
    pub t0: i64,
    pub t1: i64,
}

/// Language setting that leaves the choice to the model (it does not report which one it picked).
pub const AUTO_LANGUAGE: &str = "auto";

#[allow(dead_code)]
pub struct TranscribeLib {
    _lib: Library,
    pub artifact_dir: PathBuf,
    fn_status_string: unsafe extern "C" fn(c_int) -> *const c_char,
    fn_abi_struct_size: unsafe extern "C" fn(c_int) -> usize,
    fn_init_backends: unsafe extern "C" fn(*const c_char) -> c_int,
    fn_init_backends_default: unsafe extern "C" fn() -> c_int,
    fn_device_count: unsafe extern "C" fn() -> c_int,
    fn_device_get: unsafe extern "C" fn(c_int) -> *mut c_void,
    fn_device_info_init: unsafe extern "C" fn(*mut TranscribeDeviceInfo),
    fn_device_get_info: unsafe extern "C" fn(*mut c_void, *mut TranscribeDeviceInfo) -> c_int,
    fn_model_load_params_init: unsafe extern "C" fn(*mut TranscribeModelLoadParams),
    fn_model_load_file: unsafe extern "C" fn(
        *const c_char,
        *const TranscribeModelLoadParams,
        *mut *mut c_void,
    ) -> c_int,
    fn_model_free: unsafe extern "C" fn(*mut c_void),
    fn_model_backend: unsafe extern "C" fn(*const c_void) -> *const c_char,
    fn_model_device: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    fn_model_supports: unsafe extern "C" fn(*const c_void, c_int) -> bool,
    fn_session_params_init: unsafe extern "C" fn(*mut TranscribeSessionParams),
    fn_session_init: unsafe extern "C" fn(
        *mut c_void,
        *const TranscribeSessionParams,
        *mut *mut c_void,
    ) -> c_int,
    fn_session_free: unsafe extern "C" fn(*mut c_void),
    fn_set_abort_callback: unsafe extern "C" fn(*mut c_void, Option<AbortCallback>, *mut c_void),
    fn_was_aborted: unsafe extern "C" fn(*const c_void) -> bool,
    fn_run_params_init: unsafe extern "C" fn(*mut TranscribeRunParams),
    fn_run:
        unsafe extern "C" fn(*mut c_void, *const f32, c_int, *const TranscribeRunParams) -> c_int,
    fn_full_text: unsafe extern "C" fn(*const c_void) -> *const c_char,
    fn_n_words: unsafe extern "C" fn(*const c_void) -> c_int,
    fn_word_init: unsafe extern "C" fn(*mut TranscribeWord),
    fn_get_word: unsafe extern "C" fn(*const c_void, c_int, *mut TranscribeWord) -> c_int,
}

unsafe impl Send for TranscribeLib {}
unsafe impl Sync for TranscribeLib {}

static GLOBAL_LIB: OnceLock<Result<TranscribeLib, String>> = OnceLock::new();

pub fn get_transcribe_lib() -> Result<&'static TranscribeLib, String> {
    match GLOBAL_LIB.get_or_init(TranscribeLib::load_and_init) {
        Ok(lib) => Ok(lib),
        Err(e) => Err(e.clone()),
    }
}

fn lib_filename() -> &'static str {
    if cfg!(target_os = "macos") {
        "libtranscribe.dylib"
    } else if cfg!(target_os = "windows") {
        "transcribe.dll"
    } else {
        "libtranscribe.so"
    }
}

fn platform_tuples() -> &'static [&'static str] {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        &["darwin-arm64-metal"]
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        &["darwin-x64-cpu"]
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        &["win32-x64-cuda", "win32-x64-cpu-vulkan"]
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        &["linux-x64-cuda", "linux-x64-cpu-vulkan"]
    } else {
        &[]
    }
}

pub fn resolve_transcribe_library_path() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("TRANSCRIBE_LIBRARY") {
        if !explicit.is_empty() {
            let p = PathBuf::from(&explicit);
            if p.exists() {
                return Ok(p);
            }
            return Err(format!("TRANSCRIBE_LIBRARY が見つかりません: {}", explicit));
        }
    }

    let file = lib_filename();
    let mut candidate_dirs = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidate_dirs.push(exe_dir.join("natives").join("transcribe"));
            candidate_dirs.push(exe_dir.join("resources").join("natives").join("transcribe"));
            candidate_dirs.push(exe_dir.to_path_buf());
            // macOS .app/Contents/Resources/natives/transcribe
            if let Some(contents) = exe_dir.parent() {
                candidate_dirs.push(
                    contents
                        .join("Resources")
                        .join("natives")
                        .join("transcribe"),
                );
                candidate_dirs.push(contents.join("Resources"));
            }
            // Dev build under target/debug or target/release -> walk up to workspace root
            let mut anc = Some(exe_dir);
            for _ in 0..5 {
                if let Some(dir) = anc {
                    candidate_dirs.push(dir.join("natives").join("transcribe"));
                    for tuple in platform_tuples() {
                        candidate_dirs
                            .push(dir.join("node_modules").join("@transcribe-cpp").join(tuple));
                    }
                    anc = dir.parent();
                }
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        let mut anc: Option<&Path> = Some(&cwd);
        for _ in 0..4 {
            if let Some(dir) = anc {
                candidate_dirs.push(dir.join("src-tauri").join("natives").join("transcribe"));
                candidate_dirs.push(dir.join("natives").join("transcribe"));
                for tuple in platform_tuples() {
                    candidate_dirs
                        .push(dir.join("node_modules").join("@transcribe-cpp").join(tuple));
                }
                anc = dir.parent();
            }
        }
    }

    for dir in candidate_dirs {
        let cand = dir.join(file);
        if cand.exists() {
            return Ok(cand);
        }
    }

    Err(format!(
        "transcribe.cpp ネイティブライブラリ ({}) が見つかりません",
        file
    ))
}

#[cfg(target_os = "windows")]
fn add_dll_search_dir(dir: &Path) {
    if let Ok(cur) = std::env::var("PATH") {
        let d = dir.to_string_lossy();
        if !cur.split(';').any(|p| p.eq_ignore_ascii_case(&d)) {
            std::env::set_var("PATH", format!("{};{}", d, cur));
        }
    }
}

unsafe fn load_sym<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    let sym: Symbol<T> = unsafe { lib.get(name) }.map_err(|e| {
        format!(
            "シンボル {} の読み込みに失敗: {}",
            String::from_utf8_lossy(name),
            e
        )
    })?;
    Ok(*sym)
}

fn cstr_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

impl TranscribeLib {
    fn load_and_init() -> Result<Self, String> {
        let lib_path = resolve_transcribe_library_path()?;
        let artifact_dir = lib_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        #[cfg(target_os = "windows")]
        add_dll_search_dir(&artifact_dir);

        // Run dlopen + backend initialization on a 4 MB stack thread (AMD/Intel Vulkan on Windows needs >= 2 MB).
        let handle = std::thread::Builder::new()
            .name("transcribe-init".to_string())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || -> Result<Self, String> {
                let lib = unsafe { Library::new(&lib_path) }
                    .map_err(|e| format!("{} を読み込めません: {}", lib_path.display(), e))?;

                unsafe {
                    let fn_status_string: unsafe extern "C" fn(c_int) -> *const c_char =
                        load_sym(&lib, b"transcribe_status_string\0")?;
                    let fn_abi_struct_size: unsafe extern "C" fn(c_int) -> usize =
                        load_sym(&lib, b"transcribe_abi_struct_size\0")?;
                    let fn_init_backends: unsafe extern "C" fn(*const c_char) -> c_int =
                        load_sym(&lib, b"transcribe_init_backends\0")?;
                    let fn_init_backends_default: unsafe extern "C" fn() -> c_int =
                        load_sym(&lib, b"transcribe_init_backends_default\0")?;
                    let fn_device_count: unsafe extern "C" fn() -> c_int =
                        load_sym(&lib, b"transcribe_device_count\0")?;
                    let fn_device_get = load_sym(&lib, b"transcribe_device_get\0")?;
                    let fn_device_info_init = load_sym(&lib, b"transcribe_device_info_init\0")?;
                    let fn_device_get_info = load_sym(&lib, b"transcribe_device_get_info\0")?;
                    let fn_model_load_params_init =
                        load_sym(&lib, b"transcribe_model_load_params_init\0")?;
                    let fn_model_load_file = load_sym(&lib, b"transcribe_model_load_file\0")?;
                    let fn_model_free = load_sym(&lib, b"transcribe_model_free\0")?;
                    let fn_model_backend = load_sym(&lib, b"transcribe_model_backend\0")?;
                    let fn_model_device = load_sym(&lib, b"transcribe_model_device\0")?;
                    let fn_model_supports = load_sym(&lib, b"transcribe_model_supports\0")?;
                    let fn_session_params_init =
                        load_sym(&lib, b"transcribe_session_params_init\0")?;
                    let fn_session_init = load_sym(&lib, b"transcribe_session_init\0")?;
                    let fn_session_free = load_sym(&lib, b"transcribe_session_free\0")?;
                    let fn_set_abort_callback = load_sym(&lib, b"transcribe_set_abort_callback\0")?;
                    let fn_was_aborted = load_sym(&lib, b"transcribe_was_aborted\0")?;
                    let fn_run_params_init = load_sym(&lib, b"transcribe_run_params_init\0")?;
                    let fn_run = load_sym(&lib, b"transcribe_run\0")?;
                    let fn_full_text = load_sym(&lib, b"transcribe_full_text\0")?;
                    let fn_n_words = load_sym(&lib, b"transcribe_n_words\0")?;
                    let fn_word_init = load_sym(&lib, b"transcribe_word_init\0")?;
                    let fn_get_word = load_sym(&lib, b"transcribe_get_word\0")?;

                    // Verify ABI struct sizes match compiled native library
                    for (id, expected, name) in [
                        (
                            TRANSCRIBE_ABI_MODEL_LOAD_PARAMS,
                            std::mem::size_of::<TranscribeModelLoadParams>(),
                            "transcribe_model_load_params",
                        ),
                        (
                            TRANSCRIBE_ABI_SESSION_PARAMS,
                            std::mem::size_of::<TranscribeSessionParams>(),
                            "transcribe_session_params",
                        ),
                        (
                            TRANSCRIBE_ABI_RUN_PARAMS,
                            std::mem::size_of::<TranscribeRunParams>(),
                            "transcribe_run_params",
                        ),
                        (
                            TRANSCRIBE_ABI_DEVICE_INFO,
                            std::mem::size_of::<TranscribeDeviceInfo>(),
                            "transcribe_device_info",
                        ),
                    ] {
                        let actual = fn_abi_struct_size(id);
                        if actual != expected {
                            return Err(format!(
                                "ABI 不一致 ({}): Rust={} bytes, native={} bytes",
                                name, expected, actual
                            ));
                        }
                    }

                    let dir_c = CString::new(artifact_dir.to_string_lossy().as_bytes())
                        .map_err(|e| e.to_string())?;
                    let mut st = fn_init_backends(dir_c.as_ptr());
                    if st != TRANSCRIBE_OK {
                        st = fn_init_backends_default();
                    }
                    let count = fn_device_count();
                    if st != TRANSCRIBE_OK || count <= 0 {
                        let msg = cstr_to_string(fn_status_string(st));
                        return Err(format!(
                            "計算バックエンドの初期化に失敗しました: {} (status {}, devices {})",
                            msg, st, count
                        ));
                    }

                    Ok(Self {
                        _lib: lib,
                        artifact_dir,
                        fn_status_string,
                        fn_abi_struct_size,
                        fn_init_backends,
                        fn_init_backends_default,
                        fn_device_count,
                        fn_device_get,
                        fn_device_info_init,
                        fn_device_get_info,
                        fn_model_load_params_init,
                        fn_model_load_file,
                        fn_model_free,
                        fn_model_backend,
                        fn_model_device,
                        fn_model_supports,
                        fn_session_params_init,
                        fn_session_init,
                        fn_session_free,
                        fn_set_abort_callback,
                        fn_was_aborted,
                        fn_run_params_init,
                        fn_run,
                        fn_full_text,
                        fn_n_words,
                        fn_word_init,
                        fn_get_word,
                    })
                }
            })
            .map_err(|e| e.to_string())?;

        handle
            .join()
            .map_err(|_| "transcribe 初期化スレッドが異常終了しました".to_string())?
    }

    /// A function of the library this app needs only in one place.
    ///
    /// # Safety
    /// `T` must be the function's exact type.
    pub(crate) unsafe fn symbol<T: Copy>(&self, name: &[u8]) -> Result<T, String> {
        unsafe { load_sym(&self._lib, name) }
    }

    pub(crate) fn check_abi(&self, id: c_int, size: usize) -> Result<(), String> {
        let actual = unsafe { (self.fn_abi_struct_size)(id) };
        if actual == size {
            Ok(())
        } else {
            Err(format!(
                "ABI 不一致 ({id}): Rust={size} bytes, native={actual} bytes"
            ))
        }
    }

    /// # Safety
    /// `model` came from `load_model` and has no sessions left.
    pub(crate) unsafe fn free_model(&self, model: *mut c_void) {
        unsafe { (self.fn_model_free)(model) }
    }

    pub fn status_message(&self, status: c_int) -> String {
        cstr_to_string(unsafe { (self.fn_status_string)(status) })
    }

    pub fn list_devices(&self) -> Vec<String> {
        let count = unsafe { (self.fn_device_count)() };
        let mut out = Vec::new();
        for i in 0..count {
            let dev = unsafe { (self.fn_device_get)(i) };
            if dev.is_null() {
                continue;
            }
            let mut info: TranscribeDeviceInfo = unsafe { std::mem::zeroed() };
            unsafe { (self.fn_device_info_init)(&mut info) };
            if unsafe { (self.fn_device_get_info)(dev, &mut info) } == TRANSCRIBE_OK {
                let kind = cstr_to_string(info.kind);
                let desc = cstr_to_string(info.description);
                let name = cstr_to_string(info.name);
                let label = if desc.is_empty() { name } else { desc };
                out.push(format!("{}: {}", kind, label));
            }
        }
        out
    }

    fn device_description(&self, dev: *mut c_void) -> Option<String> {
        if dev.is_null() {
            return None;
        }
        let mut info: TranscribeDeviceInfo = unsafe { std::mem::zeroed() };
        unsafe { (self.fn_device_info_init)(&mut info) };
        if unsafe { (self.fn_device_get_info)(dev, &mut info) } != TRANSCRIBE_OK {
            return None;
        }
        let desc = cstr_to_string(info.description);
        if !desc.is_empty() {
            return Some(desc);
        }
        let name = cstr_to_string(info.name);
        if !name.is_empty() {
            Some(name)
        } else {
            None
        }
    }
}

pub struct LoadedAsr {
    lib: &'static TranscribeLib,
    model: *mut c_void,
    session: *mut c_void,
    pub backend: String,
    pub device: Option<String>,
    pub supports_pnc: bool,
    pub supports_cancel: bool,
    /// Cleared when the model turns out to have no word times.
    word_times: bool,
}

unsafe impl Send for LoadedAsr {}

impl Drop for LoadedAsr {
    fn drop(&mut self) {
        unsafe {
            if !self.session.is_null() {
                (self.lib.fn_session_free)(self.session);
                self.session = std::ptr::null_mut();
            }
            if !self.model.is_null() {
                (self.lib.fn_model_free)(self.model);
                self.model = std::ptr::null_mut();
            }
        }
    }
}

fn backend_code(name: &str) -> c_int {
    match name {
        "cpu" => TRANSCRIBE_BACKEND_CPU,
        "metal" => TRANSCRIBE_BACKEND_METAL,
        "vulkan" => TRANSCRIBE_BACKEND_VULKAN,
        "cuda" => TRANSCRIBE_BACKEND_CUDA,
        _ => TRANSCRIBE_BACKEND_AUTO,
    }
}

pub(crate) fn load_model(
    lib: &TranscribeLib,
    path: &str,
    backend: &str,
) -> Result<*mut c_void, String> {
    let path_c = CString::new(path).map_err(|e| e.to_string())?;
    unsafe {
        let mut mparams: TranscribeModelLoadParams = std::mem::zeroed();
        (lib.fn_model_load_params_init)(&mut mparams);
        mparams.backend = backend_code(backend);
        let mut model: *mut c_void = std::ptr::null_mut();
        let st = (lib.fn_model_load_file)(path_c.as_ptr(), &mparams, &mut model);
        if st != TRANSCRIBE_OK || model.is_null() {
            return Err(format!(
                "モデルの読み込みに失敗しました: {} (status {})",
                lib.status_message(st),
                st
            ));
        }
        Ok(model)
    }
}

impl LoadedAsr {
    pub fn load(model_path: &str, backend: &str, n_threads: usize) -> Result<Self, String> {
        let lib = get_transcribe_lib()?;
        let model_ptr = load_model(lib, model_path, backend)?;

        unsafe {
            let mut sparams: TranscribeSessionParams = std::mem::zeroed();
            (lib.fn_session_params_init)(&mut sparams);
            sparams.n_threads = n_threads as c_int;

            let mut sess_ptr: *mut c_void = std::ptr::null_mut();
            let st_s = (lib.fn_session_init)(model_ptr, &sparams, &mut sess_ptr);
            if st_s != TRANSCRIBE_OK || sess_ptr.is_null() {
                (lib.fn_model_free)(model_ptr);
                return Err(format!(
                    "推論セッションの作成に失敗しました: {} (status {})",
                    lib.status_message(st_s),
                    st_s
                ));
            }

            let actual_backend = cstr_to_string((lib.fn_model_backend)(model_ptr));
            let dev_ptr = (lib.fn_model_device)(model_ptr);
            let device = lib.device_description(dev_ptr);
            let supports_pnc = (lib.fn_model_supports)(model_ptr, TRANSCRIBE_FEATURE_PNC);
            let supports_cancel =
                (lib.fn_model_supports)(model_ptr, TRANSCRIBE_FEATURE_CANCELLATION);

            Ok(Self {
                lib,
                model: model_ptr,
                session: sess_ptr,
                backend: actual_backend,
                device,
                supports_pnc,
                supports_cancel,
                word_times: true,
            })
        }
    }

    /// Runs offline/segment inference synchronously on the current worker thread.
    pub fn run(
        &mut self,
        pcm: &[f32],
        language: &str,
        abort_flag: Option<&AtomicBool>,
        timed: bool,
    ) -> Result<Option<String>, String> {
        if let Some(f) = abort_flag {
            if f.load(Ordering::SeqCst) {
                return Ok(None);
            }
        }
        let lang_c = CString::new(language).map_err(|e| e.to_string())?;

        unsafe {
            if self.supports_cancel {
                if let Some(flag) = abort_flag {
                    (self.lib.fn_set_abort_callback)(
                        self.session,
                        Some(atomic_abort_trampoline),
                        flag as *const AtomicBool as *mut c_void,
                    );
                } else {
                    (self.lib.fn_set_abort_callback)(self.session, None, std::ptr::null_mut());
                }
            }

            let mut rparams: TranscribeRunParams = std::mem::zeroed();
            (self.lib.fn_run_params_init)(&mut rparams);
            rparams.task = TRANSCRIBE_TASK_TRANSCRIBE;
            rparams.timestamps = if timed && self.word_times {
                TRANSCRIBE_TIMESTAMPS_WORD
            } else {
                TRANSCRIBE_TIMESTAMPS_NONE
            };
            // No language given = the model picks it from the audio.
            rparams.language = if language == AUTO_LANGUAGE {
                std::ptr::null()
            } else {
                lang_c.as_ptr()
            };
            rparams.pnc = if self.supports_pnc {
                TRANSCRIBE_PNC_MODE_ON
            } else {
                TRANSCRIBE_PNC_MODE_DEFAULT
            };

            let mut st =
                (self.lib.fn_run)(self.session, pcm.as_ptr(), pcm.len() as c_int, &rparams);
            if st == TRANSCRIBE_ERR_UNSUPPORTED_TIMESTAMPS {
                self.word_times = false;
                rparams.timestamps = TRANSCRIBE_TIMESTAMPS_NONE;
                st = (self.lib.fn_run)(self.session, pcm.as_ptr(), pcm.len() as c_int, &rparams);
            }

            if self.supports_cancel && abort_flag.is_some() {
                (self.lib.fn_set_abort_callback)(self.session, None, std::ptr::null_mut());
            }

            if st == TRANSCRIBE_ERR_ABORTED || (self.lib.fn_was_aborted)(self.session) {
                return Ok(None);
            }
            if let Some(f) = abort_flag {
                if f.load(Ordering::SeqCst) {
                    return Ok(None);
                }
            }
            if matches!(
                st,
                TRANSCRIBE_ERR_OUTPUT_TRUNCATED | TRANSCRIBE_ERR_OUTPUT_REPETITION
            ) {
                return Err(STUCK.to_string());
            }
            if st != TRANSCRIBE_OK {
                return Err(format!(
                    "音声認識エラー: {} (status {})",
                    self.lib.status_message(st),
                    st
                ));
            }

            Ok(Some(cstr_to_string((self.lib.fn_full_text)(self.session))))
        }
    }

    /// Words of the last run; empty unless it was timed.
    pub fn words(&self) -> Vec<Word> {
        unsafe {
            (0..(self.lib.fn_n_words)(self.session))
                .filter_map(|i| {
                    let mut w: TranscribeWord = std::mem::zeroed();
                    (self.lib.fn_word_init)(&mut w);
                    ((self.lib.fn_get_word)(self.session, i, &mut w) == TRANSCRIBE_OK).then(|| {
                        Word {
                            text: cstr_to_string(w.text),
                            t0: w.t0_ms,
                            t1: w.t1_ms,
                        }
                    })
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_native_transcribe_and_verifies_abi_and_backends() {
        if resolve_transcribe_library_path().is_ok() {
            let lib =
                get_transcribe_lib().expect("transcribe.cpp native library should initialize");
            let devices = lib.list_devices();
            assert!(
                !devices.is_empty(),
                "should detect at least one compute device"
            );
        }
    }
}
