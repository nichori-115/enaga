// Who speaks when (Nemotron-3-Diarization through transcribe.cpp). It tells voices apart; it does not know names.
use crate::asr::run_on_4mb_thread;
use crate::store::{ModelKind, Store};
use crate::transcribe_ffi::{get_transcribe_lib, load_model, TranscribeLib, TRANSCRIBE_OK};
use serde::{Deserialize, Serialize};
use std::ffi::{c_int, c_void};
use std::sync::{Arc, Mutex};

const ABI_EXT: c_int = 12;
const ABI_SPEAKER_SEGMENT: c_int = 14;
const ABI_DIARIZE_PARAMS: c_int = 18;
const ABI_DIARIZE_RESULT: c_int = 33;
const PRESET_VERY_HIGH_LATENCY: c_int = 1; // ~30 s of lookahead: finished files
const PRESET_VERY_LOW_LATENCY: c_int = 3; // 0.64 s behind the audio: live
/// Live results only go back this far; older captions are finished.
const LIVE_WINDOW_MS: i64 = 60_000;

#[repr(C)]
struct SpeakerSegment {
    struct_size: u64,
    t0_ms: i64,
    t1_ms: i64,
    speaker_id: i32,
    p: f32,
}

#[repr(C)]
struct DiarizeParams {
    struct_size: u64,
    family: *const c_void,
}

#[repr(C)]
struct DiarizeResult {
    struct_size: u64,
    processed_ms: i64,
    n_segments: i32,
}

#[repr(C)]
struct Ext {
    size: u64,
    kind: u32,
}

#[repr(C)]
struct NemotronExt {
    ext: Ext, // nested as in C: the padding after `kind` counts
    preset: c_int,
}

/// One stretch of speech by one voice, in seconds since the stream began.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Turn {
    pub speaker: i32,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Update {
    pub turns: Vec<Turn>,
    /// The audio is judged up to here.
    pub processed: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Live,
    File,
}

struct Api {
    session_init: unsafe extern "C" fn(*mut c_void, *const c_void, *mut *mut c_void) -> c_int,
    session_free: unsafe extern "C" fn(*mut c_void),
    params_init: unsafe extern "C" fn(*mut DiarizeParams),
    ext_init: unsafe extern "C" fn(*mut NemotronExt),
    begin: unsafe extern "C" fn(*mut c_void, *const DiarizeParams) -> c_int,
    feed: unsafe extern "C" fn(*mut c_void, *const f32, c_int) -> c_int,
    flush: unsafe extern "C" fn(*mut c_void) -> c_int,
    result_init: unsafe extern "C" fn(*mut DiarizeResult),
    get_result: unsafe extern "C" fn(*const c_void, *mut DiarizeResult) -> c_int,
    segment_init: unsafe extern "C" fn(*mut SpeakerSegment),
    get_segment: unsafe extern "C" fn(*const c_void, c_int, *mut SpeakerSegment) -> c_int,
}

impl Api {
    fn load(lib: &TranscribeLib) -> Result<Self, String> {
        for (id, size) in [
            (ABI_SPEAKER_SEGMENT, std::mem::size_of::<SpeakerSegment>()),
            (ABI_EXT, std::mem::size_of::<Ext>()),
            (ABI_DIARIZE_PARAMS, std::mem::size_of::<DiarizeParams>()),
            (ABI_DIARIZE_RESULT, std::mem::size_of::<DiarizeResult>()),
        ] {
            lib.check_abi(id, size)?;
        }
        unsafe {
            Ok(Self {
                session_init: lib.symbol(b"transcribe_diarize_session_init\0")?,
                session_free: lib.symbol(b"transcribe_diarize_session_free\0")?,
                params_init: lib.symbol(b"transcribe_diarize_params_init\0")?,
                ext_init: lib.symbol(b"transcribe_nemotron3_diar_diarize_ext_init\0")?,
                begin: lib.symbol(b"transcribe_diarize_stream_begin\0")?,
                feed: lib.symbol(b"transcribe_diarize_stream_feed\0")?,
                flush: lib.symbol(b"transcribe_diarize_stream_flush\0")?,
                result_init: lib.symbol(b"transcribe_diarize_result_init\0")?,
                get_result: lib.symbol(b"transcribe_diarize_get_result\0")?,
                segment_init: lib.symbol(b"transcribe_speaker_segment_init\0")?,
                get_segment: lib.symbol(b"transcribe_diarize_get_segment\0")?,
            })
        }
    }
}

struct Diarizer {
    lib: &'static TranscribeLib,
    api: Api,
    model: *mut c_void,
    session: *mut c_void,
}

unsafe impl Send for Diarizer {}

impl Drop for Diarizer {
    fn drop(&mut self) {
        unsafe {
            (self.api.session_free)(self.session);
            self.lib.free_model(self.model);
        }
    }
}

impl Diarizer {
    fn load(path: &str, backend: &str) -> Result<Self, String> {
        let lib = get_transcribe_lib()?;
        let api = Api::load(lib)?;
        let model = load_model(lib, path, backend)?;
        let mut session = std::ptr::null_mut();
        let st = unsafe { (api.session_init)(model, std::ptr::null(), &mut session) };
        if st != TRANSCRIBE_OK || session.is_null() {
            unsafe { lib.free_model(model) };
            return Err(format!(
                "話し手の判定を開始できません: {}",
                lib.status_message(st)
            ));
        }
        Ok(Self {
            lib,
            api,
            model,
            session,
        })
    }

    fn check(&self, st: c_int) -> Result<(), String> {
        if st == TRANSCRIBE_OK {
            Ok(())
        } else {
            Err(format!(
                "話し手の判定エラー: {}",
                self.lib.status_message(st)
            ))
        }
    }

    fn begin(&mut self, preset: c_int) -> Result<(), String> {
        unsafe {
            let mut ext: NemotronExt = std::mem::zeroed();
            (self.api.ext_init)(&mut ext);
            ext.preset = preset;
            let mut params: DiarizeParams = std::mem::zeroed();
            (self.api.params_init)(&mut params);
            params.family = &ext as *const NemotronExt as *const c_void;
            self.check((self.api.begin)(self.session, &params))
        }
    }

    fn feed(&mut self, pcm: &[f32]) -> Result<(), String> {
        self.check(unsafe { (self.api.feed)(self.session, pcm.as_ptr(), pcm.len() as c_int) })
    }

    fn flush(&mut self) -> Result<(), String> {
        self.check(unsafe { (self.api.flush)(self.session) })
    }

    /// Turns that ended within the last `window_ms`, in the order they began.
    fn update(&self, window_ms: i64) -> Result<Update, String> {
        unsafe {
            let mut r: DiarizeResult = std::mem::zeroed();
            (self.api.result_init)(&mut r);
            self.check((self.api.get_result)(self.session, &mut r))?;
            let mut turns = Vec::new();
            for i in 0..r.n_segments {
                let mut s: SpeakerSegment = std::mem::zeroed();
                (self.api.segment_init)(&mut s);
                self.check((self.api.get_segment)(self.session, i, &mut s))?;
                if r.processed_ms - s.t1_ms <= window_ms {
                    turns.push(Turn {
                        speaker: s.speaker_id,
                        start: s.t0_ms as f64 / 1000.0,
                        end: s.t1_ms as f64 / 1000.0,
                    });
                }
            }
            turns.sort_by(|a, b| a.start.total_cmp(&b.start));
            Ok(Update {
                turns,
                processed: r.processed_ms as f64 / 1000.0,
            })
        }
    }
}

/// Live audio and finished files are judged by separate instances, so a file never holds up the captions.
#[derive(Clone)]
pub struct Speakers {
    store: Store,
    live: Arc<Mutex<Option<Diarizer>>>,
    file: Arc<Mutex<Option<Diarizer>>>,
}

impl Speakers {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            live: Default::default(),
            file: Default::default(),
        }
    }

    /// Hand over the next audio of a stream. `first` starts it over, `last` ends it. None: there is no model.
    pub async fn feed(
        &self,
        source: Source,
        pcm: Vec<f32>,
        first: bool,
        last: bool,
    ) -> Result<Option<Update>, String> {
        let s = self.store.load_settings();
        let Some(path) = self.store.find_model(&s, ModelKind::Spk) else {
            return Ok(None);
        };
        let (slot, preset, window) = match source {
            Source::Live => (self.live.clone(), PRESET_VERY_LOW_LATENCY, LIVE_WINDOW_MS),
            Source::File => (self.file.clone(), PRESET_VERY_HIGH_LATENCY, i64::MAX),
        };
        run_on_4mb_thread(move || {
            let mut slot = slot.lock().unwrap();
            let r = (|| {
                if slot.is_none() {
                    if !first {
                        return Err("話し手の判定が始まっていません".to_string());
                    }
                    *slot = Some(Diarizer::load(&path, &s.backend)?);
                }
                let d = slot.as_mut().unwrap();
                if first {
                    d.begin(preset)?;
                }
                if !pcm.is_empty() {
                    d.feed(&pcm)?;
                }
                if last {
                    d.flush()?;
                } else if source == Source::File {
                    return Ok(Some(Update::default()));
                }
                d.update(window).map(Some)
            })();
            if r.is_err() || (last && source == Source::File) {
                *slot = None;
            }
            r
        })
        .await?
    }

    pub fn unload(&self) {
        *self.live.lock().unwrap() = None;
        *self.file.lock().unwrap() = None;
    }
}
