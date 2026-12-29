// Level normalization before speech recognition.
// Raises quiet or distant speech up to a steady speech level while leaving already-loud clips alone.

const FRAME: usize = 480; // 30 ms at 16 kHz
const TARGET_RMS: f32 = 0.05; // ≈ -26 dBFS speech level
const MAX_GAIN: f32 = 10.0; // at most +20 dB
const PEAK_LIMIT: f32 = 0.95; // never push a peak into clipping

/// Speech level of a clip: the 90th percentile of 30 ms frame RMS, so pauses do not drag it down.
pub fn speech_level(pcm: &[f32]) -> f32 {
    let n = pcm.len() / FRAME;
    if n == 0 {
        return 0.0;
    }
    let mut energies: Vec<f32> = (0..n)
        .map(|f| {
            let slice = &pcm[f * FRAME..(f + 1) * FRAME];
            let sum: f32 = slice.iter().map(|&v| v * v).sum();
            (sum / FRAME as f32).sqrt()
        })
        .collect();
    energies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = (n - 1).min(((n as f64) * 0.9).floor() as usize);
    energies[idx]
}

/// Gain that brings the clip up to the target level: never below 1, never above MAX_GAIN, never clipping.
pub fn normalization_gain(pcm: &[f32]) -> f32 {
    let level = speech_level(pcm);
    if level <= 0.0 {
        return 1.0;
    }
    let peak = pcm.iter().fold(0.0_f32, |acc, &v| acc.max(v.abs()));
    let mut g = (TARGET_RMS / level).min(MAX_GAIN);
    if peak > 0.0 {
        g = g.min(PEAK_LIMIT / peak);
    }
    g.max(1.0)
}

/// Returns a new buffer raised to speech level (or clones input as-is if no boost is needed).
pub fn normalize_level(pcm: &[f32]) -> Vec<f32> {
    let g = normalization_gain(pcm);
    if g <= 1.01 {
        return pcm.to_vec();
    }
    pcm.iter().map(|&v| v * g).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(samples: usize, amp: f32) -> Vec<f32> {
        (0..samples)
            .map(|i| ((i as f32) * 0.1).sin() * amp)
            .collect()
    }

    #[test]
    fn raises_quiet_speech_and_leaves_loud_audio() {
        let quiet = sine(16000, 0.01);
        let boosted = normalize_level(&quiet);
        assert!((speech_level(&boosted) - TARGET_RMS).abs() < 0.01);

        let loud = sine(16000, 0.3);
        let untouched = normalize_level(&loud);
        assert_eq!(untouched, loud);
    }

    #[test]
    fn caps_gain_and_prevents_clipping() {
        let near_silent = sine(16000, 0.0001);
        assert!((normalization_gain(&near_silent) - MAX_GAIN).abs() < 1e-4);

        let mut with_click = sine(16000, 0.01);
        with_click[100] = 0.9;
        let out = normalize_level(&with_click);
        let max_peak = out.iter().fold(0.0_f32, |a, &v| a.max(v.abs()));
        assert!(max_peak <= PEAK_LIMIT + 1e-4);
    }

    #[test]
    fn pauses_and_silence_behave_safely() {
        let mut with_pause = vec![0.0_f32; 16000 * 3];
        let speech = sine(16000, 0.1);
        with_pause[16000..32000].copy_from_slice(&speech);
        assert!(speech_level(&with_pause) > 0.06);

        assert_eq!(normalization_gain(&vec![0.0_f32; 16000]), 1.0);
        assert_eq!(normalization_gain(&[]), 1.0);
    }
}
