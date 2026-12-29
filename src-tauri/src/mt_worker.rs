// Isolated translation worker process (`enaga --mt-worker`).
// Runs llama.cpp via dynamic FFI in a separate OS process so its ggml never collides with transcribe.cpp's ggml.
use crate::scheduler::resolve_threads;
use libloading::{Library, Symbol};
use serde::{Deserialize, Serialize};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LlamaModelParams {
    pub devices: *mut *mut c_void,
    pub tensor_buft_overrides: *const c_void,
    pub n_gpu_layers: i32,
    pub split_mode: i32,
    pub load_mode: i32,
    pub lazy_mode: i32,
    pub main_gpu: i32,
    pub tensor_split: *const f32,
    pub progress_callback: *const c_void,
    pub progress_callback_user_data: *mut c_void,
    pub kv_overrides: *const c_void,
    pub vocab_only: bool,
    pub check_tensors: bool,
    pub use_extra_bufts: bool,
    pub no_host: bool,
    pub no_alloc: bool,
    pub load_mtp: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LlamaContextParams {
    pub n_ctx: u32,
    pub n_batch: u32,
    pub n_ubatch: u32,
    pub n_seq_max: u32,
    pub n_rs_seq: u32,
    pub n_outputs_max: u32,
    pub n_outputs_max_per_seq: u32,
    pub n_threads: i32,
    pub n_threads_batch: i32,
    pub ctx_type: i32,
    pub rope_scaling_type: i32,
    pub pooling_type: i32,
    pub attention_type: i32,
    pub flash_attn_type: i32,
    pub rope_freq_base: f32,
    pub rope_freq_scale: f32,
    pub yarn_ext_factor: f32,
    pub yarn_attn_factor: f32,
    pub yarn_beta_fast: f32,
    pub yarn_beta_slow: f32,
    pub yarn_orig_ctx: u32,
    pub cb_eval: *const c_void,
    pub cb_eval_user_data: *mut c_void,
    pub type_k: i32,
    pub type_v: i32,
    pub moe_cache_size: usize,
    pub moe_cache_cpu_share: f32,
    pub abort_callback: *const c_void,
    pub abort_callback_data: *mut c_void,
    pub embeddings: bool,
    pub offload_kqv: bool,
    pub no_perf: bool,
    pub op_offload: bool,
    pub swa_full: bool,
    pub kv_unified: bool,
    pub samplers: *mut c_void,
    pub n_samplers: usize,
    pub ctx_other: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LlamaBatch {
    pub n_tokens: i32,
    pub token: *mut i32,
    pub embd: *mut f32,
    pub pos: *mut i32,
    pub n_seq_id: *mut i32,
    pub seq_id: *mut *mut i32,
    pub logits: *mut i8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LlamaSamplerChainParams {
    pub no_perf: bool,
}

type LogCallback = unsafe extern "C" fn(c_int, *const c_char, *mut c_void);
unsafe extern "C" fn silent_llama_log(_level: c_int, _text: *const c_char, _udata: *mut c_void) {}

struct LlamaFfi {
    _ggml_base: Option<Library>,
    _ggml: Library,
    _llama: Library,
    pub gpu_label: String,
    fn_model_default_params: unsafe extern "C" fn() -> LlamaModelParams,
    fn_context_default_params: unsafe extern "C" fn() -> LlamaContextParams,
    fn_sampler_chain_default_params: unsafe extern "C" fn() -> LlamaSamplerChainParams,
    fn_model_load_from_file: unsafe extern "C" fn(*const c_char, LlamaModelParams) -> *mut c_void,
    fn_model_free: unsafe extern "C" fn(*mut c_void),
    fn_init_from_model: unsafe extern "C" fn(*mut c_void, LlamaContextParams) -> *mut c_void,
    fn_free: unsafe extern "C" fn(*mut c_void),
    fn_get_memory: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    fn_memory_clear: unsafe extern "C" fn(*mut c_void, bool),
    fn_model_get_vocab: unsafe extern "C" fn(*const c_void) -> *const c_void,
    fn_vocab_n_tokens: unsafe extern "C" fn(*const c_void) -> i32,
    fn_vocab_is_eog: unsafe extern "C" fn(*const c_void, i32) -> bool,
    fn_tokenize:
        unsafe extern "C" fn(*const c_void, *const c_char, i32, *mut i32, i32, bool, bool) -> i32,
    fn_token_to_piece: unsafe extern "C" fn(*const c_void, i32, *mut c_char, i32, i32, bool) -> i32,
    fn_batch_get_one: unsafe extern "C" fn(*mut i32, i32) -> LlamaBatch,
    fn_decode: unsafe extern "C" fn(*mut c_void, LlamaBatch) -> i32,
    fn_sampler_chain_init: unsafe extern "C" fn(LlamaSamplerChainParams) -> *mut c_void,
    fn_sampler_chain_add: unsafe extern "C" fn(*mut c_void, *mut c_void),
    fn_sampler_init_greedy: unsafe extern "C" fn() -> *mut c_void,
    fn_sampler_init_penalties: unsafe extern "C" fn(i32, i32, f32, f32, f32) -> *mut c_void,
    fn_sampler_sample: unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> i32,
    fn_sampler_free: unsafe extern "C" fn(*mut c_void),
}

unsafe fn sym<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    let s: Symbol<T> = unsafe { lib.get(name) }.map_err(|e| {
        format!(
            "llama シンボル {} の取得に失敗: {}",
            String::from_utf8_lossy(name),
            e
        )
    })?;
    Ok(*s)
}

fn candidate_llama_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(explicit) = std::env::var("ENAGA_LLAMA_DIR") {
        if !explicit.is_empty() {
            dirs.push(PathBuf::from(explicit));
        }
    }

    let push_base = |dirs: &mut Vec<PathBuf>, base: &Path| {
        dirs.push(base.join("natives").join("llama-vulkan"));
        dirs.push(base.join("natives").join("llama"));
        dirs.push(base.join("resources").join("natives").join("llama-vulkan"));
        dirs.push(base.join("resources").join("natives").join("llama"));
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            dirs.push(
                base.join("node_modules")
                    .join("@node-llama-cpp")
                    .join("mac-arm64-metal")
                    .join("bins")
                    .join("mac-arm64-metal"),
            );
        } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            dirs.push(
                base.join("node_modules")
                    .join("@node-llama-cpp")
                    .join("win-x64-vulkan")
                    .join("bins")
                    .join("win-x64-vulkan"),
            );
            dirs.push(
                base.join("node_modules")
                    .join("@node-llama-cpp")
                    .join("win-x64")
                    .join("bins")
                    .join("win-x64"),
            );
        }
    };

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            push_base(&mut dirs, exe_dir);
            if let Some(contents) = exe_dir.parent() {
                push_base(&mut dirs, &contents.join("Resources"));
            }
            let mut anc = Some(exe_dir);
            for _ in 0..5 {
                if let Some(d) = anc {
                    push_base(&mut dirs, d);
                    anc = d.parent();
                }
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        let mut anc: Option<&Path> = Some(&cwd);
        for _ in 0..4 {
            if let Some(d) = anc {
                push_base(&mut dirs, &d.join("src-tauri"));
                push_base(&mut dirs, d);
                anc = d.parent();
            }
        }
    }

    dirs
}

fn find_lib_in_dir(dir: &Path, prefix: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let ext = if cfg!(target_os = "macos") {
        ".dylib"
    } else if cfg!(target_os = "windows") {
        ".dll"
    } else {
        ".so"
    };
    let mut matches: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                return false;
            };
            let lower = name.to_ascii_lowercase();
            lower.ends_with(ext)
                && (lower.starts_with(prefix) || lower.starts_with(&format!("lib{}", prefix)))
                && !lower.contains("common")
                && !lower.contains("addon")
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

#[cfg(target_os = "windows")]
fn prepend_path(dir: &Path) {
    if let Ok(cur) = std::env::var("PATH") {
        let d = dir.to_string_lossy();
        if !cur.split(';').any(|p| p.eq_ignore_ascii_case(&d)) {
            std::env::set_var("PATH", format!("{};{}", d, cur));
        }
    }
}

impl LlamaFfi {
    fn load() -> Result<Self, String> {
        let mut errors = Vec::new();
        for dir in candidate_llama_dirs() {
            if !dir.exists() {
                continue;
            }
            let Some(llama_path) =
                find_lib_in_dir(&dir, "llama.").or_else(|| find_lib_in_dir(&dir, "llama"))
            else {
                continue;
            };
            let Some(ggml_path) = find_lib_in_dir(&dir, "ggml.").or_else(|| {
                let exact = if cfg!(target_os = "windows") {
                    dir.join("ggml.dll")
                } else if cfg!(target_os = "macos") {
                    dir.join("libggml.dylib")
                } else {
                    dir.join("libggml.so")
                };
                exact.exists().then_some(exact)
            }) else {
                continue;
            };

            match Self::try_load_from(&dir, &ggml_path, &llama_path) {
                Ok(ffi) => return Ok(ffi),
                Err(e) => errors.push(format!("{}: {}", dir.display(), e)),
            }
        }
        if errors.is_empty() {
            Err("翻訳エンジン (libllama) のネイティブライブラリが見つかりません".to_string())
        } else {
            Err(format!(
                "翻訳エンジン (libllama) の読み込みに失敗しました: {}",
                errors.join(" / ")
            ))
        }
    }

    fn try_load_from(dir: &Path, ggml_path: &Path, llama_path: &Path) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        prepend_path(dir);

        unsafe {
            let base_name = if cfg!(target_os = "windows") {
                "ggml-base.dll"
            } else if cfg!(target_os = "macos") {
                "libggml-base.dylib"
            } else {
                "libggml-base.so"
            };
            let base_path = dir.join(base_name);
            let ggml_base = if base_path.exists() {
                Some(Library::new(&base_path).map_err(|e| e.to_string())?)
            } else {
                None
            };
            let ggml = Library::new(ggml_path).map_err(|e| e.to_string())?;
            let llama = Library::new(llama_path).map_err(|e| e.to_string())?;

            if let Ok(fn_log_set) = sym::<unsafe extern "C" fn(Option<LogCallback>, *mut c_void)>(
                &llama,
                b"llama_log_set\0",
            ) {
                fn_log_set(Some(silent_llama_log), std::ptr::null_mut());
            }

            if let Ok(fn_reg_count) =
                sym::<unsafe extern "C" fn() -> usize>(&ggml, b"ggml_backend_reg_count\0")
            {
                let _ = fn_reg_count();
            }
            if let Ok(fn_load_all) = sym::<unsafe extern "C" fn(*const c_char)>(
                &ggml,
                b"ggml_backend_load_all_from_path\0",
            ) {
                if let Ok(dir_c) = CString::new(dir.to_string_lossy().as_bytes()) {
                    fn_load_all(dir_c.as_ptr());
                }
            }

            let fn_backend_init: unsafe extern "C" fn() = sym(&llama, b"llama_backend_init\0")?;
            fn_backend_init();

            // Detect GPU backend label
            let mut gpu_label = "cpu".to_string();
            let base_ref = ggml_base.as_ref().unwrap_or(&ggml);
            if let (Ok(fn_dev_count), Ok(fn_dev_get), Ok(fn_dev_type), Ok(fn_dev_name)) = (
                sym::<unsafe extern "C" fn() -> usize>(&ggml, b"ggml_backend_dev_count\0"),
                sym::<unsafe extern "C" fn(usize) -> *mut c_void>(&ggml, b"ggml_backend_dev_get\0"),
                sym::<unsafe extern "C" fn(*mut c_void) -> c_int>(
                    base_ref,
                    b"ggml_backend_dev_type\0",
                ),
                sym::<unsafe extern "C" fn(*mut c_void) -> *const c_char>(
                    base_ref,
                    b"ggml_backend_dev_name\0",
                ),
            ) {
                let n = fn_dev_count();
                for i in 0..n {
                    let dev = fn_dev_get(i);
                    if dev.is_null() {
                        continue;
                    }
                    let dt = fn_dev_type(dev);
                    // 1 = GGML_BACKEND_DEVICE_TYPE_GPU, 2 = IGPU
                    if dt == 1 || dt == 2 {
                        let raw_name = fn_dev_name(dev);
                        if !raw_name.is_null() {
                            let name = CStr::from_ptr(raw_name)
                                .to_string_lossy()
                                .to_ascii_lowercase();
                            if !name.is_empty() {
                                gpu_label = name;
                                break;
                            }
                        }
                    }
                }
            }

            let fn_model_default_params = sym(&llama, b"llama_model_default_params\0")?;
            let fn_context_default_params = sym(&llama, b"llama_context_default_params\0")?;
            let fn_sampler_chain_default_params =
                sym(&llama, b"llama_sampler_chain_default_params\0")?;
            let fn_model_load_from_file = sym(&llama, b"llama_model_load_from_file\0")?;
            let fn_model_free = sym(&llama, b"llama_model_free\0")?;
            let fn_init_from_model = sym(&llama, b"llama_init_from_model\0")?;
            let fn_free = sym(&llama, b"llama_free\0")?;
            let fn_get_memory = sym(&llama, b"llama_get_memory\0")?;
            let fn_memory_clear = sym(&llama, b"llama_memory_clear\0")?;
            let fn_model_get_vocab = sym(&llama, b"llama_model_get_vocab\0")?;
            let fn_vocab_n_tokens = sym(&llama, b"llama_vocab_n_tokens\0")?;
            let fn_vocab_is_eog = sym(&llama, b"llama_vocab_is_eog\0")?;
            let fn_tokenize = sym(&llama, b"llama_tokenize\0")?;
            let fn_token_to_piece = sym(&llama, b"llama_token_to_piece\0")?;
            let fn_batch_get_one = sym(&llama, b"llama_batch_get_one\0")?;
            let fn_decode = sym(&llama, b"llama_decode\0")?;
            let fn_sampler_chain_init = sym(&llama, b"llama_sampler_chain_init\0")?;
            let fn_sampler_chain_add = sym(&llama, b"llama_sampler_chain_add\0")?;
            let fn_sampler_init_greedy = sym(&llama, b"llama_sampler_init_greedy\0")?;
            let fn_sampler_init_penalties = sym(&llama, b"llama_sampler_init_penalties\0")?;
            let fn_sampler_sample = sym(&llama, b"llama_sampler_sample\0")?;
            let fn_sampler_free = sym(&llama, b"llama_sampler_free\0")?;

            Ok(Self {
                _ggml_base: ggml_base,
                _ggml: ggml,
                _llama: llama,
                gpu_label,
                fn_model_default_params,
                fn_context_default_params,
                fn_sampler_chain_default_params,
                fn_model_load_from_file,
                fn_model_free,
                fn_init_from_model,
                fn_free,
                fn_get_memory,
                fn_memory_clear,
                fn_model_get_vocab,
                fn_vocab_n_tokens,
                fn_vocab_is_eog,
                fn_tokenize,
                fn_token_to_piece,
                fn_batch_get_one,
                fn_decode,
                fn_sampler_chain_init,
                fn_sampler_chain_add,
                fn_sampler_init_greedy,
                fn_sampler_init_penalties,
                fn_sampler_sample,
                fn_sampler_free,
            })
        }
    }
}

struct LoadedMt {
    model: *mut c_void,
    ctx: *mut c_void,
    vocab: *const c_void,
    key: String,
    is_hy: bool,
}

impl LoadedMt {
    unsafe fn free(&mut self, ffi: &LlamaFfi) {
        if !self.ctx.is_null() {
            unsafe { (ffi.fn_free)(self.ctx) };
            self.ctx = std::ptr::null_mut();
        }
        if !self.model.is_null() {
            unsafe { (ffi.fn_model_free)(self.model) };
            self.model = std::ptr::null_mut();
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum WorkerReq {
    Load {
        id: u64,
        #[serde(rename = "modelPath")]
        model_path: String,
        threads: Option<usize>,
    },
    Translate {
        id: u64,
        text: String,
        to: String,
    },
    Unload {
        id: u64,
    },
}

#[derive(Serialize)]
struct WorkerResp {
    id: u64,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    gpu: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn lang_full_name(code: &str) -> &str {
    match code {
        "en" => "English",
        "ja" => "Japanese",
        "zh-hans" => "Simplified Chinese",
        "zh-hant" => "Traditional Chinese",
        "ko" => "Korean",
        other => other,
    }
}

fn strip_control_tags(s: &str) -> String {
    let mut out = s.to_string();
    for (open, close) in [("<|plamo:", "|>"), ("<｜hy_", "｜>")] {
        while let Some(idx) = out.find(open) {
            if let Some(end_rel) = out[idx + open.len()..].find(close) {
                let end = idx + open.len() + end_rel + close.len();
                out.replace_range(idx..end, "");
            } else {
                break;
            }
        }
    }
    out
}

unsafe fn tokenize_segment(
    ffi: &LlamaFfi,
    vocab: *const c_void,
    text: &str,
    parse_special: bool,
) -> Result<Vec<i32>, String> {
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let mut cap = (text.len() as i32).saturating_add(16);
    let mut buf = vec![0i32; cap as usize];
    let n = unsafe {
        (ffi.fn_tokenize)(
            vocab,
            text.as_ptr() as *const c_char,
            text.len() as i32,
            buf.as_mut_ptr(),
            cap,
            false,
            parse_special,
        )
    };
    if n < 0 {
        cap = -n;
        buf.resize(cap as usize, 0);
        let n2 = unsafe {
            (ffi.fn_tokenize)(
                vocab,
                text.as_ptr() as *const c_char,
                text.len() as i32,
                buf.as_mut_ptr(),
                cap,
                false,
                parse_special,
            )
        };
        if n2 < 0 {
            return Err("トークナイズに失敗しました".to_string());
        }
        buf.truncate(n2 as usize);
        Ok(buf)
    } else {
        buf.truncate(n as usize);
        Ok(buf)
    }
}

unsafe fn token_piece_bytes(ffi: &LlamaFfi, vocab: *const c_void, token: i32) -> Vec<u8> {
    let mut buf = vec![0u8; 128];
    let n = unsafe {
        (ffi.fn_token_to_piece)(
            vocab,
            token,
            buf.as_mut_ptr() as *mut c_char,
            buf.len() as i32,
            0,
            true,
        )
    };
    if n < 0 {
        let need = (-n) as usize;
        buf.resize(need, 0);
        let n2 = unsafe {
            (ffi.fn_token_to_piece)(
                vocab,
                token,
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as i32,
                0,
                true,
            )
        };
        if n2 > 0 {
            buf.truncate(n2 as usize);
            return buf;
        }
        return Vec::new();
    }
    buf.truncate(n as usize);
    buf
}

fn lower_process_priority() {
    #[cfg(unix)]
    unsafe {
        libc_nice();
    }
    #[cfg(target_os = "windows")]
    {
        // BELOW_NORMAL_PRIORITY_CLASS = 0x00004000 is set by parent on spawn.
    }
}

#[cfg(unix)]
unsafe fn libc_nice() {
    unsafe extern "C" {
        fn nice(inc: c_int) -> c_int;
    }
    let _ = unsafe { nice(10) };
}

pub fn run_worker_stdio() {
    lower_process_priority();

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut ffi_opt: Option<LlamaFfi> = None;
    let mut loaded: Option<LoadedMt> = None;

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let req: WorkerReq = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let _ = writeln!(
                    stdout,
                    "{}",
                    serde_json::to_string(&WorkerResp {
                        id: 0,
                        ok: false,
                        gpu: None,
                        text: None,
                        error: Some(format!("invalid request: {}", e)),
                    })
                    .unwrap_or_default()
                );
                let _ = stdout.flush();
                continue;
            }
        };

        let resp = match req {
            WorkerReq::Unload { id } => {
                if let (Some(ffi), Some(mut m)) = (ffi_opt.as_ref(), loaded.take()) {
                    unsafe { m.free(ffi) };
                }
                WorkerResp {
                    id,
                    ok: true,
                    gpu: None,
                    text: None,
                    error: None,
                }
            }
            WorkerReq::Load {
                id,
                model_path,
                threads,
            } => {
                let res = (|| -> Result<String, String> {
                    if ffi_opt.is_none() {
                        ffi_opt = Some(LlamaFfi::load()?);
                    }
                    let ffi = ffi_opt.as_ref().unwrap();
                    let threads_cfg = threads.unwrap_or(0);
                    let key = format!("{}|{}", model_path, threads_cfg);
                    if loaded.as_ref().is_some_and(|m| m.key == key) {
                        return Ok(ffi.gpu_label.clone());
                    }
                    if let Some(mut prev) = loaded.take() {
                        unsafe { prev.free(ffi) };
                    }

                    let avail = std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(4);
                    let n_threads = resolve_threads(threads_cfg, avail, None) as i32;
                    let path_c = CString::new(model_path.as_str()).map_err(|e| e.to_string())?;

                    unsafe {
                        let mut mparams = (ffi.fn_model_default_params)();
                        mparams.n_gpu_layers = -1; // offload all layers when GPU backend is present
                        let model = (ffi.fn_model_load_from_file)(path_c.as_ptr(), mparams);
                        if model.is_null() {
                            return Err(format!(
                                "翻訳モデルの読み込みに失敗しました: {}",
                                model_path
                            ));
                        }

                        let mut cparams = (ffi.fn_context_default_params)();
                        cparams.n_ctx = 2048;
                        cparams.n_batch = 2048;
                        cparams.n_ubatch = 512;
                        cparams.n_threads = n_threads;
                        cparams.n_threads_batch = n_threads;

                        let ctx = (ffi.fn_init_from_model)(model, cparams);
                        if ctx.is_null() {
                            (ffi.fn_model_free)(model);
                            return Err("翻訳コンテキストの初期化に失敗しました".to_string());
                        }
                        let vocab = (ffi.fn_model_get_vocab)(model);
                        let is_hy = model_path.to_ascii_lowercase().contains("hy-mt");
                        loaded = Some(LoadedMt {
                            model,
                            ctx,
                            vocab,
                            key,
                            is_hy,
                        });
                        Ok(ffi.gpu_label.clone())
                    }
                })();

                match res {
                    Ok(gpu) => WorkerResp {
                        id,
                        ok: true,
                        gpu: Some(gpu),
                        text: None,
                        error: None,
                    },
                    Err(e) => WorkerResp {
                        id,
                        ok: false,
                        gpu: None,
                        text: None,
                        error: Some(e),
                    },
                }
            }
            WorkerReq::Translate { id, text, to } => {
                let res = (|| -> Result<String, String> {
                    let Some(ffi) = ffi_opt.as_ref() else {
                        return Err("model not loaded".to_string());
                    };
                    let Some(m) = loaded.as_mut() else {
                        return Err("model not loaded".to_string());
                    };

                    let clean = strip_control_tags(&text);
                    let max_tokens = (text.chars().count() * 4 + 64).min(1024);

                    unsafe {
                        let mem = (ffi.fn_get_memory)(m.ctx);
                        if !mem.is_null() {
                            (ffi.fn_memory_clear)(mem, true);
                        }

                        let (mut prompt_tokens, stop_triggers): (Vec<i32>, &[&str]) = if m.is_hy {
                            let mut toks = tokenize_segment(
                                ffi,
                                m.vocab,
                                "<｜hy_begin▁of▁sentence｜><｜hy_User｜>",
                                true,
                            )?;
                            let body = format!(
                                "Translate the following text into {}. Note that you should only output the translated result without any additional explanation:\n\n{}",
                                lang_full_name(&to),
                                clean
                            );
                            toks.extend(tokenize_segment(ffi, m.vocab, &body, false)?);
                            toks.extend(tokenize_segment(
                                ffi,
                                m.vocab,
                                "<｜hy_Assistant｜>",
                                true,
                            )?);
                            (toks, &["<｜hy_place▁holder▁no▁2｜>", "<｜hy_User｜>"])
                        } else {
                            let prompt = format!(
                                "<|plamo:tag|>dataset<|plamo:msg|>translation<|plamo:tag|>input<|plamo:msg|>{}<|plamo:tag|>output<|plamo:key|>lang<|plamo:val|>{}<|plamo:msg|>",
                                clean, to
                            );
                            (
                                tokenize_segment(ffi, m.vocab, &prompt, true)?,
                                &["<|plamo:tag|>", "<|plamo:bos|>"],
                            )
                        };

                        if prompt_tokens.is_empty() {
                            return Ok(String::new());
                        }
                        // Truncate prompt if it ever exceeds context window headroom
                        let max_prompt = 2048usize.saturating_sub(max_tokens.min(512) + 16);
                        if prompt_tokens.len() > max_prompt {
                            prompt_tokens.truncate(max_prompt);
                        }

                        let chain_params = (ffi.fn_sampler_chain_default_params)();
                        let sampler = (ffi.fn_sampler_chain_init)(chain_params);
                        if m.is_hy {
                            let n_vocab = (ffi.fn_vocab_n_tokens)(m.vocab);
                            let pen = (ffi.fn_sampler_init_penalties)(n_vocab, 64, 1.05, 0.0, 0.0);
                            (ffi.fn_sampler_chain_add)(sampler, pen);
                        }
                        (ffi.fn_sampler_chain_add)(sampler, (ffi.fn_sampler_init_greedy)());

                        let decode_res = (|| -> Result<String, String> {
                            let batch = (ffi.fn_batch_get_one)(
                                prompt_tokens.as_mut_ptr(),
                                prompt_tokens.len() as i32,
                            );
                            if (ffi.fn_decode)(m.ctx, batch) != 0 {
                                return Err("翻訳プロンプトの評価に失敗しました".to_string());
                            }

                            let mut out_bytes: Vec<u8> = Vec::new();
                            for _ in 0..max_tokens {
                                let mut tok = (ffi.fn_sampler_sample)(sampler, m.ctx, -1);
                                if (ffi.fn_vocab_is_eog)(m.vocab, tok) {
                                    break;
                                }
                                out_bytes.extend(token_piece_bytes(ffi, m.vocab, tok));

                                // Check stop triggers on valid UTF-8 prefix so far
                                let lossy = String::from_utf8_lossy(&out_bytes);
                                if let Some(cut_idx) =
                                    stop_triggers.iter().filter_map(|s| lossy.find(s)).min()
                                {
                                    let trimmed = lossy[..cut_idx].trim().to_string();
                                    return Ok(trimmed);
                                }

                                let next_batch = (ffi.fn_batch_get_one)(&mut tok, 1);
                                if (ffi.fn_decode)(m.ctx, next_batch) != 0 {
                                    break;
                                }
                            }
                            Ok(String::from_utf8_lossy(&out_bytes).trim().to_string())
                        })();

                        (ffi.fn_sampler_free)(sampler);
                        decode_res
                    }
                })();

                match res {
                    Ok(t) => WorkerResp {
                        id,
                        ok: true,
                        gpu: None,
                        text: Some(t),
                        error: None,
                    },
                    Err(e) => WorkerResp {
                        id,
                        ok: false,
                        gpu: None,
                        text: None,
                        error: Some(e),
                    },
                }
            }
        };

        if let Ok(json) = serde_json::to_string(&resp) {
            let _ = writeln!(stdout, "{}", json);
            let _ = stdout.flush();
        }
    }

    if let (Some(ffi), Some(mut m)) = (ffi_opt.as_ref(), loaded.take()) {
        unsafe { m.free(ffi) };
    }
}

pub fn probe_llama_backend() -> Result<String, String> {
    let ffi = LlamaFfi::load()?;
    Ok(ffi.gpu_label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llama_abi_struct_sizes_match_c_headers() {
        if cfg!(target_pointer_width = "64") {
            assert_eq!(std::mem::size_of::<LlamaModelParams>(), 80);
            assert_eq!(std::mem::size_of::<LlamaContextParams>(), 176);
            assert_eq!(std::mem::size_of::<LlamaBatch>(), 56);
            assert_eq!(std::mem::size_of::<LlamaSamplerChainParams>(), 1);
        }
    }

    #[test]
    fn strips_control_tokens_from_input() {
        assert_eq!(
            strip_control_tags("Hello <|plamo:tag|>world<｜hy_User｜>!"),
            "Hello world!"
        );
    }
}
