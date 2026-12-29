// Tauri IPC command handlers mirroring Enaga's API + native audio capture & decoding endpoints.
pub mod audio;
pub mod inference;
pub mod models;
pub mod recording;
pub mod settings;

pub use audio::*;
pub use inference::*;
pub use models::*;
pub use recording::*;
pub use settings::*;

use crate::asr::AsrEngine;
use crate::audio::AudioCaptureManager;
use crate::autoselect::{AutoSelect, Event};
use crate::download::Downloader;
use crate::models::needs_asr_download;
use crate::ocr::ScreenText;
use crate::speakers::Speakers;
use crate::store::{ModelKind, Store};
use crate::translate::MtEngine;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use std::path::Path;
use std::process::Command;
use tauri::{AppHandle, Emitter};

pub const AUDIO_EXT: &[&str] = &[
    "wav", "mp3", "m4a", "aac", "ogg", "oga", "opus", "flac", "webm", "mp4", "mov", "wma",
];

#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub asr: AsrEngine,
    pub mt: MtEngine,
    pub dl: Downloader,
    pub audio: AudioCaptureManager,
    pub auto: AutoSelect,
    pub speakers: Speakers,
    pub screen_text: ScreenText,
}

impl AppState {
    pub fn ensure_models(&self, app: AppHandle) {
        let s = self.store.load_settings();
        let found = self.store.find_model(&s, ModelKind::Asr);
        let dl_url = self.store.model_download_url(ModelKind::Asr);
        if self.auto.is_pending(&s) {
            self.start_auto_select(app.clone());
        } else if found.is_none() || needs_asr_download(found.as_deref(), &s.model_path, &dl_url) {
            let st = self.clone();
            let app_asr = app.clone();
            tauri::async_runtime::spawn(async move {
                if st.dl.download(ModelKind::Asr).await.is_ok() {
                    st.on_asr_model_downloaded(&app_asr).await;
                }
            });
        } else {
            let store = self.store.clone();
            let s_clone = s.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let _ = store.prune_stale_asr_models(Some(s_clone));
            });
        }

        if s.split_speakers && self.store.find_model(&s, ModelKind::Spk).is_none() {
            let dl = self.dl.clone();
            tauri::async_runtime::spawn(async move {
                let _ = dl.download(ModelKind::Spk).await;
            });
        }

        if s.translate_to != "off" && self.store.find_model(&s, ModelKind::Mt).is_none() {
            let st = self.clone();
            tauri::async_runtime::spawn(async move {
                if st.dl.download(ModelKind::Mt).await.is_ok() {
                    let _ = app.emit("mt:status", st.mt.get_status());
                }
            });
        }
    }

    pub(super) fn start_auto_select(&self, app: AppHandle) {
        let st = self.clone();
        tauri::async_runtime::spawn(async move {
            let asr = st.asr.clone();
            let on = move |e: Event| {
                let _ = match e {
                    Event::SettingsChanged(s) => app.emit("settings:changed", s),
                    Event::ModelChanged => app.emit("asr:status", asr.get_status()),
                    Event::Chosen(c) => app.emit("asr:chosen", c),
                };
            };
            if let Err(e) = st.auto.run(&on).await {
                st.store
                    .log_line(&format!("model selection stopped: {}", e));
            }
        });
    }

    pub async fn on_asr_model_downloaded(&self, app: &AppHandle) {
        self.asr.unload_when_idle().await;
        let removed = self.store.prune_stale_asr_models(None);
        if !removed.is_empty() {
            self.store
                .log_line(&format!("removed unused model: {}", removed.join(", ")));
        }
        let _ = app.emit("asr:status", self.asr.get_status());
        let asr = self.asr.clone();
        tauri::async_runtime::spawn(async move {
            let _ = asr.ensure_loaded().await;
        });
    }

    pub(super) async fn switch_asr_model(&self, app: AppHandle) {
        self.dl.stop(ModelKind::Asr).await;
        if self.asr.get_status().state != "ready" {
            let st = self.clone();
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                st.asr.unload_when_idle().await;
                let _ = app_clone.emit("asr:status", st.asr.get_status());
                let asr = st.asr.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = asr.ensure_loaded().await;
                });
                let removed = st.store.prune_stale_asr_models(None);
                if !removed.is_empty() {
                    st.store
                        .log_line(&format!("removed unused model: {}", removed.join(", ")));
                }
            });
        }
        self.ensure_models(app);
    }
}

pub(super) fn decode_f32_b64(b64: &str) -> Result<Vec<f32>, String> {
    let bytes = B64.decode(b64).map_err(|e| e.to_string())?;
    if bytes.len() % 4 != 0 {
        return Err("invalid float32 byte length".to_string());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for &chunk in bytes.as_chunks::<4>().0 {
        out.push(f32::from_le_bytes(chunk));
    }
    Ok(out)
}

pub(super) fn encode_f32_b64(pcm: &[f32]) -> String {
    let mut bytes = Vec::with_capacity(pcm.len() * 4);
    for &v in pcm {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    B64.encode(&bytes)
}

pub(super) fn open_in_os(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub(super) fn reveal_in_os(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(parent) = path.parent() {
            return open_in_os(parent);
        }
        Ok(())
    }
}
