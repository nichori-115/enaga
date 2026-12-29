// Local speech recognition manager: model lifecycle, padding, normalization, cleanup, and scheduler integration.
use crate::loudness::normalize_level;
use crate::scheduler::{is_cpu_backend, resolve_threads, ComputeScheduler, JobResult};
use crate::sentences::{self, Sentence};
use crate::store::{ModelKind, Store};
use crate::transcribe_ffi::{get_transcribe_lib, LoadedAsr, STUCK};
use crate::vcruntime::{check_vc_runtime, vc_message};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Silence put before and after what is recognized: 250 ms at 16 kHz.
const LEAD_IN: usize = 4000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AsrStatus {
    pub state: String, // "no-model" | "idle" | "loading" | "ready" | "error"
    pub model_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum LiveAsrResult {
    Ok {
        sentences: Vec<Sentence>,
        wait_ms: u64,
        run_ms: u64,
        audio_sec: f64,
    },
    Skipped,
}

struct LoadedSlot {
    key: String,
    engine: LoadedAsr,
}

type StatusListener = Arc<dyn Fn(AsrStatus) + Send + Sync>;

#[derive(Clone)]
pub struct AsrEngine {
    store: Store,
    scheduler: ComputeScheduler,
    loaded: Arc<Mutex<Option<LoadedSlot>>>,
    load_gate: Arc<tokio::sync::Mutex<()>>,
    status: Arc<Mutex<AsrStatus>>,
    listener: Arc<Mutex<StatusListener>>,
}

impl AsrEngine {
    pub fn new(store: Store, scheduler: ComputeScheduler) -> Self {
        Self {
            store,
            scheduler,
            loaded: Arc::new(Mutex::new(None)),
            load_gate: Arc::new(tokio::sync::Mutex::new(())),
            status: Arc::new(Mutex::new(AsrStatus {
                state: "idle".to_string(),
                model_path: None,
                backend: None,
                device: None,
                error: None,
            })),
            listener: Arc::new(Mutex::new(Arc::new(|_| {}))),
        }
    }

    pub fn set_status_listener(&self, f: Arc<dyn Fn(AsrStatus) + Send + Sync>) {
        *self.listener.lock().unwrap() = f;
    }

    fn set_status(&self, s: AsrStatus) {
        *self.status.lock().unwrap() = s.clone();
        let cb = self.listener.lock().unwrap().clone();
        cb(s);
    }

    pub fn get_status(&self) -> AsrStatus {
        let settings = self.store.load_settings();
        let Some(found) = self.store.find_model(&settings, ModelKind::Asr) else {
            return AsrStatus {
                state: "no-model".to_string(),
                model_path: None,
                backend: None,
                device: None,
                error: None,
            };
        };
        let cur = self.status.lock().unwrap().clone();
        if cur.model_path.as_deref() != Some(found.as_str()) && cur.state != "loading" {
            return AsrStatus {
                state: "idle".to_string(),
                model_path: Some(found),
                backend: None,
                device: None,
                error: None,
            };
        }
        cur
    }

    pub fn is_on_cpu(&self) -> bool {
        let guard = self.loaded.lock().unwrap();
        match guard.as_ref() {
            None => true,
            Some(slot) => is_cpu_backend(Some(&slot.engine.backend)),
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded.lock().unwrap().is_some()
    }

    pub async fn list_devices(&self) -> Vec<String> {
        run_on_4mb_thread(|| match get_transcribe_lib() {
            Ok(lib) => lib.list_devices(),
            Err(e) => vec![format!("(error) {}", e)],
        })
        .await
        .unwrap_or_else(|e| vec![format!("(error) {}", e)])
    }

    pub fn unload(&self) {
        *self.loaded.lock().unwrap() = None;
        let settings = self.store.load_settings();
        let next = match self.store.find_model(&settings, ModelKind::Asr) {
            None => AsrStatus {
                state: "no-model".to_string(),
                model_path: None,
                backend: None,
                device: None,
                error: None,
            },
            Some(p) => AsrStatus {
                state: "idle".to_string(),
                model_path: Some(p),
                backend: None,
                device: None,
                error: None,
            },
        };
        self.set_status(next);
    }

    pub async fn unload_when_idle(&self) {
        let this = self.clone();
        self.scheduler
            .enqueue_asr_control(move || async move {
                this.unload();
            })
            .await;
    }

    pub async fn ensure_loaded(&self) -> Result<(), String> {
        let _gate = self.load_gate.lock().await;
        let s = self.store.load_settings();
        let Some(path) = self.store.find_model(&s, ModelKind::Asr) else {
            self.set_status(AsrStatus {
                state: "no-model".to_string(),
                model_path: None,
                backend: None,
                device: None,
                error: None,
            });
            return Err(
                "モデルファイル (.gguf) が見つかりません。設定から指定してください。".to_string(),
            );
        };

        let avail = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let n_threads = resolve_threads(s.threads, avail, None);
        let key = format!("{}|{}|{}", path, s.backend, n_threads);

        if self
            .loaded
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|slot| slot.key == key)
        {
            return Ok(());
        }

        // Release previous model before loading a new one
        *self.loaded.lock().unwrap() = None;
        self.set_status(AsrStatus {
            state: "loading".to_string(),
            model_path: Some(path.clone()),
            backend: None,
            device: None,
            error: None,
        });

        let vc = check_vc_runtime();
        if vc.is_err() {
            let msg = vc_message(&vc);
            self.set_status(AsrStatus {
                state: "error".to_string(),
                model_path: Some(path),
                backend: None,
                device: None,
                error: Some(msg.clone()),
            });
            return Err(msg);
        }

        let path_clone = path.clone();
        let backend_clone = s.backend.clone();
        let load_res =
            run_on_4mb_thread(move || LoadedAsr::load(&path_clone, &backend_clone, n_threads))
                .await
                .and_then(|r| r);

        match load_res {
            Ok(engine) => {
                let backend = engine.backend.clone();
                let device = engine.device.clone();
                *self.loaded.lock().unwrap() = Some(LoadedSlot { key, engine });
                self.set_status(AsrStatus {
                    state: "ready".to_string(),
                    model_path: Some(path),
                    backend: Some(backend),
                    device,
                    error: None,
                });
                self.scheduler.poke();
                Ok(())
            }
            Err(e) => {
                self.set_status(AsrStatus {
                    state: "error".to_string(),
                    model_path: Some(path),
                    backend: None,
                    device: None,
                    error: Some(e.clone()),
                });
                Err(e)
            }
        }
    }

    async fn run_once(
        &self,
        pcm: Vec<f32>,
        language: String,
        abort_flag: Option<Arc<AtomicBool>>,
    ) -> Result<Vec<Sentence>, String> {
        self.run_after(LEAD_IN, pcm, language, abort_flag).await
    }

    /// Recognizes `pcm` after `lead_in` samples of silence.
    async fn run_after(
        &self,
        lead_in: usize,
        pcm: Vec<f32>,
        language: String,
        abort_flag: Option<Arc<AtomicBool>>,
    ) -> Result<Vec<Sentence>, String> {
        self.ensure_loaded().await?;
        if abort_flag
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst))
        {
            return Ok(Vec::new());
        }

        let normalized = normalize_level(&pcm);
        let mut input = vec![0.0f32; lead_in + normalized.len() + LEAD_IN];
        input[lead_in..lead_in + normalized.len()].copy_from_slice(&normalized);

        let duration = pcm.len() as f64 / 16000.0;
        let loaded = self.loaded.clone();
        let raw = run_on_4mb_thread(move || {
            let mut guard = loaded.lock().unwrap();
            let Some(slot) = guard.as_mut() else {
                return Err("ASR モデルが読み込まれていません".to_string());
            };
            let text = slot
                .engine
                .run(&input, &language, abort_flag.as_deref(), true)?;
            Ok(text.map(|t| (t, slot.engine.words())))
        })
        .await??;

        let Some((text, words)) = raw else {
            return Ok(Vec::new());
        };
        let text = cleanup_transcript(&text);
        if text.is_empty() {
            return Ok(Vec::new());
        }
        Ok(sentences::timed(
            &text,
            &words,
            (lead_in / 16) as i64,
            duration,
        ))
    }

    /// Recognizes `pcm` without its first `lead` samples, which hold the sentence before it. A piece cut out right
    /// after a sentence sometimes comes back without any punctuation, and then no sentence can be found in it. Only
    /// then is it recognized again together with that sentence, which is taken off the result.
    async fn run_led(
        &self,
        pcm: Vec<f32>,
        lead: usize,
        language: String,
        abort_flag: Option<Arc<AtomicBool>>,
    ) -> Result<Vec<Sentence>, String> {
        let lead = lead.min(pcm.len());
        let piece = pcm[lead..].to_vec();
        let long = piece.len() >= 3 * 16000;
        let alone = self
            .run_once(piece, language.clone(), abort_flag.clone())
            .await?;
        if lead == 0 || !long || alone.is_empty() || sentences::is_punctuated(&alone) {
            return Ok(alone);
        }
        let both = self.run_once(pcm, language, abort_flag).await?;
        Ok(sentences::after(both, lead as f64 / 16000.0).unwrap_or(alone))
    }

    /// Recognizes a piece of a finished recording. Text that comes back without any punctuation cannot be divided into
    /// sentences: a longer silence in front often brings it back, and two shorter pieces nearly always do. Either is
    /// used only when it does not lose words, and a failed attempt leaves the first text as it is.
    /// A piece the model gets stuck on is read in two parts; what still cannot be read is marked, so that one bad moment
    /// does not cost the rest of the recording.
    async fn run_offline(&self, pcm: Vec<f32>, language: String) -> Result<Vec<Sentence>, String> {
        let first = match self.run_once(pcm.clone(), language.clone(), None).await {
            Err(e) if e == STUCK => return self.run_halves(&pcm, language, true).await,
            first => first?,
        };
        if first.is_empty() || pcm.len() < 3 * 16000 || sentences::is_punctuated(&first) {
            return Ok(first);
        }
        let better =
            |s: &Vec<Sentence>| sentences::is_punctuated(s) && sentences::keeps_words(&first, s);
        let again = self
            .run_after(3 * LEAD_IN, pcm.clone(), language.clone(), None)
            .await;
        if let Some(again) = again.ok().filter(better) {
            return Ok(again);
        }
        if pcm.len() < 6 * 16000 {
            return Ok(first);
        }
        let halves = self.run_halves(&pcm, language, false).await;
        Ok(halves.ok().filter(better).unwrap_or(first))
    }

    async fn run_halves(
        &self,
        pcm: &[f32],
        language: String,
        mark_unread: bool,
    ) -> Result<Vec<Sentence>, String> {
        let cut = quietest(pcm);
        let mut said = Vec::new();
        for (from, to) in [(0, cut), (cut, pcm.len())] {
            let offset = from as f64 / 16000.0;
            let half = self
                .run_once(pcm[from..to].to_vec(), language.clone(), None)
                .await;
            let half = match half {
                Err(e) if mark_unread && e == STUCK => vec![Sentence {
                    text: "（聞き取れませんでした）".to_string(),
                    start: 0.0,
                    end: (to - from) as f64 / 16000.0,
                }],
                half => half?,
            };
            said.extend(half.into_iter().map(|s| Sentence {
                start: s.start + offset,
                end: s.end + offset,
                ..s
            }));
        }
        Ok(said)
    }

    pub async fn transcribe_if_idle(
        &self,
        pcm: Vec<f32>,
        lead: usize,
        language: String,
    ) -> Option<Vec<Sentence>> {
        if !self.is_loaded() {
            return None;
        }
        let this = self.clone();
        match self
            .scheduler
            .try_asr_partial(move |abort| async move {
                this.run_led(pcm, lead, language, Some(abort)).await
            })
            .await
        {
            JobResult::Ok {
                value: Ok(parts), ..
            } if !parts.is_empty() => Some(parts),
            _ => None,
        }
    }

    pub async fn transcribe_live(
        &self,
        pcm: Vec<f32>,
        lead: usize,
        language: String,
    ) -> Result<LiveAsrResult, String> {
        let audio_sec = pcm.len().saturating_sub(lead) as f64 / 16000.0;
        let this = self.clone();
        match self
            .scheduler
            .enqueue_asr_live(move || async move { this.run_led(pcm, lead, language, None).await })
            .await
        {
            JobResult::Skipped => Ok(LiveAsrResult::Skipped),
            JobResult::Ok {
                value,
                wait_ms,
                run_ms,
            } => Ok(LiveAsrResult::Ok {
                sentences: value?,
                wait_ms,
                run_ms,
                audio_sec,
            }),
        }
    }

    /// Median time (ms) of `runs` recognitions of `pcm`, after one untimed run that loads the model and
    /// warms up the device. Live captions go first; time spent waiting for them is not counted.
    pub async fn time_runs(&self, pcm: Vec<f32>, runs: usize) -> Result<u64, String> {
        let mut ms = Vec::new();
        for i in 0..=runs {
            let (this, pcm) = (self.clone(), pcm.clone());
            let took = self
                .scheduler
                .enqueue_asr_offline(move || async move {
                    let t = std::time::Instant::now();
                    this.run_once(pcm, "en".to_string(), None).await?;
                    Ok::<u64, String>(t.elapsed().as_millis() as u64)
                })
                .await?;
            if i > 0 {
                ms.push(took);
            }
        }
        ms.sort_unstable();
        Ok(ms[ms.len() / 2])
    }

    pub async fn transcribe_offline(
        &self,
        pcm: Vec<f32>,
        language: String,
    ) -> Result<Vec<Sentence>, String> {
        let this = self.clone();
        self.scheduler
            .enqueue_asr_offline(move || async move { this.run_offline(pcm, language).await })
            .await
    }
}

pub(crate) async fn run_on_4mb_thread<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("asr-worker".to_string())
        .stack_size(4 * 1024 * 1024)
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())
}

/// The middle of the quietest 0.1 s in the middle part of `pcm`.
fn quietest(pcm: &[f32]) -> usize {
    const FRAME: usize = 1600;
    let n = pcm.len() / FRAME;
    let energy = |i: &usize| -> f32 {
        let frame = &pcm[i * FRAME..(i + 1) * FRAME];
        frame.iter().map(|x| x * x).sum()
    };
    (n * 3 / 10..n * 7 / 10)
        .min_by(|a, b| energy(a).total_cmp(&energy(b)))
        .map_or(pcm.len() / 2, |i| i * FRAME + FRAME / 2)
}

/// Drops special tags `<|...|>` and pure-punctuation hallucinations.
pub fn cleanup_transcript(t: &str) -> String {
    let mut stripped = String::with_capacity(t.len());
    let mut rest = t;
    while let Some(start) = rest.find("<|") {
        stripped.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("|>") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            stripped.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    stripped.push_str(rest);
    let s = stripped.trim();
    let is_junk = s.chars().all(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '.' | '。' | '、' | ',' | '!' | '?' | '！' | '？' | '…' | '・' | '-'
            )
    });
    if is_junk {
        String::new()
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divides_at_the_quietest_moment_of_the_middle_part() {
        let mut pcm = vec![0.5f32; 160_000];
        pcm[..3200].fill(0.0); // quiet, but too near the edge
        pcm[80_000..81_600].fill(0.01);
        assert_eq!(quietest(&pcm), 80_800);
    }

    #[test]
    fn cleans_special_tokens_and_punctuation_noise() {
        assert_eq!(
            cleanup_transcript("<|ja|> こんにちは。 <|endoftext|>"),
            "こんにちは。"
        );
        assert_eq!(cleanup_transcript("... 。、！？ "), "");
    }
}
