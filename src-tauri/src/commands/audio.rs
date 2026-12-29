// Native audio capture start/stop and microphone device enumeration commands.
use super::{encode_f32_b64, AppState};
use crate::audio::{list_mics, MicDeviceInfo};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

#[tauri::command]
pub fn audio_list_mics() -> Vec<MicDeviceInfo> {
    list_mics()
}

// Off the main thread: may wait for a macOS permission prompt or ScreenCaptureKit.
#[tauri::command(async)]
pub fn audio_start(
    app: AppHandle,
    state: State<'_, AppState>,
    source: String,
    mic_device_id: String,
) -> Result<(), String> {
    let settings = state.store.load_settings();
    let app_pcm = app.clone();
    let store = state.store.clone();
    let app_end = app.clone();
    state
        .audio
        .start(
            &source,
            &mic_device_id,
            settings.mic_noise_suppression,
            settings.mic_auto_gain,
            Arc::new(move |pcm, raw| {
                let (clock, troubles) = store.record(pcm);
                for t in troubles {
                    store.log_line(&format!(
                        "recording {}: {}",
                        t.id,
                        t.error.as_deref().unwrap_or("can be written again")
                    ));
                    let _ = app_pcm.emit("rec:trouble", t);
                }
                let _ = app_pcm.emit(
                    "audio:pcm",
                    (encode_f32_b64(pcm), encode_f32_b64(raw), clock),
                );
            }),
            Arc::new(move || {
                let _ = app_end.emit("audio:ended", ());
            }),
            Arc::new(move || {
                let _ = app.emit("audio:speakers", ());
            }),
        )
        .map_err(|payload| serde_json::to_string(&payload).unwrap_or(payload.message))
}

#[tauri::command]
pub fn audio_stop(state: State<'_, AppState>) {
    state.audio.stop();
}
