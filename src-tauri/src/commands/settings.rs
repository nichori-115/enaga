// Settings, platform inspection, outside MCP access info, system permissions, logging, and window controls.
use super::AppState;
use crate::audio::check_screen_access;
use crate::store::{Settings, SettingsPatch};
use serde::Serialize;
#[cfg(target_os = "macos")]
use std::process::Command;
use tauri::{AppHandle, State, WebviewWindow};

pub fn platform_str() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "windows") {
        "win32"
    } else {
        "linux"
    }
}

#[tauri::command]
pub fn get_platform() -> &'static str {
    platform_str()
}

#[tauri::command]
pub fn settings_get(state: State<'_, AppState>) -> Settings {
    state.store.load_settings()
}

/// What an AI app needs to know to start Enaga as an MCP server.
#[derive(Serialize)]
pub struct OutsideInfo {
    forbidden: bool,
    command: String,
}

#[tauri::command]
pub fn outside_info(state: State<'_, AppState>) -> OutsideInfo {
    let exe = std::env::current_exe().unwrap_or_default();
    OutsideInfo {
        forbidden: state.store.outside_forbidden(),
        command: exe.to_string_lossy().into_owned(),
    }
}

#[tauri::command]
pub async fn settings_set(
    app: AppHandle,
    state: State<'_, AppState>,
    mut patch: SettingsPatch,
) -> Result<Settings, String> {
    if let Some(p) = &patch.proxy {
        patch.proxy = Some(crate::download::parse_proxy(p)?);
    }
    let before = state.store.load_settings();
    if patch.asr_auto == Some(true) {
        state.store.clear_asr_choice(); // choosing it again repeats the test
    }
    let after = state.store.save_settings(patch)?;
    if before.model_path != after.model_path
        || before.backend != after.backend
        || before.threads != after.threads
    {
        state.asr.unload();
    }
    if before.threads != after.threads {
        state.mt.unload().await;
    }
    if before.asr_model != after.asr_model {
        state.switch_asr_model(app).await;
    } else if before.asr_auto != after.asr_auto
        || before.proxy != after.proxy // models that could not be downloaded are tried again
        || (after.split_speakers && !before.split_speakers)
    {
        state.ensure_models(app);
    }
    Ok(after)
}

#[tauri::command]
pub fn sys_screen_access() -> &'static str {
    check_screen_access()
}

#[tauri::command]
pub fn sys_open_screen_settings() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn app_log(state: State<'_, AppState>, line: String) {
    state.store.log_line(&line);
}

#[tauri::command]
pub fn win_pin(window: WebviewWindow) -> Result<bool, String> {
    let cur = window.is_always_on_top().unwrap_or(false);
    let next = !cur;
    window.set_always_on_top(next).map_err(|e| e.to_string())?;
    Ok(next)
}

/// Bounces the Dock icon once, or lights up the taskbar button; the window stays where it is.
#[tauri::command]
pub fn win_attention(window: WebviewWindow) {
    let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
}
