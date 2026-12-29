// Recording library + settings, stored as plain files under userData (compatible with existing Enaga data).
use crate::autoselect::Choice;
use crate::format::{self, FORMAT_VERSION};
use crate::models::{
    asr_sizes_to_keep, is_asr_model_file, pick_asr_model, stale_asr_files, AsrSize,
    DEFAULT_ASR_MODEL_URL, DEFAULT_MT_MODEL_URL, NANO_ASR_MODEL_URL, OCR_FIND_MODEL_SIZE,
    OCR_FIND_MODEL_URL, OCR_MODEL_SIZE, OCR_MODEL_URL, SPEAKER_MODEL_URL,
};
use crate::ocr_layout::Block;
use crate::wav::{wav_header, Wav};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const SAMPLE_RATE: u32 = 16000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecStatus {
    Recording,
    Pending,
    Transcribing,
    Done,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tr_lang: Option<String>,
}

/// What the user can say about a recording. What is left out stays as it is.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Details {
    pub held_at: Option<String>,
    /// "" = none
    pub meeting: Option<String>,
}

/// Text read from the screen during a recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slide {
    /// Seconds from the start of the recording.
    pub at: f64,
    pub blocks: Vec<Block>,
}

impl Slide {
    fn text(&self, between: &str) -> String {
        let rows = self.blocks.iter().flat_map(|b| &b.cells);
        rows.map(|r| r.join(" | "))
            .collect::<Vec<_>>()
            .join(between)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Redo {
    pub language: String,
    /// How often it was begun.
    pub tries: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingMeta {
    /// See `format.rs`.
    #[serde(default)]
    pub format_version: u32,
    pub id: String,
    pub title: String,
    /// When it was added here.
    pub created_at: String,
    /// When the meeting took place: what recordings are sorted by and shown with.
    pub held_at: String,
    /// The name that recordings of the same meeting share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meeting: Option<String>,
    pub duration_sec: f64,
    pub source: String, // "mic" | "system" | "mix" | "import"
    pub audio_file: String,
    pub language: String,
    pub status: RecStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub segments: Vec<Segment>,
    /// Someone has corrected the segments by hand since they were recognized.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    /// The audio is to be transcribed again: cleared when that is over, so that it can go on after the app was closed
    /// in between.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redo: Option<Redo>,
    /// Apart from the segments, which are replaced when the audio is transcribed again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slides: Vec<Slide>,
    /// Leave the slides out of everything that is copied or exported.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub omit_slides: bool,
    /// Stands in for a file that this version cannot read; `error` says why. Never in a file.
    #[serde(
        default,
        skip_deserializing,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub unreadable: bool,
    /// Fields that another version has added: kept when the file is saved again.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub model_path: String,
    pub asr_model: AsrSize,
    /// The app chooses `asr_model` by testing this PC.
    pub asr_auto: bool,
    pub language: String,
    pub backend: String, // "auto" | "cpu" | "vulkan" | "cuda" | "metal"
    pub threads: usize,
    pub live_transcribe: bool,
    pub mic_device_id: String,
    pub mic_noise_suppression: bool,
    pub mic_auto_gain: bool,
    pub source: String, // "mic" | "system" | "mix"
    pub translate_to: String,
    pub mt_model_path: String,
    pub translate_accepted: bool,
    /// Start a new caption when another person speaks.
    pub split_speakers: bool,
    /// Proxy for model downloads, e.g. "http://proxy.example.com:8080"; empty = as set in the OS.
    pub proxy: String,
    /// AI apps on this PC may read the recordings (see `outside.rs`).
    pub outside_access: bool,
}

impl RecordingMeta {
    /// Keeps what was read from the screen; the same text again only adds a missing translation.
    pub fn put_slide(&mut self, slide: Slide) {
        let same = |a: &Slide| {
            a.blocks
                .iter()
                .map(|b| &b.cells)
                .eq(slide.blocks.iter().map(|b| &b.cells))
        };
        match self.slides.iter_mut().find(|s| same(s)) {
            Some(old) => {
                for (o, n) in old.blocks.iter_mut().zip(slide.blocks) {
                    o.tr = n.tr.or(o.tr.take());
                }
            }
            None => {
                self.slides.push(slide);
                self.slides.sort_by(|a, b| a.at.total_cmp(&b.at));
            }
        }
    }

    pub fn held(&self) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(&self.held_at)
            .or_else(|_| DateTime::parse_from_rfc3339(&self.created_at))
            .map_or(DateTime::UNIX_EPOCH, |t| t.to_utc())
    }

    /// The transcript with the slides in between, in order of time.
    fn lines(
        &self,
        segment: impl Fn(&Segment) -> String,
        slide: impl Fn(&Slide) -> String,
    ) -> Vec<String> {
        let mut slides = self.slides.iter().filter(|_| !self.omit_slides).peekable();
        let mut out = Vec::new();
        for s in &self.segments {
            while let Some(x) = slides.next_if(|x| x.at <= s.start) {
                out.push(slide(x));
            }
            out.push(segment(s));
        }
        out.extend(slides.map(slide));
        out
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            model_path: String::new(),
            asr_model: AsrSize::Nano,
            asr_auto: true,
            language: "ja".to_string(),
            backend: "auto".to_string(),
            threads: 0,
            live_transcribe: true,
            mic_device_id: String::new(),
            mic_noise_suppression: true,
            mic_auto_gain: true,
            source: "system".to_string(),
            translate_to: "off".to_string(),
            mt_model_path: String::new(),
            translate_accepted: false,
            split_speakers: true,
            proxy: String::new(),
            outside_access: false,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    pub model_path: Option<String>,
    pub asr_model: Option<AsrSize>,
    pub asr_auto: Option<bool>,
    pub language: Option<String>,
    pub backend: Option<String>,
    pub threads: Option<usize>,
    pub live_transcribe: Option<bool>,
    pub mic_device_id: Option<String>,
    pub mic_noise_suppression: Option<bool>,
    pub mic_auto_gain: Option<bool>,
    pub source: Option<String>,
    pub translate_to: Option<String>,
    pub mt_model_path: Option<String>,
    pub translate_accepted: Option<bool>,
    pub split_speakers: Option<bool>,
    pub proxy: Option<String>,
    pub outside_access: Option<bool>,
}

impl Settings {
    pub fn apply_patch(&mut self, p: SettingsPatch) {
        if let Some(v) = p.model_path {
            self.model_path = v;
        }
        if let Some(v) = p.asr_model {
            self.asr_model = v;
            // A model named without the flag is somebody's own choice: the user, the organisation's
            // config, or settings saved by a version that had no automatic selection.
            self.asr_auto = false;
        }
        if let Some(v) = p.asr_auto {
            self.asr_auto = v;
        }
        if let Some(v) = p.language {
            self.language = v;
        }
        if let Some(v) = p.backend {
            self.backend = v;
        }
        if let Some(v) = p.threads {
            self.threads = v;
        }
        if let Some(v) = p.live_transcribe {
            self.live_transcribe = v;
        }
        if let Some(v) = p.mic_device_id {
            self.mic_device_id = v;
        }
        if let Some(v) = p.mic_noise_suppression {
            self.mic_noise_suppression = v;
        }
        if let Some(v) = p.mic_auto_gain {
            self.mic_auto_gain = v;
        }
        if let Some(v) = p.source {
            self.source = v;
        }
        if let Some(v) = p.translate_to {
            self.translate_to = v;
        }
        if let Some(v) = p.mt_model_path {
            self.mt_model_path = v;
        }
        if let Some(v) = p.outside_access {
            self.outside_access = v;
        }
        if let Some(v) = p.translate_accepted {
            self.translate_accepted = v;
        }
        if let Some(v) = p.split_speakers {
            self.split_speakers = v;
        }
        if let Some(v) = p.proxy {
            self.proxy = v;
        }
        self.sanitize();
    }

    pub fn sanitize(&mut self) {
        if !matches!(self.source.as_str(), "mic" | "system" | "mix") {
            self.source = "system".to_string();
        }
        if !matches!(
            self.backend.as_str(),
            "auto" | "cpu" | "vulkan" | "cuda" | "metal"
        ) {
            self.backend = "auto".to_string();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelKind {
    Asr,
    Mt,
    Spk,
    /// Reads the lines of text in a picture that `OcrFind` has found.
    Ocr,
    OcrFind,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrgConfig {
    #[serde(flatten)]
    settings: SettingsPatch,
    model_download_url: Option<String>,
    nano_model_download_url: Option<String>,
    translate_model_download_url: Option<String>,
    speaker_model_download_url: Option<String>,
}

/// Default userData folder matching Electron's `app.getPath('userData')` for seamless migration.
pub fn default_user_data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("ENAGA_USER_DATA") {
        if !custom.is_empty() {
            return PathBuf::from(custom);
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = dirs::home_dir() {
            return home
                .join("Library")
                .join("Application Support")
                .join("Enaga");
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata).join("Enaga");
        }
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Enaga")
}

pub fn exe_dir() -> PathBuf {
    if let Ok(portable) = std::env::var("PORTABLE_EXECUTABLE_DIR") {
        if !portable.is_empty() {
            return PathBuf::from(portable);
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The recordings being written (one at most), and a clock that counts all captured samples.
#[derive(Default)]
struct Recorder {
    clock: u64,
    wavs: HashMap<String, Wav<File>>,
}

/// A recording cannot be written any more, or can again.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trouble {
    pub id: String,
    /// Why; nothing when it works again.
    pub error: Option<String>,
}

fn explain_write(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::StorageFull => "ディスクの空きがありません".to_string(),
        std::io::ErrorKind::PermissionDenied => "書き込みが許可されていません".to_string(),
        _ => e.to_string(),
    }
}

/// Ids become folder names: "..", "" or a path would reach other folders.
fn check_id(id: &str) -> Result<&str, String> {
    let ok = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    ok.then_some(id)
        .ok_or_else(|| "録音の ID が正しくありません".to_string())
}

/// Never deletes for good: when the trash is not available, the file stays and the user is told.
fn move_to_trash(path: &Path) -> Result<(), String> {
    #[allow(unused_mut)]
    let mut ctx = trash::TrashContext::new();
    #[cfg(target_os = "macos")]
    {
        // The default asks Finder to do it, which needs a permission of its own.
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        ctx.set_delete_method(DeleteMethod::NsFileManager);
    }
    ctx.delete(path)
        .map_err(|e| format!("ごみ箱に移動できません: {e}"))
}

/// Whoever reads `path`, even after a crash, finds the old content or the new one.
/// `sync` also waits for the disk, which is too slow for every caption.
fn replace_file(path: &Path, tmp: &Path, content: &str, sync: bool) -> std::io::Result<()> {
    let mut f = File::create(tmp)?;
    f.write_all(content.as_bytes())?;
    if sync {
        f.sync_all()?;
    }
    drop(f);
    fs::rename(tmp, path)
}

/// Characters. Far more than minutes need, and an AI app can read it in one go.
pub const MAX_MINUTES: usize = 30_000;

/// Minutes as they are kept and compared: the file may also have been edited by hand, on Windows too.
fn clean_minutes(text: &str) -> String {
    let text = text.trim_start_matches('\u{FEFF}').replace("\r\n", "\n");
    let shown = |c: &char| !c.is_control() || matches!(c, '\n' | '\t');
    text.chars()
        .filter(shown)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Characters in a title or a name.
pub const MAX_NAME: usize = 100;

/// A title or a name: one line, not too long.
pub fn one_line(what: &str, text: &str) -> Result<String, String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > MAX_NAME || text.chars().any(char::is_control) {
        return Err(format!("{what}は{MAX_NAME}字までにしてください"));
    }
    Ok(text)
}

/// Title of a new recording: when it was made.
const DEFAULT_TITLE: &str = "%Y/%m/%d %H:%M";

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    exe_root: PathBuf,
    meta_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    recorder: Arc<Mutex<Recorder>>,
}

impl Default for Store {
    fn default() -> Self {
        Self::new(default_user_data_dir(), exe_dir())
    }
}

impl Store {
    pub fn new(root: PathBuf, exe_root: PathBuf) -> Self {
        Self {
            root,
            exe_root,
            meta_locks: Arc::new(Mutex::new(HashMap::new())),
            recorder: Arc::default(),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root
    }

    pub fn rec_dir(&self) -> PathBuf {
        self.root.join("recordings")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    pub fn log_line(&self, line: &str) {
        let _ = fs::create_dir_all(&self.root);
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("enaga.log"))
        {
            let truncated: String = line.chars().take(500).collect();
            let _ = writeln!(f, "{} {}", Utc::now().to_rfc3339(), truncated);
        }
    }

    fn org_config_files(&self) -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        if let Ok(env_cfg) = std::env::var("ENAGA_CONFIG") {
            if !env_cfg.is_empty() {
                candidates.push(PathBuf::from(env_cfg));
            }
        }
        candidates.push(self.exe_root.join("enaga.config.json"));
        candidates.push(self.exe_root.join("resources").join("enaga.config.json"));
        // macOS .app bundle Contents/Resources support
        if let Some(parent) = self.exe_root.parent() {
            candidates.push(parent.join("Resources").join("enaga.config.json"));
        }
        candidates
    }

    fn org_config(&self) -> OrgConfig {
        for c in self.org_config_files() {
            if let Ok(raw) = fs::read_to_string(&c) {
                if let Ok(parsed) = serde_json::from_str::<OrgConfig>(&raw) {
                    return parsed;
                }
            }
        }
        OrgConfig::default()
    }

    /// The organisation forbids `outside_access`. A config that cannot be read counts as a no.
    pub fn outside_forbidden(&self) -> bool {
        self.org_config_files().iter().any(|c| match fs::read(c) {
            Ok(raw) => serde_json::from_slice::<serde_json::Value>(&raw)
                .map_or(true, |v| v["allowOutsideAccess"] == false),
            Err(e) => {
                e.kind() != std::io::ErrorKind::NotFound
                    && e.kind() != std::io::ErrorKind::NotADirectory
            }
        })
    }

    pub fn load_settings(&self) -> Settings {
        let mut s = Settings::default();
        let org = self.org_config();
        let set = |u: &Option<String>| u.as_deref().is_some_and(|u| !u.is_empty());
        if set(&org.model_download_url) && !set(&org.nano_model_download_url) {
            // Only the standard model is offered inside this organisation.
            s.asr_model = AsrSize::Standard;
            s.asr_auto = false;
        }
        s.apply_patch(org.settings);
        if let Ok(raw) = fs::read_to_string(self.settings_file()) {
            if let Ok(user_patch) = serde_json::from_str::<SettingsPatch>(&raw) {
                s.apply_patch(user_patch);
            }
        }
        s.sanitize();
        s
    }

    pub fn save_settings(&self, patch: SettingsPatch) -> Result<Settings, String> {
        let mut s = self.load_settings();
        s.apply_patch(patch);
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let json = serde_json::to_string_pretty(&s).map_err(|e| e.to_string())?;
        fs::write(self.settings_file(), json).map_err(|e| e.to_string())?;
        Ok(s)
    }

    pub fn model_download_url(&self, kind: ModelKind) -> String {
        let o = self.org_config();
        match kind {
            ModelKind::Asr => match self.load_settings().asr_model {
                AsrSize::Nano => o
                    .nano_model_download_url
                    .filter(|u| !u.is_empty())
                    .unwrap_or_else(|| NANO_ASR_MODEL_URL.to_string()),
                AsrSize::Standard => o
                    .model_download_url
                    .filter(|u| !u.is_empty())
                    .unwrap_or_else(|| DEFAULT_ASR_MODEL_URL.to_string()),
            },
            ModelKind::Mt => o
                .translate_model_download_url
                .filter(|u| !u.is_empty())
                .unwrap_or_else(|| DEFAULT_MT_MODEL_URL.to_string()),
            ModelKind::Spk => o
                .speaker_model_download_url
                .filter(|u| !u.is_empty())
                .unwrap_or_else(|| SPEAKER_MODEL_URL.to_string()),
            ModelKind::Ocr => OCR_MODEL_URL.to_string(),
            ModelKind::OcrFind => OCR_FIND_MODEL_URL.to_string(),
        }
    }

    /// Candidate model files: explicit setting, then `<exe>/models`, then `userData/models`.
    pub fn find_model(&self, s: &Settings, kind: ModelKind) -> Option<String> {
        let explicit = match kind {
            ModelKind::Asr => s.model_path.as_str(),
            ModelKind::Mt => &s.mt_model_path,
            ModelKind::Spk | ModelKind::Ocr | ModelKind::OcrFind => "",
        };
        if !explicit.is_empty() && Path::new(explicit).exists() {
            return Some(explicit.to_string());
        }
        let mut dirs = vec![self.exe_root.join("models")];
        if let Some(parent) = self.exe_root.parent() {
            dirs.push(parent.join("Resources").join("models"));
        }
        dirs.push(self.models_dir());

        let list_matching = |dir: &Path, pred: &dyn Fn(&str) -> bool| -> Vec<String> {
            let Ok(entries) = fs::read_dir(dir) else {
                return Vec::new();
            };
            let mut names: Vec<String> = entries
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| pred(n))
                .collect();
            names.sort();
            names
                .into_iter()
                .map(|n| dir.join(n).to_string_lossy().into_owned())
                .collect()
        };

        match kind {
            ModelKind::Asr => {
                let all: Vec<String> = dirs
                    .iter()
                    .flat_map(|d| list_matching(d, &is_asr_model_file))
                    .collect();
                pick_asr_model(&all, s.asr_model)
            }
            ModelKind::Spk => {
                let is_spk = |n: &str| {
                    let lower = n.to_ascii_lowercase();
                    lower.ends_with(".gguf") && lower.contains("nemotron-3-diarization")
                };
                dirs.iter()
                    .find_map(|d| list_matching(d, &is_spk).into_iter().next())
            }
            ModelKind::Ocr | ModelKind::OcrFind => {
                let size = if kind == ModelKind::Ocr {
                    OCR_MODEL_SIZE
                } else {
                    OCR_FIND_MODEL_SIZE
                };
                let onnx = |n: &str| n.to_ascii_lowercase().ends_with(".onnx");
                dirs.iter()
                    .flat_map(|d| list_matching(d, &onnx))
                    .find(|p| fs::metadata(p).is_ok_and(|m| m.len() == size))
            }
            ModelKind::Mt => {
                let is_mt = |n: &str| {
                    let lower = n.to_ascii_lowercase();
                    lower.ends_with(".gguf") && (lower.contains("hy-mt") || lower.contains("plamo"))
                };
                for dir in &dirs {
                    let found = list_matching(dir, &is_mt);
                    if let Some(first) = found.into_iter().next() {
                        return Some(first);
                    }
                }
                None
            }
        }
    }

    fn asr_choice_file(&self) -> PathBuf {
        self.root.join("model-test.json")
    }

    pub fn save_asr_choice(&self, c: &Choice) -> Result<(), String> {
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let json = serde_json::to_string_pretty(c).map_err(|e| e.to_string())?;
        fs::write(self.asr_choice_file(), json).map_err(|e| e.to_string())
    }

    pub fn clear_asr_choice(&self) {
        let _ = fs::remove_file(self.asr_choice_file());
    }

    /// Automatic model selection is on, but this configuration has not been tested yet.
    pub fn asr_choice_pending(&self, s: &Settings) -> bool {
        if !s.asr_auto || !s.model_path.is_empty() {
            return false;
        }
        let saved = fs::read_to_string(self.asr_choice_file())
            .ok()
            .and_then(|raw| serde_json::from_str::<Choice>(&raw).ok());
        !saved.is_some_and(|c| c.is_valid_for(s))
    }

    pub fn prune_stale_asr_models(&self, s: Option<Settings>) -> Vec<String> {
        let s = s.unwrap_or_else(|| self.load_settings());
        if self.asr_choice_pending(&s) {
            return Vec::new(); // both sizes may still be needed
        }
        let in_use = self.find_model(&s, ModelKind::Asr);
        let Some(keep_sizes) = asr_sizes_to_keep(in_use.as_deref(), s.asr_model) else {
            return Vec::new();
        };
        let mdir = self.models_dir();
        let Ok(entries) = fs::read_dir(&mdir) else {
            return Vec::new();
        };
        let names: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        let protect = vec![s.model_path.clone()];
        let mut removed = Vec::new();
        for name in stale_asr_files(&names, &keep_sizes, &protect) {
            if fs::remove_file(mdir.join(&name)).is_ok() {
                removed.push(name);
            }
        }
        removed
    }

    // ---------- recordings ----------

    fn rec_path(&self, id: &str) -> Result<PathBuf, String> {
        Ok(self.rec_dir().join(check_id(id)?))
    }

    pub fn meta_path(&self, id: &str) -> Result<PathBuf, String> {
        Ok(self.rec_path(id)?.join("meta.json"))
    }

    pub fn audio_path(&self, m: &RecordingMeta) -> Result<PathBuf, String> {
        match Path::new(&m.audio_file).file_name() {
            Some(name) if name == m.audio_file.as_str() => Ok(self.rec_path(&m.id)?.join(name)),
            _ => Err("音声ファイルの名前が正しくありません".to_string()),
        }
    }

    fn lock_for(&self, id: &str) -> Arc<Mutex<()>> {
        let mut map = self.meta_locks.lock().unwrap();
        map.entry(id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn read_meta(&self, id: &str) -> Result<RecordingMeta, String> {
        let raw = fs::read_to_string(self.meta_path(id)?).map_err(|e| e.to_string())?;
        format::parse(&raw).map(|(m, _)| m)
    }

    /// Like `read_meta`, but a file that is there and cannot be read gets a stand-in, so that the
    /// recording does not disappear without a word.
    pub fn view_meta(&self, id: &str) -> Result<RecordingMeta, String> {
        let why = match self.read_meta(id) {
            Ok(m) => return Ok(m),
            Err(e) => e,
        };
        let path = self.meta_path(id)?;
        let made = fs::metadata(&path)
            .and_then(|m| m.modified())
            .map_err(|_| why.clone())?;
        let v: serde_json::Value = fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        let text = |k: &str| v[k].as_str().map(str::to_string);
        let time = |k: &str| text(k).filter(|t| DateTime::parse_from_rfc3339(t).is_ok());
        let created_at =
            time("createdAt").unwrap_or_else(|| DateTime::<Utc>::from(made).to_rfc3339());
        Ok(RecordingMeta {
            format_version: FORMAT_VERSION,
            id: id.to_string(),
            title: text("title").unwrap_or_else(|| id.to_string()),
            held_at: time("heldAt").unwrap_or_else(|| created_at.clone()),
            created_at,
            meeting: None,
            duration_sec: v["durationSec"].as_f64().unwrap_or(0.0),
            source: "import".to_string(),
            audio_file: String::new(),
            language: String::new(),
            status: RecStatus::Error,
            error: Some(why),
            segments: Vec::new(),
            slides: Vec::new(),
            omit_slides: false,
            edited: false,
            redo: None,
            unreadable: true,
            extra: Default::default(),
        })
    }

    /// Runs `f` while nothing else changes the files of this recording.
    fn locked<T>(&self, id: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let dir = self.rec_path(id)?;
        let lock = self.lock_for(id);
        let _guard = lock.lock().unwrap();
        // `enaga mcp` is another process, which the lock in memory does not reach.
        let _file = File::create(dir.join("meta.lock")).and_then(|f| f.lock().map(|_| f));
        f()
    }

    pub fn update_meta<F>(&self, id: &str, f: F) -> Result<RecordingMeta, String>
    where
        F: FnOnce(&mut RecordingMeta),
    {
        self.locked(id, || {
            let mp = self.meta_path(id)?;
            let raw = fs::read_to_string(&mp).map_err(|e| e.to_string())?;
            let (mut m, from) = format::parse(&raw)?;
            f(&mut m);
            let tmp = mp.with_extension("json.tmp");
            let json = serde_json::to_string_pretty(&m).map_err(|e| e.to_string())?;
            let migrates = from != FORMAT_VERSION;
            if migrates {
                let old = mp.with_file_name(format!("meta.v{from}.json"));
                replace_file(&old, &tmp, &raw, true).map_err(|e| {
                    format!("元の録音の情報を控えられません: {}", explain_write(&e))
                })?;
            }
            replace_file(&mp, &tmp, &json, migrates).map_err(|e| e.to_string())?;
            Ok(m)
        })
    }

    pub fn set_details(&self, id: &str, d: Details) -> Result<RecordingMeta, String> {
        let held_at = match &d.held_at {
            Some(t) => Some(
                DateTime::parse_from_rfc3339(t)
                    .map_err(|_| "会議の日時が正しくありません")?
                    .to_utc()
                    .to_rfc3339(),
            ),
            None => None,
        };
        let meeting = d.meeting.map(|n| one_line("会議名", &n)).transpose()?;
        self.update_meta(id, |m| {
            if let Some(t) = held_at {
                m.held_at = t;
            }
            if let Some(n) = meeting {
                m.meeting = Some(n).filter(|n| !n.is_empty());
            }
        })
    }

    // Minutes are a file of their own: an older version of the app would drop them from `meta.json`,
    // and transcribing again does not touch them.

    fn minutes_path(&self, id: &str) -> Result<PathBuf, String> {
        Ok(self.rec_path(id)?.join("minutes.md"))
    }

    pub fn read_minutes(&self, id: &str) -> Result<Option<String>, String> {
        match fs::read(self.minutes_path(id)?) {
            Ok(raw) => {
                Ok(Some(clean_minutes(&String::from_utf8_lossy(&raw))).filter(|t| !t.is_empty()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("議事録を読めません: {e}")),
        }
    }

    fn old_minutes_dir(&self, id: &str) -> Result<PathBuf, String> {
        Ok(self.rec_path(id)?.join("minutes-old"))
    }

    /// Copies the minutes that are about to be replaced to `minutes-old/<time>.md`.
    fn keep_minutes(&self, id: &str) -> std::io::Result<()> {
        let other = std::io::Error::other::<String>;
        let raw = fs::read(self.minutes_path(id).map_err(other)?)?;
        let dir = self.old_minutes_dir(id).map_err(other)?;
        fs::create_dir_all(&dir)?;
        let now = Local::now().format("%Y%m%d-%H%M%S").to_string();
        for n in 1.. {
            let name = if n == 1 {
                format!("{now}.md")
            } else {
                format!("{now}-{n}.md")
            };
            match File::create_new(dir.join(name)) {
                Ok(mut f) => {
                    f.write_all(&raw)?;
                    return f.sync_all();
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Saves the minutes if `allow`, which is shown the present ones, says so. Those are kept beside the new ones.
    /// Answers what was saved, or `None` when it was not allowed.
    pub fn write_minutes(
        &self,
        id: &str,
        text: &str,
        allow: impl FnOnce(Option<&str>) -> bool,
    ) -> Result<Option<String>, String> {
        let text = clean_minutes(text);
        if text.is_empty() {
            return Err("議事録が空です".to_string());
        }
        let count = text.chars().count();
        if count > MAX_MINUTES {
            return Err(format!("議事録は{MAX_MINUTES}字までです（今は{count}字）"));
        }
        self.locked(id, || {
            self.read_meta(id)?; // only for a recording that exists
            let old = self.read_minutes(id)?;
            if !allow(old.as_deref()) {
                return Ok(None);
            }
            if old.as_ref() == Some(&text) {
                return Ok(old);
            }
            if old.is_some() {
                self.keep_minutes(id)
                    .map_err(|e| format!("前の議事録を控えられません: {}", explain_write(&e)))?;
            }
            let path = self.minutes_path(id)?;
            let tmp = path.with_extension("md.tmp");
            replace_file(&path, &tmp, &format!("{text}\n"), true).map_err(|e| explain_write(&e))?;
            Ok(Some(text))
        })
    }

    /// With the versions before.
    pub fn trash_minutes(&self, id: &str) -> Result<(), String> {
        let all = [self.minutes_path(id)?, self.old_minutes_dir(id)?];
        self.locked(id, || {
            if !all.iter().any(|p| p.exists()) {
                return Ok(());
            }
            self.read_meta(id)?; // not from a recording that a newer version looks after
            all.iter()
                .filter(|p| p.exists())
                .try_for_each(|p| move_to_trash(p))
        })
    }

    /// All minutes by the id of their recording, for the search in the window.
    pub fn all_minutes(&self) -> HashMap<String, String> {
        let Ok(dir) = fs::read_dir(self.rec_dir()) else {
            return HashMap::new();
        };
        dir.filter_map(|e| {
            let id = e.ok()?.file_name().into_string().ok()?;
            let text = self.read_minutes(&id).ok()??;
            Some((id, text))
        })
        .collect()
    }

    pub fn list_recordings(&self) -> Result<Vec<RecordingMeta>, String> {
        let rdir = self.rec_dir();
        fs::create_dir_all(&rdir).map_err(|e| e.to_string())?;
        let mut metas = Vec::new();
        for entry in fs::read_dir(&rdir).map_err(|e| e.to_string())? {
            let Ok(entry) = entry else { continue };
            let Ok(id) = entry.file_name().into_string() else {
                continue;
            };
            if let Ok(m) = self.view_meta(&id) {
                metas.push(m);
            }
        }
        metas.sort_by_key(|m| std::cmp::Reverse(m.held()));
        Ok(metas)
    }

    pub fn create_recording(
        &self,
        source: &str,
        language: &str,
        audio_file: &str,
        status: RecStatus,
        title: Option<&str>,
    ) -> Result<RecordingMeta, String> {
        let now = Local::now();
        let rand_suffix: u16 = rand::random();
        let id = format!("{}-{:04x}", now.format("%Y%m%d-%H%M%S"), rand_suffix);
        let default_title = now.format(DEFAULT_TITLE).to_string();
        let dir = self.rec_dir().join(&id);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let m = RecordingMeta {
            format_version: FORMAT_VERSION,
            id: id.clone(),
            title: title
                .filter(|t| !t.trim().is_empty())
                .map(str::to_string)
                .unwrap_or(default_title),
            created_at: now.to_utc().to_rfc3339(),
            held_at: now.to_utc().to_rfc3339(),
            meeting: None,
            duration_sec: 0.0,
            source: source.to_string(),
            audio_file: audio_file.to_string(),
            language: language.to_string(),
            status,
            error: None,
            segments: Vec::new(),
            slides: Vec::new(),
            omit_slides: false,
            edited: false,
            redo: None,
            unreadable: false,
            extra: Default::default(),
        };
        let json = serde_json::to_string_pretty(&m).map_err(|e| e.to_string())?;
        fs::write(self.meta_path(&id)?, json).map_err(|e| e.to_string())?;
        Ok(m)
    }

    pub fn trash_recording(&self, id: &str) -> Result<(), String> {
        let target = self.rec_path(id)?;
        if !target.exists() {
            return Ok(());
        }
        move_to_trash(&target)
    }

    // ---------- streaming WAV writer (16 kHz mono PCM16) ----------

    /// Starts to write; answers the clock at that moment.
    pub fn wav_open(&self, m: &RecordingMeta) -> Result<u64, String> {
        let file = File::create(self.audio_path(m)?).map_err(|e| explain_write(&e))?;
        let wav = Wav::create(file).map_err(|e| explain_write(&e))?;
        let mut r = self.recorder.lock().unwrap();
        r.wavs.insert(m.id.clone(), wav);
        Ok(r.clock)
    }

    /// Every captured sample passes here, straight from the sound thread: a recording does not depend on the window.
    /// Answers the clock at the end of `pcm`.
    pub fn record(&self, pcm: &[f32]) -> (u64, Vec<Trouble>) {
        let mut r = self.recorder.lock().unwrap();
        r.clock += pcm.len() as u64;
        let news = r.wavs.iter_mut().filter_map(|(id, w)| {
            let error = w.put(pcm)?.err().map(|e| explain_write(&e));
            Some(Trouble {
                id: id.clone(),
                error,
            })
        });
        let news = news.collect();
        (r.clock, news)
    }

    /// The recording in progress and how many seconds it has.
    pub fn recording_now(&self) -> Option<(String, f64)> {
        let r = self.recorder.lock().unwrap();
        r.wavs
            .iter()
            .next()
            .map(|(id, w)| (id.clone(), w.seconds()))
    }

    /// Seconds saved, and seconds that could not be.
    pub fn wav_close(&self, id: &str) -> Result<(f64, f64), String> {
        let wav = self.recorder.lock().unwrap().wavs.remove(id);
        wav.map_or(Ok((0.0, 0.0)), |w| {
            w.finish().map_err(|e| explain_write(&e))
        })
    }

    /// On startup: recordings left in 'recording' state (crash / forced quit) get their WAV header repaired.
    pub fn repair_interrupted(&self) {
        let Ok(list) = self.list_recordings() else {
            return;
        };
        for m in list {
            if m.status != RecStatus::Recording {
                continue;
            }
            let Ok(p) = self.audio_path(&m) else { continue };
            let repaired = (|| -> Result<f64, String> {
                let size = fs::metadata(&p).map_err(|e| e.to_string())?.len();
                let data = (size.saturating_sub(44) & !1) as u32;
                let mut f = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&p)
                    .map_err(|e| e.to_string())?;
                f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
                f.write_all(&wav_header(data)).map_err(|e| e.to_string())?;
                f.flush().map_err(|e| e.to_string())?;
                Ok((data as f64) / 2.0 / (SAMPLE_RATE as f64))
            })();

            match repaired {
                Ok(dur) => {
                    let _ = self.update_meta(&m.id, |x| {
                        x.duration_sec = dur;
                        x.status = RecStatus::Pending;
                    });
                }
                Err(_) => {
                    let _ = self.update_meta(&m.id, |x| {
                        x.status = RecStatus::Error;
                        x.error = Some("録音が中断されました".to_string());
                    });
                }
            }
        }
    }
}

pub(crate) fn fmt_ts(sec: f64, srt: bool) -> String {
    let sec = sec.max(0.0);
    let total_s = sec.floor() as u64;
    let h = total_s / 3600;
    let mi = (total_s % 3600) / 60;
    let s = total_s % 60;
    let ms = ((sec.fract()) * 1000.0).floor() as u64;
    if srt {
        format!("{:02}:{:02}:{:02},{:03}", h, mi, s, ms)
    } else if h > 0 {
        format!("{}:{:02}:{:02}", h, mi, s)
    } else {
        format!("{:02}:{:02}", mi, s)
    }
}

const SLIDE: &str = "【画面の資料】";

pub fn format_transcript(m: &RecordingMeta, fmt: &str) -> String {
    match fmt {
        "srt" => m
            .segments
            .iter()
            .enumerate()
            .map(|(i, s)| {
                format!(
                    "{}\n{} --> {}\n{}\n",
                    i + 1,
                    fmt_ts(s.start, true),
                    fmt_ts(s.end, true),
                    s.text
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        "txt" => {
            let body = m
                .lines(
                    |s| s.text.clone(),
                    |x| format!("\n{}\n{}\n", SLIDE, x.text("\n")),
                )
                .join("\n");
            format!("{}\n", body)
        }
        "txt-ts" => {
            let segment = |s: &Segment| match s.tr.as_deref().filter(|t| !t.is_empty()) {
                Some(tr) => format!("[{}] {}\n        {}", fmt_ts(s.start, false), s.text, tr),
                None => format!("[{}] {}", fmt_ts(s.start, false), s.text),
            };
            let body = m
                .lines(segment, |x| {
                    format!("[{}] {}\n{}", fmt_ts(x.at, false), SLIDE, x.text("\n"))
                })
                .join("\n");
            format!("{}\n", body)
        }
        _ => {
            let held = m.held().with_timezone(&Local).format("%Y/%m/%d %H:%M:%S");
            let segment = |s: &Segment| match s.tr.as_deref().filter(|t| !t.is_empty()) {
                Some(tr) => format!("**[{}]** {}\n> {}", fmt_ts(s.start, false), s.text, tr),
                None => format!("**[{}]** {}", fmt_ts(s.start, false), s.text),
            };
            let lines = m
                .lines(segment, |x| {
                    format!(
                        "**[{}]** {}\n\n{}",
                        fmt_ts(x.at, false),
                        SLIDE,
                        x.text("  \n")
                    )
                })
                .join("\n\n");
            format!(
                "# {}\n\n- 日時: {}\n- 長さ: {}\n\n{}\n",
                m.title,
                held,
                fmt_ts(m.duration_sec, false),
                lines
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_model_choice_yields_to_explicit_ones() {
        let dir = std::env::temp_dir().join(format!("enaga-auto-test-{:x}", rand::random::<u32>()));
        let store = Store::new(dir.clone(), dir.clone());
        let s = store.load_settings();
        assert!(s.asr_auto && s.asr_model == AsrSize::Nano && store.asr_choice_pending(&s));

        // Settings saved before automatic selection existed name a model: keep it.
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            store.settings_file(),
            r#"{"asrModel":"nano","language":"en"}"#,
        )
        .unwrap();
        let s = store.load_settings();
        assert!(!s.asr_auto && !store.asr_choice_pending(&s));

        // Turning it on, the app's own switch of model, then a pick by the user.
        let patch = |raw: &str| serde_json::from_str::<SettingsPatch>(raw).unwrap();
        assert!(
            store
                .save_settings(patch(r#"{"asrAuto":true}"#))
                .unwrap()
                .asr_auto
        );
        let s = store
            .save_settings(patch(r#"{"asrModel":"standard","asrAuto":true}"#))
            .unwrap();
        assert!(s.asr_auto && store.load_settings() == s);
        assert!(
            !store
                .save_settings(patch(r#"{"asrModel":"standard"}"#))
                .unwrap()
                .asr_auto
        );

        // An organisation that hosts only the standard model.
        fs::remove_file(store.settings_file()).unwrap();
        fs::write(
            dir.join("enaga.config.json"),
            r#"{"modelDownloadUrl":"http://intranet.example/cohere-transcribe-2.0-Q5_K_M.gguf"}"#,
        )
        .unwrap();
        let s = store.load_settings();
        assert!(!s.asr_auto && s.asr_model == AsrSize::Standard);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn slides_stay_when_the_transcript_is_replaced() {
        let dir =
            std::env::temp_dir().join(format!("enaga-slide-test-{:x}", rand::random::<u32>()));
        let store = Store::new(dir.clone(), dir.clone());
        let m = store
            .create_recording(
                "system",
                "ja",
                "audio.wav",
                RecStatus::Recording,
                Some("定例"),
            )
            .unwrap();
        assert!(
            !fs::read_to_string(store.meta_path(&m.id).unwrap())
                .unwrap()
                .contains("lides"),
            "older recordings look the same"
        );
        assert_eq!(store.recording_now(), None);
        store.wav_open(&m).unwrap();
        assert_eq!(store.record(&[0.0; 160_000]), (160_000, vec![]));
        let (id, at) = store.recording_now().unwrap();
        assert_eq!((id.as_str(), at), (m.id.as_str(), 10.0));

        let cells = |rows: &[&[&str]]| {
            rows.iter()
                .map(|r| r.iter().map(|c| c.to_string()).collect())
                .collect::<Vec<Vec<String>>>()
        };
        let table = Slide {
            at,
            blocks: vec![Block {
                cells: cells(&[&["Due", "Status"], &["Nov 22", "At risk"]]),
                tr: None,
            }],
        };
        let seg = |start: f64, text: &str| Segment {
            start,
            end: start + 1.0,
            text: text.into(),
            tr: None,
            tr_lang: None,
        };
        let mut translated = table.clone();
        translated.at = 30.0;
        translated.blocks[0].tr = Some(cells(&[&["期限", "状態"], &["11月22日", "リスクあり"]]));
        store
            .update_meta(&id, |m| {
                m.put_slide(table);
                m.put_slide(translated.clone());
            })
            .unwrap();
        let m = store
            .update_meta(&id, |m| {
                m.segments = vec![seg(9.0, "表です。"), seg(12.0, "遅れています。")]
            })
            .unwrap();
        assert_eq!(
            (m.slides.len(), m.slides[0].at),
            (1, 10.0),
            "the same slide is kept once"
        );
        assert_eq!(m.slides[0].blocks, translated.blocks);
        assert_eq!(store.read_meta(&id).unwrap(), m);

        assert_eq!(format_transcript(&m, "txt-ts"), "[00:09] 表です。\n[00:10] 【画面の資料】\nDue | Status\nNov 22 | At risk\n[00:12] 遅れています。\n");
        assert!(
            format_transcript(&m, "txt").contains("At risk")
                && format_transcript(&m, "md").contains("At risk")
        );
        assert!(!format_transcript(&m, "srt").contains("At risk"));
        let m = store.update_meta(&id, |m| m.omit_slides = true).unwrap();
        for f in ["txt", "txt-ts", "md", "srt"] {
            assert!(!format_transcript(&m, f).contains("At risk"), "{f}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    const SAMPLE_ID: &str = "20261228-100000-abcd";

    fn sample(name: &str) -> String {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/formats");
        fs::read_to_string(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    /// A store in a folder of its own with one recording, and the path of its `meta.json`.
    fn store_with(meta: &str) -> (PathBuf, Store, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("enaga-format-test-{:x}", rand::random::<u64>()));
        let store = Store::new(dir.clone(), dir.clone());
        let path = store.meta_path(SAMPLE_ID).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, meta).unwrap();
        (dir, store, path)
    }

    #[test]
    fn every_format_becomes_the_present_one() {
        for v in 0..=FORMAT_VERSION {
            let raw = sample(&format!("v{v}.json"));
            let (dir, store, path) = store_with(&raw);
            let m = store.read_meta(SAMPLE_ID).unwrap();
            assert_eq!(
                (m.format_version, m.title.as_str(), m.segments.len()),
                (FORMAT_VERSION, "見本", 2),
                "v{v}"
            );
            assert_eq!(m.segments[1].tr.as_deref(), Some("遅れています。"));
            assert!(m.omit_slides && m.slides[0].blocks[0].cells[1][0] == "11/22");
            assert_eq!(m.duration_sec, 12.5);
            // Before version 1 a recording only knew when it was added.
            assert_eq!(m.created_at, "2026-12-28T01:00:00+00:00");
            if v == 0 {
                assert_eq!((&m.held_at, &m.meeting), (&m.created_at, &None));
            } else {
                assert_eq!(m.held_at, "2026-12-25T01:00:00+00:00");
                assert_eq!(m.meeting.as_deref(), Some("週次定例"));
            }
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                raw,
                "reading changes nothing"
            );

            store.update_meta(SAMPLE_ID, |m| m.title.push('2')).unwrap();
            let (now, version) = format::parse(&fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!((version, now.title.as_str()), (FORMAT_VERSION, "見本2"));
            let kept = fs::read_to_string(path.with_file_name(format!("meta.v{v}.json"))).ok();
            assert_eq!(kept, (v < FORMAT_VERSION).then_some(raw), "v{v}");
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_failed_migration_leaves_the_old_file() {
        let raw = sample("v0.json");
        for blocked in ["meta.json.tmp", "meta.v0.json"] {
            let (dir, store, path) = store_with(&raw);
            let wall = path.with_file_name(blocked);
            fs::create_dir(&wall).unwrap(); // cannot be written as a file
            assert!(store.update_meta(SAMPLE_ID, |m| m.title.clear()).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), raw, "{blocked}");
            assert_eq!(store.read_meta(SAMPLE_ID).unwrap().title, "見本");

            // Stopped after the copy was made, with half a file left over: the next time it works.
            fs::remove_dir(&wall).unwrap();
            fs::write(path.with_file_name("meta.v0.json"), &raw).unwrap();
            fs::write(path.with_file_name("meta.json.tmp"), "{\"id").unwrap();
            store
                .update_meta(SAMPLE_ID, |m| m.title = "済".into())
                .unwrap();
            assert_eq!(store.read_meta(SAMPLE_ID).unwrap().title, "済");
            assert_eq!(
                fs::read_to_string(path.with_file_name("meta.v0.json")).unwrap(),
                raw
            );
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn what_cannot_be_read_is_shown_and_left_alone() {
        for (raw, title, why) in [
            (sample("newer.json"), "未来の録音", "新しい版"),
            ("{\"id\": ".to_string(), SAMPLE_ID, "壊れて"),
            ("[]".to_string(), SAMPLE_ID, "壊れて"),
            (
                r#"{"formatVersion":"1","title":"x"}"#.to_string(),
                "x",
                "formatVersion",
            ),
        ] {
            let (dir, store, path) = store_with(&raw);
            let list = store.list_recordings().unwrap();
            assert_eq!((list.len(), list[0].title.as_str()), (1, title));
            assert!(list[0].unreadable && list[0].error.as_deref().unwrap().contains(why));
            store.repair_interrupted();
            assert!(store.update_meta(SAMPLE_ID, |_| {}).is_err());
            assert!(store.write_minutes(SAMPLE_ID, "x", |_| true).is_err());
            fs::write(path.with_file_name("minutes.md"), "未来の議事録").unwrap();
            assert!(store.trash_minutes(SAMPLE_ID).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), raw);
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn fields_of_another_version_are_kept() {
        let raw = sample("v1.json").replacen(
            '{',
            r#"{ "project": { "name": "治具" }, "unreadable": true,"#,
            1,
        );
        let (dir, store, path) = store_with(&raw);
        let m = store
            .update_meta(SAMPLE_ID, |m| m.segments.clear())
            .unwrap();
        assert!(!m.unreadable);
        let saved: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["project"]["name"], "治具");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn minutes_live_beside_the_transcript() {
        let dir =
            std::env::temp_dir().join(format!("enaga-minutes-test-{:x}", rand::random::<u32>()));
        let store = Store::new(dir.clone(), dir.clone());
        let new = || {
            store
                .create_recording("mic", "ja", "audio.wav", RecStatus::Done, None)
                .unwrap()
        };
        let (m, other) = (new(), new());
        let id = m.id.as_str();
        let raw_meta = || fs::read_to_string(store.meta_path(id).unwrap()).unwrap();
        let before = raw_meta();

        // A recording from before there were minutes.
        assert_eq!(store.read_minutes(id).unwrap(), None);
        assert!(store.all_minutes().is_empty() && store.trash_minutes(id).is_ok());
        assert_eq!(store.list_recordings().unwrap().len(), 2);

        let text = "# 定例\n\n- 納期は\t金曜";
        let saved = store.write_minutes(
            id,
            "\u{FEFF}# 定例\r\n\r\n- 納期は\t金曜\x1b\r\n",
            |old| old.is_none(),
        );
        assert_eq!(saved.unwrap().as_deref(), Some(text));
        assert_eq!(raw_meta(), before, "meta.json stays as it was");
        assert_eq!(
            store.write_minutes(id, "別", |old| old.is_none()).unwrap(),
            None
        );
        assert_eq!(store.read_minutes(id).unwrap().as_deref(), Some(text));
        assert_eq!(
            store.all_minutes(),
            HashMap::from([(id.to_string(), text.to_string())])
        );

        // What is replaced is kept; saving the same again replaces nothing.
        let old = || {
            let dir = fs::read_dir(store.old_minutes_dir(id).unwrap());
            let all = dir.into_iter().flatten().map(|f| f.unwrap().path());
            let mut all: Vec<_> = all.map(|p| fs::read_to_string(p).unwrap()).collect();
            all.sort();
            all
        };
        let save = |text: &str| store.write_minutes(id, text, |_| true);
        assert_eq!(save(text).unwrap().as_deref(), Some(text));
        assert!(old().is_empty());
        save("二版").unwrap();
        save("三版").unwrap();
        assert_eq!(old(), [format!("{text}\n"), "二版\n".to_string()]);

        // Without a copy of the old ones they are not replaced.
        let dir_old = store.old_minutes_dir(id).unwrap();
        let away = dir_old.with_extension("away");
        fs::rename(&dir_old, &away).unwrap();
        fs::write(&dir_old, "").unwrap();
        assert!(save("四版").is_err());
        assert_eq!(store.read_minutes(id).unwrap().as_deref(), Some("三版"));
        fs::remove_file(&dir_old).unwrap();
        fs::rename(&away, &dir_old).unwrap();
        assert_eq!(raw_meta(), before);
        let text = "三版";

        // Transcribed again, by any version of the app; the folder that goes to the trash has the minutes.
        store
            .update_meta(id, |m| {
                m.segments.clear();
                m.status = RecStatus::Transcribing;
                m.redo = Some(Redo {
                    language: "ja".into(),
                    tries: 2,
                });
            })
            .unwrap();
        assert_eq!(store.read_meta(id).unwrap().redo.unwrap().tries, 2);
        assert_eq!(store.read_minutes(id).unwrap().as_deref(), Some(text));
        assert!(store.rec_path(id).unwrap().join("minutes.md").is_file());

        let long = "長".repeat(MAX_MINUTES);
        assert!(store.write_minutes(&other.id, &long, |_| true).is_ok());
        for bad in [format!("{long}い"), " \r\n".to_string()] {
            assert!(store.write_minutes(id, &bad, |_| true).is_err());
        }
        assert_eq!(store.read_minutes(id).unwrap().as_deref(), Some(text));
        for id in ["", "..", "../models", "a/b", "20260101-000000-0000"] {
            assert!(store.write_minutes(id, "x", |_| true).is_err(), "{id}");
        }
        for id in ["", "..", "../models", "a/b"] {
            assert!(
                store.read_minutes(id).is_err() && store.trash_minutes(id).is_err(),
                "{id}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn details_are_checked_and_sort_the_list() {
        let dir =
            std::env::temp_dir().join(format!("enaga-details-test-{:x}", rand::random::<u32>()));
        let store = Store::new(dir.clone(), dir.clone());
        let new = |t: &str| {
            store
                .create_recording("import", "ja", "audio.wav", RecStatus::Done, Some(t))
                .unwrap()
        };
        let (a, b) = (new("a"), new("b"));
        assert_eq!(a.held_at, a.created_at);
        let set = |raw: &str| store.set_details(&b.id, serde_json::from_str(raw).unwrap());
        let m = set(r#"{"heldAt":"2020-01-02T09:00:00+09:00","meeting":" 週次  定例 "}"#).unwrap();
        assert_eq!(m.held_at, "2020-01-02T00:00:00+00:00");
        assert_eq!(m.meeting.as_deref(), Some("週次 定例"));
        assert_eq!(m.created_at, b.created_at);
        let titles = || {
            let all = store.list_recordings().unwrap();
            all.into_iter().map(|m| m.title).collect::<String>()
        };
        assert_eq!(titles(), "ab");
        assert!(set(r#"{"heldAt":"きのう","meeting":"x"}"#).is_err());
        assert_eq!(
            store.read_meta(&b.id).unwrap(),
            m,
            "nothing changes when a part is wrong"
        );
        let m = set(r#"{"heldAt":"2099-01-01T00:00:00Z","meeting":""}"#).unwrap();
        assert_eq!(m.meeting, None);
        assert_eq!(titles(), "ba");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recording_starts_where_the_clock_says() {
        let dir =
            std::env::temp_dir().join(format!("enaga-clock-test-{:x}", rand::random::<u32>()));
        let store = Store::new(dir.clone(), dir.clone());
        store.record(&[0.1; 500]);
        let m = store
            .create_recording("mic", "ja", "audio.wav", RecStatus::Recording, None)
            .unwrap();
        assert_eq!(store.wav_open(&m).unwrap(), 500);
        assert_eq!(store.record(&[0.5; 16_000]).0, 16_500);
        assert_eq!(store.wav_close(&m.id).unwrap(), (1.0, 0.0));
        store.record(&[0.9; 16_000]);
        let bytes = fs::read(store.audio_path(&m).unwrap()).unwrap();
        assert_eq!(bytes.len(), 44 + 32_000);
        assert_eq!(&bytes[..44], &wav_header(32_000));
        assert_eq!(i16::from_le_bytes([bytes[44], bytes[45]]), 16_383);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_ids_reach_no_other_folder() {
        let dir = std::env::temp_dir().join(format!("enaga-id-test-{:x}", rand::random::<u32>()));
        let store = Store::new(dir.clone(), dir.clone());
        let m = store
            .create_recording("mic", "ja", "audio.wav", RecStatus::Done, None)
            .unwrap();
        fs::write(dir.join("meta.json"), serde_json::to_string(&m).unwrap()).unwrap();
        for id in ["", ".", "..", "../models", "a/b", "a\\b", "/", "C:", "x\0"] {
            assert!(store.trash_recording(id).is_err(), "{id}");
            assert!(
                store.read_meta(id).is_err() && store.update_meta(id, |_| {}).is_err(),
                "{id}"
            );
        }
        assert!(store.read_meta(&m.id).is_ok() && dir.join("meta.json").exists());
        for name in ["", "..", "../meta.json", "/etc/hosts"] {
            assert!(
                store
                    .audio_path(&RecordingMeta {
                        audio_file: name.into(),
                        ..m.clone()
                    })
                    .is_err(),
                "{name}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wav_streaming_and_crash_repair() {
        let dir =
            std::env::temp_dir().join(format!("enaga-store-test-{:x}", rand::random::<u32>()));
        let store = Store::new(dir.clone(), dir.clone());
        let meta = store
            .create_recording(
                "mic",
                "ja",
                "audio.wav",
                RecStatus::Recording,
                Some("テスト録音"),
            )
            .unwrap();
        store.wav_open(&meta).unwrap();
        store.record(&[0.0; 16_000]);

        // Simulate crash before wav_close by dropping the open file without patching header
        store.recorder.lock().unwrap().wavs.clear();
        store.repair_interrupted();

        let repaired = store.read_meta(&meta.id).unwrap();
        assert_eq!(repaired.status, RecStatus::Pending);
        assert!((repaired.duration_sec - 1.0).abs() < 1e-3);

        let _ = fs::remove_dir_all(&dir);
    }
}
