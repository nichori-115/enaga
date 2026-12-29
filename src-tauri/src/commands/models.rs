// ASR, translation, and model download management commands.
use super::{open_in_os, AppState};
use crate::asr::AsrStatus;
use crate::download::DlState;
use crate::store::{ModelKind, Settings, SettingsPatch};
use crate::translate::MtStatus;
use std::fs;
use tauri::{AppHandle, Emitter, State};

#[tauri::command]
pub fn asr_status(state: State<'_, AppState>) -> AsrStatus {
    state.asr.get_status()
}

#[tauri::command]
pub async fn asr_load(state: State<'_, AppState>) -> Result<AsrStatus, String> {
    state.asr.ensure_loaded().await?;
    Ok(state.asr.get_status())
}

#[tauri::command]
pub async fn asr_devices(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    Ok(state.asr.list_devices().await)
}

#[tauri::command]
pub async fn asr_pick_model(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let picked = rfd::AsyncFileDialog::new()
        .set_title("モデルファイルを選択")
        .add_filter("GGUF model", &["gguf"])
        .pick_file()
        .await;
    let Some(handle) = picked else {
        return Ok(None);
    };
    let path_str = handle.path().to_string_lossy().into_owned();
    state.store.save_settings(SettingsPatch {
        model_path: Some(path_str.clone()),
        ..Default::default()
    })?;
    state.asr.unload();
    Ok(Some(path_str))
}

#[tauri::command]
pub fn asr_open_models_dir(state: State<'_, AppState>) -> Result<(), String> {
    let dir = state.store.models_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    open_in_os(&dir)
}

/// Lets the browser download a model, for when the app itself cannot.
#[tauri::command]
pub fn dl_open_in_browser(state: State<'_, AppState>, kind: ModelKind) -> Result<(), String> {
    let url = state.store.model_download_url(kind);
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err("URL を開けません".to_string());
    }
    open_in_os(std::path::Path::new(&url))
}

#[tauri::command]
pub fn dl_state(state: State<'_, AppState>, kind: ModelKind) -> DlState {
    state.dl.get_state(kind)
}

#[tauri::command]
pub fn dl_start(app: AppHandle, state: State<'_, AppState>, kind: ModelKind, again: Option<bool>) {
    let st = state.inner().clone();
    if kind == ModelKind::Asr && st.auto.is_pending(&st.store.load_settings()) {
        return st.start_auto_select(app);
    }
    tauri::async_runtime::spawn(async move {
        let res = match again {
            Some(true) => st.dl.download_again(kind).await,
            _ => st.dl.download(kind).await,
        };
        if res.is_ok() {
            match kind {
                ModelKind::Asr => st.on_asr_model_downloaded(&app).await,
                ModelKind::Ocr | ModelKind::OcrFind => {}
                ModelKind::Spk => {} // the page starts using it when it sees the download finish
                ModelKind::Mt => {
                    let _ = app.emit("mt:status", st.mt.get_status());
                }
            }
        }
    });
}

#[tauri::command]
pub fn dl_cancel(state: State<'_, AppState>, kind: ModelKind) {
    state.dl.cancel(kind);
}

#[tauri::command]
pub fn mt_status(state: State<'_, AppState>) -> MtStatus {
    state.mt.get_status()
}

#[tauri::command]
pub fn mt_clear_live(state: State<'_, AppState>) {
    state.mt.clear_live_queue();
}

#[tauri::command]
pub fn mt_set_target(
    app: AppHandle,
    state: State<'_, AppState>,
    to: String,
    accepted: Option<bool>,
) -> Result<Settings, String> {
    let s = state.store.save_settings(SettingsPatch {
        translate_to: Some(to.clone()),
        translate_accepted: if accepted == Some(true) {
            Some(true)
        } else {
            None
        },
        ..Default::default()
    })?;
    state.mt.clear_live_queue();
    if to != "off" && state.store.find_model(&s, ModelKind::Mt).is_none() {
        state.ensure_models(app.clone());
    }
    let _ = app.emit("mt:status", state.mt.get_status());
    Ok(s)
}
