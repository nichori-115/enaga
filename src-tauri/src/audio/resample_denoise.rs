// Anti-aliased streaming resampler, high-pass rumble filter, adaptive speech auto-gain,
// and RNNoise-based microphone noise suppression keeping clean and raw streams sample-aligned.
use super::{slice_rms, TARGET_SR};

/// Anti-aliased streaming mono resampler (to 16 kHz unless another output rate is given).
pub struct Resampler16k {
    in_rate: f64,
    out_rate: f64,
    pos: f64,
    prev_sample: f32,
    has_prev: bool,
}

impl Resampler16k {
    pub fn new(in_rate: u32) -> Self {
        Self::with_output(in_rate, TARGET_SR)
    }

    pub(super) fn with_output(in_rate: u32, out_rate: u32) -> Self {
        Self {
            in_rate: (in_rate.max(1)) as f64,
            out_rate: out_rate as f64,
            pos: 0.0,
            prev_sample: 0.0,
            has_prev: false,
        }
    }

    pub fn set_rate(&mut self, in_rate: u32) {
        let r = (in_rate.max(1)) as f64;
        if (self.in_rate - r).abs() > 0.5 {
            self.in_rate = r;
            self.pos = 0.0;
            self.has_prev = false;
        }
    }

    pub fn process_mono(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if (self.in_rate - self.out_rate).abs() < 0.5 {
            out.extend_from_slice(input);
            return;
        }
        let step = self.in_rate / self.out_rate;
        if !self.has_prev {
            self.prev_sample = input[0];
            self.has_prev = true;
        }

        let len = input.len();
        while self.pos < len as f64 {
            if step >= 1.0 {
                // Downsampling: average across [pos - step*0.5, pos + step*0.5] to suppress aliasing
                let center = self.pos;
                let half = step * 0.5;
                let start = (center - half).floor() as isize;
                let end = (center + half).ceil() as isize;
                let mut sum = 0.0f32;
                let mut count = 0usize;
                for idx in start..=end {
                    let v = if idx < 0 {
                        self.prev_sample
                    } else if (idx as usize) < len {
                        input[idx as usize]
                    } else {
                        break;
                    };
                    sum += v;
                    count += 1;
                }
                if count > 0 {
                    out.push(sum / (count as f32));
                }
            } else {
                // Upsampling: linear interpolation
                let i0 = self.pos.floor() as usize;
                let frac = (self.pos - (i0 as f64)) as f32;
                let s0 = input[i0];
                let s1 = if i0 + 1 < len { input[i0 + 1] } else { s0 };
                out.push(s0 + (s1 - s0) * frac);
            }
            self.pos += step;
        }
        self.pos -= len as f64;
        if self.pos < 0.0 {
            self.pos = 0.0;
        }
        self.prev_sample = *input.last().unwrap();
    }

    pub fn process_interleaved(
        &mut self,
        interleaved: &[f32],
        channels: usize,
        out: &mut Vec<f32>,
    ) {
        if channels <= 1 {
            self.process_mono(interleaved, out);
            return;
        }
        let frames = interleaved.len() / channels;
        let mut mono = Vec::with_capacity(frames);
        let inv = 1.0 / (channels as f32);
        for f in 0..frames {
            let base = f * channels;
            let mut sum = 0.0f32;
            for c in 0..channels {
                sum += interleaved[base + c];
            }
            mono.push(sum * inv);
        }
        self.process_mono(&mono, out);
    }
}

/// 4th-order high-pass (two cascaded Butterworth biquads) for 16 kHz mic audio.
/// Fan, traffic and handling rumble sits below the voice band but dominates frame energy,
/// which hides speech from the energy-based segmenter.
struct RumbleFilter {
    b0: f32,
    b1: f32,
    a1: f32,
    a2: f32,
    state: [[f32; 2]; 2],
}

impl RumbleFilter {
    const CUTOFF_HZ: f32 = 150.0;

    fn new() -> Self {
        let w = 2.0 * std::f32::consts::PI * Self::CUTOFF_HZ / TARGET_SR as f32;
        let (sin, cos) = w.sin_cos();
        let alpha = sin * std::f32::consts::FRAC_1_SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: (1.0 + cos) / 2.0 / a0,
            b1: -(1.0 + cos) / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            state: [[0.0; 2]; 2],
        }
    }

    fn process(&mut self, samples: &mut [f32]) {
        for v in samples {
            for z in &mut self.state {
                let x = *v;
                let y = self.b0 * x + z[0];
                z[0] = self.b1 * x - self.a1 * y + z[1];
                z[1] = self.b0 * x - self.a2 * y; // b2 == b0
                *v = y;
            }
        }
    }
}

/// One 16 kHz mono mic sample paired with its RNNoise speech probability (`None` when denoiser was off).
#[derive(Clone, Copy)]
pub struct MicSample {
    pub pcm: f32,
    /// The same moment before noise suppression, equally loud: speech recognition reads this better.
    pub raw: f32,
    pub vad: Option<f32>,
    /// How much `AutoGain` raised it.
    pub gain: f32,
}

/// Raises a quiet or distant voice before anything judges it by its loudness (noise suppression, the
/// meeting gate, speech detection). Follows speech only, so pauses do not turn the room noise up.
struct AutoGain {
    level: f32, // the user's speech level as the mic delivers it
    gain: f32,
}

impl AutoGain {
    const TARGET: f32 = 0.05;
    const MAX: f32 = 10.0;
    const START: f32 = 4.0;

    fn new() -> Self {
        Self {
            level: Self::TARGET / Self::START,
            gain: Self::START,
        }
    }

    /// `frame` is one 10 ms frame at 48 kHz, i16-scaled.
    fn apply(&mut self, frame: &mut [f32]) {
        let peak = frame.iter().fold(0.0f32, |m, v| m.max(v.abs())) / 32768.0;
        let from = self.gain;
        let want = (Self::TARGET / self.level).clamp(1.0, Self::MAX);
        // Rises by 10 dB in about half a second, comes down faster, and never clips.
        let to = want
            .clamp(from * 0.93, from * 1.025)
            .min((0.9 / peak.max(1e-6)).max(1.0));
        let from = from.min((0.9 / peak.max(1e-6)).max(1.0));
        let step = (to - from) / frame.len() as f32;
        for (i, v) in frame.iter_mut().enumerate() {
            *v *= from + step * (i + 1) as f32;
        }
        self.gain = to;
    }

    /// `clean_rms`: loudness of the frame after noise suppression, still raised by the gain.
    fn learn(&mut self, clean_rms: f32, vad: f32) {
        if vad < 0.7 || clean_rms < 0.0005 {
            return;
        }
        let now = clean_rms / self.gain;
        self.level += (now - self.level) * if now > self.level { 0.1 } else { 0.01 };
    }
}

/// Mic noise suppression: RNNoise at 48 kHz, then 16 kHz with low rumble removed.
/// Recordings and speech detection use the clean sound. Captions are recognized from `MicSample::raw`,
/// because suppression also takes away parts of the voice.
/// Also preserves RNNoise's per-10ms neural voice-activity probability so `MeetingMixer` can gate mic noise cleanly.
pub struct MicDenoiser {
    to_48k: Resampler16k,
    rnn: Box<nnnoiseless::DenoiseState<'static>>,
    pending: Vec<f32>, // 48 kHz, i16-scaled as RNNoise expects
    to_16k: Resampler16k,
    rumble: RumbleFilter,
    late_48k: [f32; nnnoiseless::DenoiseState::FRAME_SIZE], // RNNoise answers one frame late
    raw_to_16k: Resampler16k,
    raw_rumble: RumbleFilter,
    suppress: bool,
    auto_gain: Option<AutoGain>,
}

impl MicDenoiser {
    pub fn new(in_rate: u32) -> Self {
        Self::with(in_rate, true, false)
    }

    /// Without `suppress` the sound is only leveled; RNNoise still tells speech from noise.
    pub fn with(in_rate: u32, suppress: bool, auto_gain: bool) -> Self {
        Self {
            to_48k: Resampler16k::with_output(in_rate, 48000),
            rnn: nnnoiseless::DenoiseState::new(),
            pending: Vec::new(),
            to_16k: Resampler16k::new(48000),
            rumble: RumbleFilter::new(),
            late_48k: [0.0; nnnoiseless::DenoiseState::FRAME_SIZE],
            raw_to_16k: Resampler16k::new(48000),
            raw_rumble: RumbleFilter::new(),
            suppress,
            auto_gain: auto_gain.then(AutoGain::new),
        }
    }

    pub fn process_interleaved(&mut self, input: &[f32], channels: usize, out: &mut Vec<f32>) {
        let mut samples = Vec::new();
        self.process_interleaved_samples(input, channels, &mut samples);
        out.extend(samples.into_iter().map(|s| s.pcm));
    }

    pub fn process_interleaved_samples(
        &mut self,
        input: &[f32],
        channels: usize,
        out: &mut Vec<MicSample>,
    ) {
        const FRAME_48K: usize = nnnoiseless::DenoiseState::FRAME_SIZE; // 480 = 10 ms at 48 kHz
        let from = self.pending.len();
        self.to_48k
            .process_interleaved(input, channels, &mut self.pending);
        for v in &mut self.pending[from..] {
            *v *= 32768.0;
        }
        let n_frames = self.pending.len() / FRAME_48K;
        if n_frames == 0 {
            return;
        }
        let mut clean_48k = [0.0f32; FRAME_48K];
        let mut pcm_16k = Vec::with_capacity(164);
        let mut raw_16k = Vec::with_capacity(164);
        for f in 0..n_frames {
            let slice_48k = &mut self.pending[f * FRAME_48K..(f + 1) * FRAME_48K];
            if let Some(g) = &mut self.auto_gain {
                g.apply(slice_48k);
            }
            let vad = self.rnn.process_frame(&mut clean_48k, slice_48k);
            if let Some(g) = &mut self.auto_gain {
                g.learn(slice_rms(&clean_48k) / 32768.0, vad);
            }
            if !self.suppress {
                clean_48k.copy_from_slice(slice_48k);
            }
            for v in &mut clean_48k {
                *v /= 32768.0;
            }
            let gain = self.auto_gain.as_ref().map_or(1.0, |g| g.gain);
            pcm_16k.clear();
            self.to_16k.process_mono(&clean_48k, &mut pcm_16k);
            self.rumble.process(&mut pcm_16k);
            raw_16k.clear();
            if self.suppress {
                self.raw_to_16k.process_mono(&self.late_48k, &mut raw_16k);
                self.raw_rumble.process(&mut raw_16k);
                for (late, now) in self.late_48k.iter_mut().zip(slice_48k.iter()) {
                    *late = now / 32768.0;
                }
            } else {
                raw_16k.extend_from_slice(&pcm_16k);
            }
            out.extend(pcm_16k.iter().zip(&raw_16k).map(|(&pcm, &raw)| MicSample {
                pcm,
                raw,
                vad: Some(vad),
                gain,
            }));
        }
        self.pending.drain(..n_frames * FRAME_48K);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rumble_filter_removes_low_noise_and_keeps_voice() {
        let gain_at = |hz: f32| {
            let mut s: Vec<f32> = (0..16000)
                .map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / 16000.0).sin() * 0.5)
                .collect();
            RumbleFilter::new().process(&mut s);
            s[8000..].iter().fold(0.0f32, |m, v| m.max(v.abs())) / 0.5
        };
        assert!(gain_at(50.0) < 0.05);
        assert!(gain_at(300.0) > 0.9);
        assert!((gain_at(1000.0) - 1.0).abs() < 0.02);
    }

    #[test]
    fn mic_denoiser_quiets_steady_noise_at_common_device_rates() {
        for (rate, channels) in [(48000u32, 1usize), (44100, 2), (24000, 1), (16000, 1)] {
            let mut seed = 1u32;
            let noise: Vec<f32> = (0..rate as usize * 4 * channels)
                .map(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (seed as f32 / u32::MAX as f32 - 0.5) * 0.1
                })
                .collect();
            let mut d = MicDenoiser::new(rate);
            let mut out = Vec::new();
            for c in noise.chunks(512 * channels) {
                d.process_interleaved(c, channels, &mut out);
            }
            assert!(
                (out.len() as i64 - 64000).abs() < 400,
                "{rate}: {}",
                out.len()
            );
            let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
            let (before, after) = (rms(&noise), rms(&out[32000..]));
            assert!(after < before * 0.2, "{rate}: {before} -> {after}");
        }
    }

    #[test]
    fn resamples_48k_stereo_to_16k_mono() {
        let mut rs = Resampler16k::new(48000);
        // 48000 stereo frames = 1.0 second -> 96000 interleaved samples
        let mut stereo = Vec::with_capacity(96000);
        for i in 0..48000 {
            let v = ((i as f32) * 0.05).sin() * 0.5;
            stereo.push(v);
            stereo.push(v);
        }
        let mut out = Vec::new();
        rs.process_interleaved(&stereo, 2, &mut out);
        assert_eq!(out.len(), 16000);
    }

    #[test]
    fn auto_gain_raises_a_quiet_voice_but_not_a_loud_one_or_pauses() {
        let mut quiet = AutoGain::new();
        let mut loud = AutoGain::new();
        for _ in 0..600 {
            for (g, rms) in [(&mut quiet, 0.005f32), (&mut loud, 0.08)] {
                let mut frame = [rms * 32768.0; 480];
                g.apply(&mut frame);
                assert!(frame.iter().all(|v| v.abs() <= 32768.0));
                g.learn(slice_rms(&frame) / 32768.0, 0.95);
            }
        }
        assert!((quiet.gain - 10.0).abs() < 0.5, "{}", quiet.gain);
        assert!((loud.gain - 1.0).abs() < 0.05, "{}", loud.gain);
        for _ in 0..600 {
            loud.apply(&mut [30.0; 480]);
            loud.learn(0.001, 0.1);
        }
        assert!(
            (loud.gain - 1.0).abs() < 0.05,
            "a pause must not raise the room noise"
        );
    }

    #[test]
    fn raw_mic_sound_stays_in_step_with_the_clean_one() {
        // A buzz whose loudness keeps changing survives suppression well enough to compare timing.
        for (rate, channels) in [(48000u32, 1usize), (44100, 2), (16000, 1)] {
            let voice: Vec<f32> = (0..rate as usize * 4 * channels)
                .map(|i| {
                    let t = (i / channels) as f32 / rate as f32;
                    let buzz: f32 = (1..12)
                        .map(|h| (t * 140.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32)
                        .sum();
                    buzz * 0.05 * (t * 4.0 * std::f32::consts::TAU).sin().max(0.0)
                })
                .collect();
            let mut d = MicDenoiser::with(rate, true, true);
            let mut out = Vec::new();
            for c in voice.chunks(512 * channels) {
                d.process_interleaved_samples(c, channels, &mut out);
            }
            let out = &out[24000..];
            let match_at = |lag: i32| -> f32 {
                (100..out.len() - 100)
                    .map(|i| out[i].pcm * out[(i as i32 + lag) as usize].raw)
                    .sum()
            };
            let best = (-90..=90)
                .max_by(|&a, &b| match_at(a).total_cmp(&match_at(b)))
                .unwrap();
            assert!(best.abs() <= 2, "{rate}: off by {best} samples");
        }
    }
}
