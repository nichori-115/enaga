// Native audio capture (mic via cpal, system loopback via WASAPI / ScreenCaptureKit, real-time mix)
// and audio file decoding via Symphonia, all resampled to 16 kHz mono f32.
mod capture;
mod decode;
mod macos_sck;
mod mixer;
mod resample_denoise;

use serde::{Deserialize, Serialize};

pub use capture::{list_mics, AudioCaptureManager};
pub use decode::decode_file_to_mono_16k;
pub use macos_sck::check_screen_access;
pub use mixer::MeetingMixer;
pub use resample_denoise::{MicDenoiser, MicSample, Resampler16k};

pub const TARGET_SR: u32 = 16000;
pub(super) const CHUNK_SAMPLES: usize = 1024; // ~64 ms at 16 kHz

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MicDeviceInfo {
    pub device_id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureErrorPayload {
    pub code: String, // "permission" | "no-audio" | "overconstrained" | "busy" | "unsupported" | "unknown"
    pub source: String, // "mic" | "system"
    pub message: String,
}

impl CaptureErrorPayload {
    pub fn new(code: &str, source: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            source: source.to_string(),
            message: message.into(),
        }
    }
}

#[inline]
pub(super) fn slice_rms(s: &[f32]) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    let sum: f32 = s.iter().map(|&x| x * x).sum();
    (sum / (s.len() as f32)).sqrt()
}
