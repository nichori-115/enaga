// Live and offline ASR, speaker diarization, and live translation commands.
use super::{decode_f32_b64, AppState};
use crate::asr::LiveAsrResult;
use crate::sentences::Sentence;
use crate::speakers::{Source, Update};
use crate::store::{ModelKind, RecordingMeta, Segment};
use crate::transcribe_ffi::AUTO_LANGUAGE;
use crate::translate::{reads_as, LiveMtResult};
use serde::Serialize;
use tauri::State;

#[tauri::command]
pub async fn spk_feed(
    state: State<'_, AppState>,
    source: Source,
    pcm_b64: String,
    first: bool,
    last: bool,
) -> Result<Option<Update>, String> {
    let pcm = decode_f32_b64(&pcm_b64)?;
    state.speakers.feed(source, pcm, first, last).await
}

#[tauri::command]
pub async fn asr_partial(
    state: State<'_, AppState>,
    pcm_b64: String,
    lead: Option<usize>,
    language: String,
) -> Result<Option<Vec<Sentence>>, String> {
    let Ok(pcm) = decode_f32_b64(&pcm_b64) else {
        return Ok(None);
    };
    Ok(state
        .asr
        .transcribe_if_idle(pcm, lead.unwrap_or(0), language)
        .await)
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum LiveSegmentResp {
    #[serde(rename_all = "camelCase")]
    Ok {
        segments: Vec<Segment>,
        wait_ms: u64,
        run_ms: u64,
        audio_sec: f64,
    },
    #[serde(rename_all = "camelCase")]
    Empty {
        wait_ms: u64,
        run_ms: u64,
        audio_sec: f64,
    },
    Skipped,
}

/// Adds segments in time order. A rejoined sentence replaces the fragments it was first recognized as.
fn put_segments(m: &mut RecordingMeta, add: Vec<Segment>) {
    let (Some(from), Some(to)) = (add.first().map(|s| s.start), add.last().map(|s| s.end)) else {
        return;
    };
    m.segments
        .retain(|s| s.start < from - 1e-3 || s.end > to + 1e-3);
    m.segments.extend(add);
    m.segments.sort_by(|a, b| {
        a.start
            .partial_cmp(&b.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
}

/// Sentences of a piece of audio that spans `start`..`end` of the recording.
fn to_segments(sentences: Vec<Sentence>, start: f64, end: f64) -> Vec<Segment> {
    let last = sentences.len().saturating_sub(1);
    sentences
        .into_iter()
        .enumerate()
        .map(|(i, s)| Segment {
            start: start + s.start,
            end: if i == last { end } else { start + s.end },
            text: s.text,
            tr: None,
            tr_lang: None,
        })
        .collect()
}

#[tauri::command]
pub async fn asr_live_segment(
    state: State<'_, AppState>,
    id: String,
    start: f64,
    end: f64,
    pcm_b64: String,
    lead: Option<usize>,
    language: String,
) -> Result<LiveSegmentResp, String> {
    let pcm = decode_f32_b64(&pcm_b64)?;
    match state
        .asr
        .transcribe_live(pcm, lead.unwrap_or(0), language)
        .await?
    {
        LiveAsrResult::Skipped => Ok(LiveSegmentResp::Skipped),
        LiveAsrResult::Ok {
            sentences,
            wait_ms,
            run_ms,
            audio_sec,
        } => {
            if sentences.is_empty() {
                return Ok(LiveSegmentResp::Empty {
                    wait_ms,
                    run_ms,
                    audio_sec,
                });
            }
            let segments = to_segments(sentences, start, end);
            if !id.is_empty() {
                let add = segments.clone();
                state.store.update_meta(&id, |m| put_segments(m, add))?;
            }
            Ok(LiveSegmentResp::Ok {
                segments,
                wait_ms,
                run_ms,
                audio_sec,
            })
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum LiveTranslateResp {
    #[serde(rename_all = "camelCase")]
    Ok {
        tr: String,
        tr_lang: String,
        wait_ms: u64,
        run_ms: u64,
    },
    Skipped,
}

#[tauri::command]
pub async fn mt_live(
    state: State<'_, AppState>,
    id: String,
    start: f64,
    end: f64,
    text: String,
    language: String,
    to: String,
) -> Result<LiveTranslateResp, String> {
    let st = state.store.load_settings();
    if to == "off"
        || to == language
        || st.translate_to != to
        || state.store.find_model(&st, ModelKind::Mt).is_none()
    {
        return Ok(LiveTranslateResp::Skipped);
    }
    if language == AUTO_LANGUAGE && reads_as(&text, &to) {
        // Nothing to translate; not a skip, which the UI reports as falling behind.
        return Ok(LiveTranslateResp::Ok {
            tr: String::new(),
            tr_lang: to,
            wait_ms: 0,
            run_ms: 0,
        });
    }
    match state.mt.translate_live(text.clone(), to.clone()).await? {
        LiveMtResult::Skipped => Ok(LiveTranslateResp::Skipped),
        LiveMtResult::Ok {
            text: tr,
            wait_ms,
            run_ms,
        } => {
            if tr.is_empty() {
                return Ok(LiveTranslateResp::Skipped);
            }
            if !id.is_empty() {
                let tr_clone = tr.clone();
                let to_clone = to.clone();
                let _ = state.store.update_meta(&id, |m| {
                    if let Some(target) = m.segments.iter_mut().find(|s| {
                        (s.start - start).abs() < 1e-6
                            && (s.end - end).abs() < 1e-6
                            && s.text == text
                    }) {
                        target.tr = Some(tr_clone);
                        target.tr_lang = Some(to_clone);
                    }
                });
            }
            Ok(LiveTranslateResp::Ok {
                tr,
                tr_lang: to,
                wait_ms,
                run_ms,
            })
        }
    }
}

#[tauri::command]
pub async fn asr_segment(
    state: State<'_, AppState>,
    id: String,
    start: f64,
    end: f64,
    pcm_b64: String,
    language: String,
) -> Result<Vec<Segment>, String> {
    let pcm = decode_f32_b64(&pcm_b64)?;
    let sentences = state.asr.transcribe_offline(pcm, language.clone()).await?;
    let mut segments = to_segments(sentences, start, end);
    let st = state.store.load_settings();
    if st.translate_to != "off"
        && st.translate_to != language
        && state.store.find_model(&st, ModelKind::Mt).is_some()
    {
        for seg in &mut segments {
            if language == AUTO_LANGUAGE && reads_as(&seg.text, &st.translate_to) {
                continue;
            }
            if let Ok(tr) = state
                .mt
                .translate(seg.text.clone(), st.translate_to.clone())
                .await
            {
                if !tr.is_empty() {
                    seg.tr = Some(tr);
                    seg.tr_lang = Some(st.translate_to.clone());
                }
            }
        }
    }
    if !id.is_empty() {
        let add = segments.clone();
        state.store.update_meta(&id, |m| put_segments(m, add))?;
    }
    Ok(segments)
}
