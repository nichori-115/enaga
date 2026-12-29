// Recording storage, lifecycle, segment/slide editing, file import, offline translation, and export commands.
use super::{encode_f32_b64, reveal_in_os, AppState, AUDIO_EXT};
use crate::audio::decode_file_to_mono_16k;
use crate::held;
use crate::store::{format_transcript, Details, RecStatus, RecordingMeta, Redo, Segment, Store};
use crate::transcribe_ffi::AUTO_LANGUAGE;
use crate::translate::reads_as;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, State};

#[tauri::command]
pub fn rec_list(state: State<'_, AppState>) -> Result<Vec<RecordingMeta>, String> {
    state.store.list_recordings()
}

#[tauri::command]
pub fn rec_get(state: State<'_, AppState>, id: String) -> Result<RecordingMeta, String> {
    state.store.view_meta(&id)
}

/// A recording that began when the sound, counted in samples, was at `clock`.
#[derive(Serialize)]
pub struct Begun {
    meta: RecordingMeta,
    clock: u64,
}

#[tauri::command]
pub fn rec_begin(state: State<'_, AppState>, source: String) -> Result<Begun, String> {
    let lang = state.store.load_settings().language;
    let m =
        state
            .store
            .create_recording(&source, &lang, "audio.wav", RecStatus::Recording, None)?;
    let clock = state.store.wav_open(&m)?;
    Ok(Begun { meta: m, clock })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ended {
    meta: RecordingMeta,
    /// Seconds that could not be saved.
    missing_sec: f64,
}

#[tauri::command]
pub fn rec_end(state: State<'_, AppState>, id: String) -> Result<Ended, String> {
    let (dur, missing_sec) = state.store.wav_close(&id)?;
    let meta = state.store.update_meta(&id, |m| {
        m.duration_sec = dur;
        if m.status == RecStatus::Recording {
            m.status = RecStatus::Pending;
        }
    })?;
    Ok(Ended { meta, missing_sec })
}

#[tauri::command]
pub fn rec_set_status(
    state: State<'_, AppState>,
    id: String,
    status: RecStatus,
    error: Option<String>,
) -> Result<RecordingMeta, String> {
    state.store.update_meta(&id, |m| {
        m.status = status;
        m.error = error;
    })
}

#[tauri::command]
pub fn rec_set_duration(
    state: State<'_, AppState>,
    id: String,
    sec: f64,
) -> Result<RecordingMeta, String> {
    state.store.update_meta(&id, |m| {
        m.duration_sec = sec;
    })
}

#[tauri::command]
pub fn rec_clear_segments(
    state: State<'_, AppState>,
    id: String,
    language: String,
) -> Result<RecordingMeta, String> {
    state.store.update_meta(&id, |m| {
        m.segments.clear();
        m.edited = false;
        m.language = language;
        m.status = RecStatus::Transcribing;
        m.error = None;
    })
}

/// Notes that the audio is to be transcribed again, or (without `redo`) that this is over.
#[tauri::command]
pub fn rec_set_redo(
    state: State<'_, AppState>,
    id: String,
    redo: Option<Redo>,
) -> Result<RecordingMeta, String> {
    state.store.update_meta(&id, |m| m.redo = redo)
}

#[tauri::command]
pub fn rec_rename(
    state: State<'_, AppState>,
    id: String,
    title: String,
) -> Result<RecordingMeta, String> {
    state.store.update_meta(&id, |m| {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            m.title = trimmed.to_string();
        }
    })
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TranslateProgressPayload {
    id: String,
    done: usize,
    total: usize,
}

#[tauri::command]
pub async fn rec_translate(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<RecordingMeta, String> {
    let st = state.store.load_settings();
    if st.translate_to == "off" {
        return state.store.read_meta(&id);
    }
    let m = state.store.read_meta(&id)?;
    let total = m.segments.len();
    for (i, sg) in m.segments.iter().enumerate() {
        let done = sg.tr_lang.as_deref() == Some(st.translate_to.as_str())
            && sg.tr.as_ref().is_some_and(|t| !t.is_empty());
        if done || (m.language == AUTO_LANGUAGE && reads_as(&sg.text, &st.translate_to)) {
            continue;
        }
        let tr = state
            .mt
            .translate(sg.text.clone(), st.translate_to.clone())
            .await?;
        let target_lang = st.translate_to.clone();
        state.store.update_meta(&id, |x| {
            if let Some(slot) = x.segments.get_mut(i) {
                slot.tr = Some(tr);
                slot.tr_lang = Some(target_lang);
            }
        })?;
        let _ = app.emit(
            "rec:translateProgress",
            TranslateProgressPayload {
                id: id.clone(),
                done: i + 1,
                total,
            },
        );
    }
    state.store.read_meta(&id)
}

#[derive(Serialize)]
pub struct ReplaceSegmentsResp {
    pub replaced: bool,
    pub meta: RecordingMeta,
}

#[tauri::command]
pub fn rec_replace_segments(
    state: State<'_, AppState>,
    id: String,
    expected: Vec<String>,
    mut segments: Vec<Segment>,
    language: Option<String>,
) -> Result<ReplaceSegmentsResp, String> {
    let mut replaced = false;
    let meta = state.store.update_meta(&id, |m| {
        if m.segments.len() != expected.len()
            || m.segments
                .iter()
                .zip(expected.iter())
                .any(|(s, exp)| &s.text != exp)
        {
            return;
        }
        segments.sort_by(|a, b| {
            a.start
                .partial_cmp(&b.start)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        m.segments = segments;
        m.edited = false;
        if let Some(language) = language {
            m.language = language;
        }
        replaced = true;
    })?;
    Ok(ReplaceSegmentsResp { replaced, meta })
}

#[tauri::command]
pub fn rec_update_segment(
    state: State<'_, AppState>,
    id: String,
    index: usize,
    text: String,
) -> Result<RecordingMeta, String> {
    state.store.update_meta(&id, |m| {
        if let Some(seg) = m.segments.get_mut(index) {
            m.edited |= seg.text != text;
            seg.text = text;
        }
    })
}

#[tauri::command]
pub fn rec_delete_slide(
    state: State<'_, AppState>,
    id: String,
    index: usize,
) -> Result<RecordingMeta, String> {
    state.store.update_meta(&id, |m| {
        if index < m.slides.len() {
            m.slides.remove(index);
        }
    })
}

#[tauri::command]
pub fn rec_omit_slides(
    state: State<'_, AppState>,
    id: String,
    omit: bool,
) -> Result<RecordingMeta, String> {
    state.store.update_meta(&id, |m| m.omit_slides = omit)
}

#[tauri::command]
pub fn rec_set_details(
    state: State<'_, AppState>,
    id: String,
    details: Details,
) -> Result<RecordingMeta, String> {
    state.store.set_details(&id, details)
}

/// All minutes by the id of their recording.
#[tauri::command]
pub fn rec_minutes(state: State<'_, AppState>) -> HashMap<String, String> {
    state.store.all_minutes()
}

/// `base` is what the user began to edit: minutes that an AI app has saved since then are not lost.
#[tauri::command]
pub fn rec_save_minutes(
    state: State<'_, AppState>,
    id: String,
    text: String,
    base: Option<String>,
) -> Result<String, String> {
    state
        .store
        .write_minutes(&id, &text, |now| now == base.as_deref())?
        .ok_or_else(|| "開いている間に、ほかのアプリが議事録を変えました。書いた内容をコピーしてから、開き直してください。".to_string())
}

#[tauri::command]
pub fn rec_delete_minutes(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.store.trash_minutes(&id)
}

#[tauri::command]
pub fn rec_delete(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.store.trash_recording(&id)
}

#[tauri::command]
pub fn rec_read_audio(state: State<'_, AppState>, id: String) -> Result<String, String> {
    let m = state.store.read_meta(&id)?;
    let bytes = fs::read(state.store.audio_path(&m)?).map_err(|e| e.to_string())?;
    Ok(B64.encode(&bytes))
}

#[tauri::command]
pub async fn rec_decode_audio(state: State<'_, AppState>, id: String) -> Result<String, String> {
    let m = state.store.read_meta(&id)?;
    let path = state.store.audio_path(&m)?;
    let pcm = tauri::async_runtime::spawn_blocking(move || decode_file_to_mono_16k(&path))
        .await
        .map_err(|e| e.to_string())??;
    Ok(encode_f32_b64(&pcm))
}

fn import_file_paths(store: &Store, paths: &[PathBuf]) -> Result<Vec<RecordingMeta>, String> {
    let mut out = Vec::new();
    let lang = store.load_settings().language;
    for p in paths {
        let Some(ext) = p
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
        else {
            continue;
        };
        if !AUDIO_EXT.contains(&ext.as_str()) {
            continue;
        }
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("import");
        let audio_file = format!("audio.{}", ext);
        let m =
            store.create_recording("import", &lang, &audio_file, RecStatus::Pending, Some(stem))?;
        fs::copy(p, store.audio_path(&m)?).map_err(|e| e.to_string())?;
        let held = held::of_file(stem, fs::metadata(p).ok()).to_rfc3339();
        let m = store.update_meta(&m.id, |m| m.held_at = held)?;
        out.push(m);
    }
    Ok(out)
}

#[tauri::command]
pub async fn rec_import(state: State<'_, AppState>) -> Result<Vec<RecordingMeta>, String> {
    let picked = rfd::AsyncFileDialog::new()
        .set_title("音声ファイルを読み込む")
        .add_filter("Audio / Video", AUDIO_EXT)
        .pick_files()
        .await;
    let Some(handles) = picked else {
        return Ok(Vec::new());
    };
    let paths: Vec<PathBuf> = handles
        .into_iter()
        .map(|h| h.path().to_path_buf())
        .collect();
    import_file_paths(&state.store, &paths)
}

#[tauri::command]
pub fn rec_import_paths(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<Vec<RecordingMeta>, String> {
    let pbufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    import_file_paths(&state.store, &pbufs)
}

fn sanitize_filename(title: &str) -> String {
    title
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect()
}

#[tauri::command]
pub async fn rec_export(
    state: State<'_, AppState>,
    id: String,
    fmt: String,
) -> Result<Option<String>, String> {
    let m = state.store.read_meta(&id)?;
    let ext = if fmt == "txt-ts" { "txt" } else { fmt.as_str() };
    let default_name = format!("{}.{}", sanitize_filename(&m.title), ext);
    let picked = rfd::AsyncFileDialog::new()
        .set_file_name(&default_name)
        .add_filter(ext.to_ascii_uppercase(), &[ext])
        .save_file()
        .await;
    let Some(handle) = picked else {
        return Ok(None);
    };
    let content = format!("\u{FEFF}{}", format_transcript(&m, &fmt)); // UTF-8 BOM for Windows Excel/Notepad
    fs::write(handle.path(), content.as_bytes()).map_err(|e| e.to_string())?;
    Ok(Some(handle.path().to_string_lossy().into_owned()))
}

#[tauri::command]
pub async fn rec_export_audio(
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<String>, String> {
    let m = state.store.read_meta(&id)?;
    let src = state.store.audio_path(&m)?;
    let ext = src.extension().and_then(|s| s.to_str()).unwrap_or("wav");
    let default_name = format!("{}.{}", sanitize_filename(&m.title), ext);
    let picked = rfd::AsyncFileDialog::new()
        .set_file_name(&default_name)
        .save_file()
        .await;
    let Some(handle) = picked else {
        return Ok(None);
    };
    fs::copy(&src, handle.path()).map_err(|e| e.to_string())?;
    Ok(Some(handle.path().to_string_lossy().into_owned()))
}

#[tauri::command]
pub fn rec_text(state: State<'_, AppState>, id: String, fmt: String) -> Result<String, String> {
    let m = state.store.read_meta(&id)?;
    Ok(format_transcript(&m, &fmt))
}

#[tauri::command]
pub fn rec_reveal(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let m = state.store.view_meta(&id)?;
    if m.unreadable {
        return reveal_in_os(&state.store.meta_path(&id)?);
    }
    reveal_in_os(&state.store.audio_path(&m)?)
}
