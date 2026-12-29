// Chooses the speech model for this PC: start with Nano, time it on a bundled clip, and move to the more
// accurate standard model only when that one, once downloaded, is also measured to be fast enough.
use crate::asr::AsrEngine;
use crate::download::Downloader;
use crate::models::{asr_size_of, is_obsolete_asr_model, AsrSize};
use crate::store::{ModelKind, Settings, SettingsPatch, Store};
use crate::translate::MtEngine;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// Ten seconds of speech, 16 kHz mono PCM16.
const CLIP: &[u8] = include_bytes!("../assets/speedtest.pcm");
const TIMED_RUNS: usize = 3;

/// Time allowed to recognize 10 s of speech.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Standard is used at or below this. At 1.5 s, sentences up to 13 s can still be rejoined within 2 s.
    pub standard_ms: u64,
    /// Nano is 3.3-3.7x faster than standard; above this, standard has no chance and is not downloaded.
    pub nano_ms: u64,
    pub min_memory: u64,
}

pub const LIMITS: Limits = Limits {
    standard_ms: 1500,
    nano_ms: 450,
    min_memory: 7 << 30,
};

/// Result of the test, kept so that it runs once per configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Choice {
    pub model: AsrSize,
    pub nano_ms: Option<u64>,
    pub standard_ms: Option<u64>,
    backend: String,
    threads: usize,
    translated: bool,
}

impl Choice {
    /// Turning translation on calls for a new test; turning it off does not, so toggling it never
    /// makes the app download models back and forth.
    pub fn is_valid_for(&self, s: &Settings) -> bool {
        self.backend == s.backend
            && self.threads == s.threads
            && (self.translated || s.translate_to == "off")
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    SettingsChanged(Settings),
    ModelChanged,
    Chosen(Choice),
}

pub fn standard_worth_trying(nano_ms: u64, memory: Option<u64>, l: &Limits) -> bool {
    nano_ms <= l.nano_ms && memory.is_none_or(|m| m >= l.min_memory)
}

pub fn clip_pcm() -> Vec<f32> {
    CLIP.as_chunks::<2>()
        .0
        .iter()
        .map(|&c| i16::from_le_bytes(c) as f32 / 32768.0)
        .collect()
}

#[derive(Clone)]
pub struct AutoSelect {
    pub store: Store,
    pub asr: AsrEngine,
    pub mt: MtEngine,
    pub dl: Downloader,
    pub limits: Limits,
    running: Arc<AtomicBool>,
}

struct Running(Arc<AtomicBool>);
impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl AutoSelect {
    pub fn new(store: Store, asr: AsrEngine, mt: MtEngine, dl: Downloader) -> Self {
        Self {
            store,
            asr,
            mt,
            dl,
            limits: LIMITS,
            running: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Automatic selection is on and has no result for the current settings yet.
    pub fn is_pending(&self, s: &Settings) -> bool {
        self.store.asr_choice_pending(s)
    }

    /// Run until a model is chosen, the user picks one, or a download or test fails (then the next start
    /// of the app carries on from the files already there).
    pub async fn run(&self, on: &(dyn Fn(Event) + Send + Sync)) -> Result<(), String> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let _running = Running(self.running.clone());
        let mut nano_ms = None;
        for _ in 0..6 {
            let s = self.store.load_settings();
            if !self.is_pending(&s) {
                return Ok(());
            }
            let found = self
                .store
                .find_model(&s, ModelKind::Asr)
                .filter(|p| !is_obsolete_asr_model(p));
            let size = found.as_deref().map(asr_size_of);
            match size {
                // Only the standard model is there (shipped with the app): test it before fetching Nano.
                Some(AsrSize::Standard) if s.asr_model == AsrSize::Nano => {
                    self.want(AsrSize::Standard, on)?;
                }
                Some(size) if size == s.asr_model => {
                    let ms = self.measure(&s).await?;
                    self.store
                        .log_line(&format!("model test: {:?} {} ms per 10 s", size, ms));
                    if !self.is_pending(&self.store.load_settings()) {
                        return Ok(());
                    }
                    if size == AsrSize::Nano {
                        nano_ms = Some(ms);
                        if standard_worth_trying(ms, total_memory(), &self.limits) {
                            self.want(AsrSize::Standard, on)?;
                            continue;
                        }
                        self.choose(&s, AsrSize::Nano, nano_ms, None, on)?;
                    } else if ms <= self.limits.standard_ms {
                        self.choose(&s, AsrSize::Standard, nano_ms, Some(ms), on)?;
                    } else {
                        self.want(AsrSize::Nano, on)?;
                        self.choose(&s, AsrSize::Nano, nano_ms, Some(ms), on)?;
                        let now = self.store.load_settings();
                        let have = self.store.find_model(&now, ModelKind::Asr);
                        if have.as_deref().map(asr_size_of) != Some(AsrSize::Nano) {
                            self.dl.download(ModelKind::Asr).await?;
                        }
                        self.asr.unload_when_idle().await;
                    }
                    self.prune();
                    on(Event::ModelChanged);
                    return self.asr.ensure_loaded().await;
                }
                _ => {
                    self.dl.download(ModelKind::Asr).await?;
                    self.asr.unload_when_idle().await;
                    on(Event::ModelChanged);
                }
            }
        }
        Err("モデルの自動選択が完了しませんでした".to_string())
    }

    fn want(&self, size: AsrSize, on: &(dyn Fn(Event) + Send + Sync)) -> Result<(), String> {
        let s = self.store.save_settings(SettingsPatch {
            asr_model: Some(size),
            asr_auto: Some(true),
            ..Default::default()
        })?;
        on(Event::SettingsChanged(s));
        Ok(())
    }

    fn choose(
        &self,
        tested: &Settings,
        model: AsrSize,
        nano_ms: Option<u64>,
        standard_ms: Option<u64>,
        on: &(dyn Fn(Event) + Send + Sync),
    ) -> Result<(), String> {
        let c = Choice {
            model,
            nano_ms,
            standard_ms,
            backend: tested.backend.clone(),
            threads: tested.threads,
            translated: tested.translate_to != "off",
        };
        self.store.save_asr_choice(&c)?;
        self.store.log_line(&format!("model chosen: {:?}", c));
        on(Event::Chosen(c));
        Ok(())
    }

    fn prune(&self) {
        let removed = self.store.prune_stale_asr_models(None);
        if !removed.is_empty() {
            self.store
                .log_line(&format!("removed unused model: {}", removed.join(", ")));
        }
    }

    /// Median time to recognize the clip, with translation working alongside when it is in use.
    async fn measure(&self, s: &Settings) -> Result<u64, String> {
        const LINE: &str = "The company said on Friday that it would close its oldest factory.";
        let translate =
            s.translate_to != "off" && self.store.find_model(s, ModelKind::Mt).is_some();
        let mut extra = 0;
        let mut load = None;
        if translate {
            // First call loads the model. A failing translator must not block choosing a speech model.
            let _ = self.mt.translate(LINE.into(), s.translate_to.clone()).await;
            self.asr.ensure_loaded().await?;
            if self.asr.is_on_cpu() && self.mt.is_on_cpu() {
                // They take turns on the CPU, so a caption waits for one translation.
                let t = Instant::now();
                let _ = self.mt.translate(LINE.into(), s.translate_to.clone()).await;
                extra = t.elapsed().as_millis() as u64;
            } else {
                let (mt, to) = (self.mt.clone(), s.translate_to.clone());
                let stop = Arc::new(AtomicBool::new(false));
                let flag = stop.clone();
                let task = tokio::spawn(async move {
                    while !flag.load(Ordering::SeqCst) {
                        if mt.translate(LINE.into(), to.clone()).await.is_err() {
                            break;
                        }
                    }
                });
                load = Some((stop, task));
            }
        }
        let res = self.asr.time_runs(clip_pcm(), TIMED_RUNS).await;
        if let Some((stop, task)) = load {
            stop.store(true, Ordering::SeqCst);
            let _ = task.await;
        }
        Ok(res? + extra)
    }
}

/// Installed memory in bytes, if it can be read.
pub fn total_memory() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct MemoryStatusEx {
            length: u32,
            load: u32,
            total_phys: u64,
            rest: [u64; 6],
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GlobalMemoryStatusEx(m: *mut MemoryStatusEx) -> i32;
        }
        let mut m = MemoryStatusEx {
            length: std::mem::size_of::<MemoryStatusEx>() as u32,
            load: 0,
            total_phys: 0,
            rest: [0; 6],
        };
        (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some(m.total_phys)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nano_result_decides_whether_standard_is_tried() {
        let gb = 1u64 << 30;
        assert!(standard_worth_trying(60, Some(16 * gb), &LIMITS));
        assert!(!standard_worth_trying(530, Some(16 * gb), &LIMITS)); // Ryzen 4750U, CPU only
        assert!(standard_worth_trying(320, Some(16 * gb), &LIMITS)); // the same laptop on its GPU
        assert!(!standard_worth_trying(60, Some(4 * gb), &LIMITS));
        assert!(standard_worth_trying(60, None, &LIMITS));
        assert_eq!(clip_pcm().len(), 160_000);
        assert!(total_memory().is_none_or(|m| m > gb));
    }

    #[test]
    fn result_is_reused_until_the_setup_gets_heavier() {
        let s = |backend: &str, to: &str| Settings {
            backend: backend.into(),
            translate_to: to.into(),
            ..Default::default()
        };
        let c = |translated| Choice {
            model: AsrSize::Standard,
            nano_ms: None,
            standard_ms: Some(200),
            backend: "auto".into(),
            threads: 0,
            translated,
        };
        assert!(c(false).is_valid_for(&s("auto", "off")));
        assert!(!c(false).is_valid_for(&s("auto", "en")));
        assert!(c(true).is_valid_for(&s("auto", "off")));
        assert!(!c(true).is_valid_for(&s("cpu", "off")));
    }
}
