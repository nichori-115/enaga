// Smart conference automixer ("Both" / `mix` mode): PC-priority ducking, lagged envelope correlation
// echo rejection, speaker-playback detection, and 120 ms lookahead voice-onset preservation.
use super::resample_denoise::{MicSample, Resampler16k};
use super::{slice_rms, TARGET_SR};
use std::collections::VecDeque;

const MIX_FRAME: usize = 160; // 10 ms at 16 kHz
const SUB_FRAME: usize = 40; // 2.5 ms envelope resolution (4 subframes per 10 ms frame)
const LOOKAHEAD_FRAMES: usize = 12; // 120 ms synchronized pre-roll so word onsets are never clipped
/// Until the bleed is known, assume speakers: this puts the limit at 16 % of the PC audio's peak.
const BLEED_UNKNOWN: f32 = 0.107;
/// Below this, the PC audio is not coming back through the mic.
const BLEED_HEARD: f32 = 0.02;
const ENV_HIST_LEN: usize = 96; // 240 ms of 2.5 ms subframes for fast, accurate echo correlation

#[derive(Clone)]
struct LookaheadFrame {
    sys: [f32; MIX_FRAME],
    mic: [f32; MIX_FRAME],
    raw: [f32; MIX_FRAME],
    sys_active: bool,
    target_mic_gain: f32,
}

const WATCH_FRAMES: usize = 300; // 3 s of 10 ms loudness
const WATCH_LAG: usize = 30; // either stream may arrive up to 300 ms after the other
const WATCH_HITS: u32 = 3;
const WATCH_MATCH: f32 = 0.75;

/// Notices that the user listens on speakers: over seconds, the mic's loudness follows the PC audio.
/// Slow on purpose, because a voice only follows it by chance for a moment.
#[derive(Default)]
struct SpeakerWatch {
    sys: VecDeque<f32>,
    mic: VecDeque<f32>,
    fresh: usize,
    hits: u32,
    lag: i32,
    found: bool,
}

impl SpeakerWatch {
    fn push(&mut self, sys: f32, mic: f32) {
        if self.found {
            return;
        }
        self.sys.push_back(sys);
        self.mic.push_back(mic);
        self.fresh += 1;
        if self.sys.len() <= WATCH_FRAMES {
            return;
        }
        self.sys.pop_front();
        self.mic.pop_front();
        if self.fresh < WATCH_FRAMES / 2 {
            return;
        }
        self.fresh = 0;
        let sys = self.sys.make_contiguous();
        let mic = self.mic.make_contiguous();
        // Quiet PC audio says nothing either way.
        if slice_rms(sys) < 0.01 {
            return;
        }
        let (score, lag) = best_match(sys, mic);
        if score < WATCH_MATCH || slice_rms(mic) < slice_rms(sys) * 0.02 {
            self.hits = self.hits.saturating_sub(1);
            return;
        }
        // The way from the speakers to the mic always takes the same time; chance matches do not.
        self.hits = if self.hits > 0 && (lag - self.lag).abs() <= 2 {
            self.hits + 1
        } else {
            1
        };
        self.lag = lag;
        self.found = self.hits >= WATCH_HITS;
    }
}

/// Highest correlation of two loudness curves and how many frames the second is late (or early).
fn best_match(a: &[f32], b: &[f32]) -> (f32, i32) {
    let mut best = (0.0, 0);
    for lag in 0..=WATCH_LAG {
        for (score, at) in [
            (correlation(&a[..a.len() - lag], &b[lag..]), lag as i32),
            (correlation(&a[lag..], &b[..b.len() - lag]), -(lag as i32)),
        ] {
            if score > best.0 {
                best = (score, at);
            }
        }
    }
    best
}

fn correlation(x: &[f32], y: &[f32]) -> f32 {
    let n = x.len() as f32;
    let (mx, my) = (x.iter().sum::<f32>() / n, y.iter().sum::<f32>() / n);
    let (mut xy, mut xx, mut yy) = (0.0f32, 0.0f32, 0.0f32);
    for (a, b) in x.iter().zip(y) {
        xy += (a - mx) * (b - my);
        xx += (a - mx) * (a - mx);
        yy += (b - my) * (b - my);
    }
    if xx * yy > 0.0 {
        xy / (xx * yy).sqrt()
    } else {
        0.0
    }
}

/// Smart conference automixer for "Both" (`mix`) mode:
/// - Keeps PC audio (remote meeting participants) at 100% priority without attenuation.
/// - Automatically gates out mic background noise, keyboard typing, coughs, and room chatter when the user is silent.
/// - Rejects speaker-to-mic acoustic bleed (echo) via lagged envelope correlation.
/// - Uses a 120 ms synchronized lookahead pre-roll so genuine near-field user speech never loses its first consonant.
/// - Allows intentional user barge-in over PC audio only when strong near-field speech is sustained.
pub struct MeetingMixer {
    speakers: SpeakerWatch,
    sidechain_to_48k: Resampler16k,
    sidechain_rnn: Box<nnnoiseless::DenoiseState<'static>>,
    sidechain_pending: Vec<f32>,
    last_sidechain_vad: f32,

    pending_sys: Vec<f32>,
    pending_mic: Vec<MicSample>,
    lookahead: VecDeque<LookaheadFrame>,

    sys_env_hist: [f32; ENV_HIST_LEN],
    mic_env_hist: [f32; ENV_HIST_LEN],
    hist_idx: usize,
    hist_filled: usize,

    sys_hold: usize,
    mic_hold: usize,
    onset_streak: usize,
    gate_open: bool,

    mic_noise_floor: f32,
    mic_speech_ref: f32,
    current_mic_gain: f32,
    /// How much of the raw mic goes into the raw mix: none over PC audio, whose words its noise would cover.
    raw_share: f32,
    /// How loud the PC audio comes back through the mic (0 with earphones), learned while it plays.
    bleed: f32,
}

impl Default for MeetingMixer {
    fn default() -> Self {
        Self::new()
    }
}

impl MeetingMixer {
    pub fn new() -> Self {
        Self {
            speakers: SpeakerWatch::default(),
            sidechain_to_48k: Resampler16k::with_output(TARGET_SR, 48000),
            sidechain_rnn: nnnoiseless::DenoiseState::new(),
            sidechain_pending: Vec::with_capacity(512),
            last_sidechain_vad: 0.0,
            pending_sys: Vec::with_capacity(MIX_FRAME * 2),
            pending_mic: Vec::with_capacity(MIX_FRAME * 2),
            lookahead: VecDeque::with_capacity(LOOKAHEAD_FRAMES + 2),
            sys_env_hist: [0.0; ENV_HIST_LEN],
            mic_env_hist: [0.0; ENV_HIST_LEN],
            hist_idx: 0,
            hist_filled: 0,
            sys_hold: 0,
            mic_hold: 0,
            onset_streak: 0,
            gate_open: false,
            mic_noise_floor: 0.0012,
            mic_speech_ref: 0.025,
            current_mic_gain: 0.0,
            raw_share: 1.0,
            bleed: BLEED_UNKNOWN,
        }
    }

    /// `out` gets the clean mix. `raw_out` gets the same mix, but with the mic before noise suppression
    /// while the PC is silent.
    pub fn process(
        &mut self,
        sys_samples: &[f32],
        mic_samples: &[MicSample],
        out: &mut Vec<f32>,
        raw_out: &mut Vec<f32>,
    ) {
        let n = sys_samples.len().min(mic_samples.len());
        if n == 0 {
            return;
        }
        self.pending_sys.extend_from_slice(&sys_samples[..n]);
        self.pending_mic.extend_from_slice(&mic_samples[..n]);

        let frames = self.pending_sys.len() / MIX_FRAME;
        if frames == 0 {
            return;
        }
        for f in 0..frames {
            let mut sf = [0.0f32; MIX_FRAME];
            let mut mf = [0.0f32; MIX_FRAME];
            let mut rf = [0.0f32; MIX_FRAME];
            sf.copy_from_slice(&self.pending_sys[f * MIX_FRAME..(f + 1) * MIX_FRAME]);

            let m_slice = &self.pending_mic[f * MIX_FRAME..(f + 1) * MIX_FRAME];
            let gain = m_slice[0].gain;
            let mut vad_sum = 0.0f32;
            let mut vad_cnt = 0usize;
            for (i, ms) in m_slice.iter().enumerate() {
                mf[i] = ms.pcm;
                rf[i] = ms.raw;
                if let Some(v) = ms.vad {
                    vad_sum += v;
                    vad_cnt += 1;
                }
            }
            let vad = if vad_cnt > 0 {
                vad_sum / (vad_cnt as f32)
            } else {
                self.compute_sidechain_vad(&mf)
            };

            self.speakers.push(frame_rms(&sf), frame_rms(&mf) / gain);
            self.step_frame(sf, mf, rf, vad, out, raw_out);
        }
        let consumed = frames * MIX_FRAME;
        self.pending_sys.drain(..consumed);
        self.pending_mic.drain(..consumed);
    }

    /// The PC audio is clearly coming back through the mic: the user listens on speakers.
    pub fn hears_speakers(&self) -> bool {
        self.speakers.found
    }

    /// Drains any buffered lookahead and partial-frame tail on capture stop.
    pub fn flush(&mut self, out: &mut Vec<f32>, raw_out: &mut Vec<f32>) {
        if !self.pending_sys.is_empty() {
            let rem = self.pending_sys.len();
            let mut sf = [0.0f32; MIX_FRAME];
            let mut mf = [0.0f32; MIX_FRAME];
            let mut rf = [0.0f32; MIX_FRAME];
            sf[..rem].copy_from_slice(&self.pending_sys);
            let mut vad_sum = 0.0f32;
            let mut vad_cnt = 0usize;
            for (i, ms) in self.pending_mic.iter().take(rem).enumerate() {
                mf[i] = ms.pcm;
                rf[i] = ms.raw;
                if let Some(v) = ms.vad {
                    vad_sum += v;
                    vad_cnt += 1;
                }
            }
            let vad = if vad_cnt > 0 {
                vad_sum / (vad_cnt as f32)
            } else {
                self.compute_sidechain_vad(&mf)
            };
            self.pending_sys.clear();
            self.pending_mic.clear();

            // Push padded frame to update state, then trim trailing padding at the very end
            let before_len = out.len() + self.lookahead.len() * MIX_FRAME;
            let raw_before_len = raw_out.len() + self.lookahead.len() * MIX_FRAME;
            self.step_frame(sf, mf, rf, vad, out, raw_out);
            while let Some(lf) = self.lookahead.pop_front() {
                self.mix_lookahead_frame(&lf, out, raw_out);
            }
            out.truncate(before_len + rem);
            raw_out.truncate(raw_before_len + rem);
            return;
        }

        while let Some(lf) = self.lookahead.pop_front() {
            self.mix_lookahead_frame(&lf, out, raw_out);
        }
    }

    fn compute_sidechain_vad(&mut self, mic_16k: &[f32; MIX_FRAME]) -> f32 {
        const FRAME_48K: usize = nnnoiseless::DenoiseState::FRAME_SIZE;
        let from = self.sidechain_pending.len();
        self.sidechain_to_48k
            .process_mono(mic_16k, &mut self.sidechain_pending);
        for v in &mut self.sidechain_pending[from..] {
            *v *= 32768.0;
        }
        let mut scratch = [0.0f32; FRAME_48K];
        while self.sidechain_pending.len() >= FRAME_48K {
            let input = &self.sidechain_pending[..FRAME_48K];
            self.last_sidechain_vad = self.sidechain_rnn.process_frame(&mut scratch, input);
            self.sidechain_pending.drain(..FRAME_48K);
        }
        self.last_sidechain_vad
    }

    fn step_frame(
        &mut self,
        sys: [f32; MIX_FRAME],
        mic: [f32; MIX_FRAME],
        raw: [f32; MIX_FRAME],
        vad_prob: f32,
        out: &mut Vec<f32>,
        raw_out: &mut Vec<f32>,
    ) {
        let sys_rms = frame_rms(&sys);
        let mic_rms = frame_rms(&mic);

        // Record 2.5 ms subframe envelopes (4 points per 10 ms frame) for high-resolution echo detection
        for sub in 0..4 {
            let s_sub = slice_rms(&sys[sub * SUB_FRAME..(sub + 1) * SUB_FRAME]);
            let m_sub = slice_rms(&mic[sub * SUB_FRAME..(sub + 1) * SUB_FRAME]);
            self.sys_env_hist[self.hist_idx] = s_sub;
            self.mic_env_hist[self.hist_idx] = m_sub;
            self.hist_idx = (self.hist_idx + 1) % ENV_HIST_LEN;
            self.hist_filled = (self.hist_filled + 1).min(ENV_HIST_LEN);
        }

        let was_sys_active = self.sys_hold > 0;
        if sys_rms >= 0.0025 {
            self.sys_hold = 25; // 250 ms hold across syllable gaps & room decay
        } else if self.sys_hold > 0 {
            self.sys_hold -= 1;
        }
        let sys_active = self.sys_hold > 0;

        if sys_active && !was_sys_active && !self.gate_open {
            self.onset_streak = 0;
        }

        // Update adaptive mic noise floor & user's personal near-field speech reference during quiet PC moments
        if !sys_active {
            if vad_prob < 0.25 {
                let alpha = if mic_rms < self.mic_noise_floor {
                    0.08
                } else {
                    0.005
                };
                self.mic_noise_floor =
                    (self.mic_noise_floor * (1.0 - alpha) + mic_rms * alpha).clamp(0.0004, 0.015);
            } else if vad_prob >= 0.78 && mic_rms > self.mic_noise_floor * 4.0 {
                self.mic_speech_ref =
                    (self.mic_speech_ref * 0.96 + mic_rms * 0.04).clamp(0.008, 0.18);
            }
        }

        let was_open = self.gate_open;

        if !sys_active {
            // Remote side is silent: open cleanly on user's speech, mute background noise otherwise
            let is_onset = vad_prob >= 0.50 && mic_rms >= (self.mic_noise_floor * 2.8).max(0.0020);
            let is_sustain =
                vad_prob >= 0.32 && mic_rms >= (self.mic_noise_floor * 1.8).max(0.0012);

            if is_onset {
                self.onset_streak += 1;
                if self.onset_streak >= 2 || self.gate_open {
                    self.gate_open = true;
                    self.mic_hold = 28; // 280 ms tail hold
                }
            } else if self.gate_open && is_sustain {
                self.mic_hold = self.mic_hold.max(20);
            } else {
                self.onset_streak = 0;
                if self.mic_hold > 0 {
                    self.mic_hold -= 1;
                }
                if self.mic_hold == 0 {
                    self.gate_open = false;
                }
            }
        } else {
            // Remote PC audio is active -> PC-PRIORITY MODE!
            // Reject background chatter, typing, coughs, and speaker-to-mic bleed.
            let peak = self.recent_sys_peak();
            let follows = self.is_echo();
            if peak >= 0.01 {
                let ratio = mic_rms / peak;
                if follows {
                    self.bleed += (ratio - self.bleed).max(0.0) * 0.004;
                } else if vad_prob < 0.3 {
                    self.bleed += (ratio - self.bleed).min(0.0) * 0.03;
                }
            }
            // A voice moves like the PC audio by chance now and then, so that alone proves nothing:
            // with earphones, where no PC audio has been coming back, it is the user.
            let echo = follows && self.bleed >= BLEED_HEARD;
            let limit = (peak * (self.bleed * 1.5).clamp(0.02, 0.3))
                .max(self.mic_noise_floor * 4.0)
                .max(0.004);

            let strong_barge_in = !echo
                && vad_prob >= 0.82
                && mic_rms >= limit
                && mic_rms >= self.mic_speech_ref * 0.3;

            // Once the user is talking, keep whole words: soft syllables and one frame that happens
            // to move like the PC audio must not cut them.
            let still_talking =
                self.gate_open && !echo && vad_prob >= 0.4 && mic_rms >= limit * 0.4;

            if strong_barge_in {
                self.onset_streak += 1;
                if self.onset_streak >= 4 || self.gate_open {
                    self.gate_open = true;
                    self.mic_hold = 30;
                }
            } else if still_talking {
                self.mic_hold = self.mic_hold.max(25);
            } else {
                self.onset_streak = 0;
                if self.mic_hold > 0 {
                    self.mic_hold -= 1;
                }
                if self.mic_hold == 0 {
                    self.gate_open = false;
                }
            }
        }

        let target_mic_gain = if !self.gate_open {
            0.0
        } else if sys_active {
            0.68 // PC audio stays at 1.0 (primary); intentional user speech blends in clearly underneath
        } else {
            1.0
        };

        // Retroactively ramp open the 120 ms lookahead pre-roll so the initial consonant is preserved
        if self.gate_open && !was_open {
            let n_la = self.lookahead.len();
            for (idx, lf) in self.lookahead.iter_mut().enumerate() {
                let ramp = ((idx + 1) as f32) / ((n_la + 1) as f32);
                lf.target_mic_gain = lf.target_mic_gain.max(target_mic_gain * ramp);
            }
        }

        self.lookahead.push_back(LookaheadFrame {
            sys,
            mic,
            raw,
            sys_active,
            target_mic_gain,
        });

        while self.lookahead.len() > LOOKAHEAD_FRAMES {
            let lf = self.lookahead.pop_front().unwrap();
            self.mix_lookahead_frame(&lf, out, raw_out);
        }
    }

    /// Loudest PC audio of the last 100 ms.
    fn recent_sys_peak(&self) -> f32 {
        (0..self.hist_filled.min(40))
            .map(|k| self.sys_env_hist[(self.hist_idx + ENV_HIST_LEN - 1 - k) % ENV_HIST_LEN])
            .fold(0.0, f32::max)
    }

    /// Does the mic's loudness follow the PC audio, as sound from the speakers does?
    fn is_echo(&self) -> bool {
        // Lagged 2.5 ms centered-envelope (Pearson) correlation across 0..=90 ms (0..=36 subframes).
        // Wait until at least 80 ms (32 subframes) of history exists before permitting any barge-in over PC audio,
        // so delayed speaker bleed (typically 20–70 ms) can always be tested against the PC audio that caused it.
        if self.hist_filled < 32 {
            return true;
        }
        let corr_win = (self.hist_filled / 2).clamp(16, 48); // 40–120 ms correlation window
        let max_lag = (self.hist_filled - corr_win).min(36); // up to 90 ms acoustic + buffer delay

        for lag in 0..=max_lag {
            let mut mean_m = 0.0f32;
            let mut mean_s = 0.0f32;
            for k in 0..corr_win {
                let mi = (self.hist_idx + ENV_HIST_LEN - 1 - k) % ENV_HIST_LEN;
                let si = (self.hist_idx + ENV_HIST_LEN - 1 - k - lag) % ENV_HIST_LEN;
                mean_m += self.mic_env_hist[mi];
                mean_s += self.sys_env_hist[si];
            }
            mean_m /= corr_win as f32;
            mean_s /= corr_win as f32;
            if mean_s < 0.002 {
                continue;
            }

            let mut cov = 0.0f32;
            let mut var_m = 0.0f32;
            let mut var_s = 0.0f32;
            for k in 0..corr_win {
                let mi = (self.hist_idx + ENV_HIST_LEN - 1 - k) % ENV_HIST_LEN;
                let si = (self.hist_idx + ENV_HIST_LEN - 1 - k - lag) % ENV_HIST_LEN;
                let dm = self.mic_env_hist[mi] - mean_m;
                let ds = self.sys_env_hist[si] - mean_s;
                cov += dm * ds;
                var_m += dm * dm;
                var_s += ds * ds;
            }

            let std_m = (var_m / corr_win as f32).sqrt();
            let std_s = (var_s / corr_win as f32).sqrt();
            // Require real envelope modulation (not two flat constant-amplitude tones)
            if std_m < mean_m * 0.08 || std_s < mean_s * 0.08 {
                continue;
            }

            let pearson = cov / (var_m * var_s).sqrt();
            if pearson >= 0.74 && mean_m <= mean_s * 0.95 {
                return true;
            }
        }
        false
    }

    fn mix_lookahead_frame(
        &mut self,
        lf: &LookaheadFrame,
        out: &mut Vec<f32>,
        raw_out: &mut Vec<f32>,
    ) {
        // Smooth per-frame gain transition: fast attack (~15 ms), gentle release (~40 ms) -> zero clicks
        let coeff = if lf.target_mic_gain > self.current_mic_gain {
            0.55
        } else {
            0.25
        };
        let next_gain =
            self.current_mic_gain + (lf.target_mic_gain - self.current_mic_gain) * coeff;
        let next_gain = if next_gain < 0.001 && lf.target_mic_gain == 0.0 {
            0.0
        } else {
            next_gain
        };

        let start_g = self.current_mic_gain;
        let step_g = (next_gain - start_g) / (MIX_FRAME as f32);
        let share = self.raw_share;
        let next_share = if lf.sys_active {
            (share - 0.5).max(0.0)
        } else {
            (share + 0.25).min(1.0)
        };
        for i in 0..MIX_FRAME {
            let g = start_g + step_g * ((i + 1) as f32);
            out.push(soft_limit(lf.sys[i] + lf.mic[i] * g));
            let w = share + (next_share - share) * ((i + 1) as f32) / (MIX_FRAME as f32);
            raw_out.push(soft_limit(
                lf.sys[i] + (lf.mic[i] + (lf.raw[i] - lf.mic[i]) * w) * g,
            ));
        }
        self.current_mic_gain = next_gain;
        self.raw_share = next_share;
    }
}

#[inline]
fn frame_rms(f: &[f32; MIX_FRAME]) -> f32 {
    slice_rms(f)
}

/// Linear up to ±0.90 (so solo PC audio is 100% bit-transparent at normal levels), soft-knee above ±0.90.
#[inline]
fn soft_limit(x: f32) -> f32 {
    let ax = x.abs();
    if ax <= 0.90 {
        x
    } else {
        let excess = (ax - 0.90) / 0.10;
        let compressed = 0.90 + 0.10 * (excess / (1.0 + excess));
        compressed.copysign(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone_wave(samples: usize, freq_hz: f32, amp: f32) -> Vec<f32> {
        (0..samples)
            .map(|i| (2.0 * std::f32::consts::PI * freq_hz * (i as f32) / 16000.0).sin() * amp)
            .collect()
    }

    #[test]
    fn meeting_mixer_mutes_mic_noise_and_typing_during_silence() {
        let mut mixer = MeetingMixer::new();
        let total = 16000; // 1.0 s
        let sys = vec![0.0f32; total];
        // Continuous ambient background + single-frame loud keyboard clicks every 200 ms
        let mut mic: Vec<MicSample> = (0..total)
            .map(|i| MicSample {
                pcm: ((i as f32) * 0.37).sin() * 0.004,
                vad: Some(0.12),
                gain: 1.0,
                raw: 0.0,
            })
            .collect();
        for click_frame in [10usize, 30, 50, 70] {
            for s in &mut mic[click_frame * MIX_FRAME..(click_frame + 1) * MIX_FRAME] {
                s.pcm = 0.08;
                s.vad = Some(0.85); // Even a brief transient spike < 20 ms must not open the gate
            }
        }
        let mut out = Vec::new();
        mixer.process(&sys, &mic, &mut out, &mut Vec::new());
        mixer.flush(&mut out, &mut Vec::new());
        assert_eq!(out.len(), total);
        assert!(
            out.iter().all(|&v| v == 0.0),
            "expected complete silence when user is not speaking"
        );
    }

    #[test]
    fn meeting_mixer_prioritizes_pc_audio_and_cuts_ambient_chatter_and_coughs() {
        let mut mixer = MeetingMixer::new();
        let total = 16000; // 1.0 s
                           // Modulated speech-like remote PC audio
        let sys: Vec<f32> = (0..total)
            .map(|i| {
                let env =
                    0.5 + 0.5 * (2.0 * std::f32::consts::PI * 3.5 * (i as f32) / 16000.0).sin();
                (2.0 * std::f32::consts::PI * 220.0 * (i as f32) / 16000.0).sin() * 0.12 * env
            })
            .collect();

        // Background colleague voice (moderate VAD=0.72, low-moderate level) + 30ms cough burst
        let mut mic: Vec<MicSample> = (0..total)
            .map(|i| MicSample {
                pcm: (2.0 * std::f32::consts::PI * 330.0 * (i as f32) / 16000.0).sin() * 0.008,
                vad: Some(0.72),
                gain: 1.0,
                raw: 0.0,
            })
            .collect();
        // 30 ms (3 frames) loud cough during remote speech -> shorter than 4-frame barge-in requirement
        for f in 40..43 {
            for s in &mut mic[f * MIX_FRAME..(f + 1) * MIX_FRAME] {
                s.pcm = 0.09;
                s.vad = Some(0.90);
            }
        }

        let mut out = Vec::new();
        mixer.process(&sys, &mic, &mut out, &mut Vec::new());
        mixer.flush(&mut out, &mut Vec::new());
        assert_eq!(out.len(), total);
        for (i, (&got, &expected)) in out.iter().zip(sys.iter()).enumerate() {
            assert!(
                (got - expected).abs() < 1e-6,
                "PC audio should pass through untouched with 0% mic bleed at sample {i}: got {got}, expected {expected}"
            );
        }
    }

    #[test]
    fn meeting_mixer_rejects_speaker_to_mic_echo_bleed() {
        let mut mixer = MeetingMixer::new();
        let total = 16000 * 2; // 2.0 s
                               // Rhythmic syllable envelope on remote PC audio (4 Hz modulation)
        let sys: Vec<f32> = (0..total)
            .map(|i| {
                let env = (2.0 * std::f32::consts::PI * 4.0 * (i as f32) / 16000.0)
                    .sin()
                    .max(0.0);
                (2.0 * std::f32::consts::PI * 240.0 * (i as f32) / 16000.0).sin()
                    * (0.01 + 0.16 * env)
            })
            .collect();

        // Speaker bleed into laptop mic: delayed by 40 ms (640 samples), attenuated to 35%, high speech VAD!
        let delay = 640usize;
        let mic: Vec<MicSample> = (0..total)
            .map(|i| {
                let bled = if i >= delay {
                    sys[i - delay] * 0.35
                } else {
                    0.0
                };
                MicSample {
                    pcm: bled,
                    vad: Some(if bled.abs() > 0.005 { 0.92 } else { 0.1 }),
                    gain: 1.0,
                    raw: 0.0,
                }
            })
            .collect();

        let mut out = Vec::new();
        mixer.process(&sys, &mic, &mut out, &mut Vec::new());
        mixer.flush(&mut out, &mut Vec::new());
        // After initial history warm-up (~300 ms), echo bleed must stay completely rejected
        for i in 6400..total {
            assert!(
                (out[i] - sys[i]).abs() < 1e-5,
                "speaker echo bleed should be gated out at sample {i}: out={}, sys={}",
                out[i],
                sys[i]
            );
        }
    }

    #[test]
    fn meeting_mixer_preserves_speech_onset_via_lookahead_when_user_speaks_alone() {
        let mut mixer = MeetingMixer::new();
        let total = 16000; // 1.0 s
        let sys = vec![0.0f32; total];
        let voice = tone_wave(total, 200.0, 0.06);

        // Silence 0..300ms, soft unvoiced consonant onset 300..340ms (low VAD), voiced vowel 340..700ms (high VAD), silence 700..1000ms
        let mic: Vec<MicSample> = (0..total)
            .map(|i| {
                let ms = (i * 1000) / 16000;
                if (300..340).contains(&ms) {
                    MicSample {
                        pcm: voice[i] * 0.35,
                        vad: Some(0.20),
                        gain: 1.0,
                        raw: 0.0,
                    }
                } else if (340..700).contains(&ms) {
                    MicSample {
                        pcm: voice[i],
                        vad: Some(0.92),
                        gain: 1.0,
                        raw: 0.0,
                    }
                } else {
                    MicSample {
                        pcm: 0.0005,
                        vad: Some(0.05),
                        gain: 1.0,
                        raw: 0.0,
                    }
                }
            })
            .collect();

        let mut out = Vec::new();
        mixer.process(&sys, &mic, &mut out, &mut Vec::new());
        mixer.flush(&mut out, &mut Vec::new());

        // Lookahead pre-roll (120 ms) must open retroactively before 340 ms so the 300..340 ms consonant is audible!
        let onset_slice = &out[4800..5440]; // 300..340 ms
        let onset_peak = onset_slice.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
        assert!(
            onset_peak > 0.005,
            "120ms pre-roll should preserve unvoiced onset before VAD trigger, got peak {onset_peak}"
        );

        // Steady vowel (450..650 ms) passes at full ~1.0 gain
        let mid_diff = (out[8000] - voice[8000]).abs();
        assert!(
            mid_diff < 1e-3,
            "solo speech should pass cleanly at unity gain"
        );
    }

    #[test]
    fn meeting_mixer_allows_strong_nearfield_barge_in() {
        let mut mixer = MeetingMixer::new();
        let total = 16000; // 1.0 s
                           // Steady 200 Hz PC tone
        let sys = tone_wave(total, 200.0, 0.08);
        // Strong uncorrelated near-field user speech at 430 Hz from 300..800 ms
        let user_voice = tone_wave(total, 430.0, 0.07);
        let mic: Vec<MicSample> = (0..total)
            .map(|i| {
                let ms = (i * 1000) / 16000;
                if (300..800).contains(&ms) {
                    MicSample {
                        pcm: user_voice[i],
                        vad: Some(0.95),
                        gain: 1.0,
                        raw: 0.0,
                    }
                } else {
                    MicSample {
                        pcm: 0.0,
                        vad: Some(0.0),
                        gain: 1.0,
                        raw: 0.0,
                    }
                }
            })
            .collect();

        let mut out = Vec::new();
        mixer.process(&sys, &mic, &mut out, &mut Vec::new());
        mixer.flush(&mut out, &mut Vec::new());

        // During 500..700 ms, output must differ from pure `sys` because genuine user barge-in is mixed in
        let diff_rms = ((8000..11200)
            .map(|i| (out[i] - sys[i]).powi(2))
            .sum::<f32>()
            / 3200.0)
            .sqrt();
        assert!(
            diff_rms > 0.02,
            "genuine sustained near-field speech should blend in, diff_rms={diff_rms}"
        );
    }

    #[test]
    fn meeting_mixer_keeps_soft_words_whole_over_pc_audio_with_earphones() {
        let total = 16000 * 6;
        let sys: Vec<f32> = tone_wave(total, 220.0, 0.12)
            .iter()
            .enumerate()
            .map(|(i, v)| v * (0.55 + 0.45 * (i as f32 * 0.00137).sin()))
            .collect();
        // Nothing of the PC audio reaches the mic; a soft voice from 4 s, unsure in every other 50 ms.
        let voice = tone_wave(total, 430.0, 0.018);
        let mic: Vec<MicSample> = (0..total)
            .map(|i| match i {
                0..64000 => MicSample {
                    pcm: 0.0002,
                    vad: Some(0.05),
                    gain: 1.0,
                    raw: 0.0,
                },
                _ if i / 800 % 2 == 0 => MicSample {
                    pcm: voice[i],
                    vad: Some(0.95),
                    gain: 1.0,
                    raw: 0.0,
                },
                _ => MicSample {
                    pcm: voice[i] * 0.5,
                    vad: Some(0.5),
                    gain: 1.0,
                    raw: 0.0,
                },
            })
            .collect();
        let mut out = Vec::new();
        let mut mixer = MeetingMixer::new();
        mixer.process(&sys, &mic, &mut out, &mut Vec::new());
        mixer.flush(&mut out, &mut Vec::new());
        for f in 410..590 {
            let added: Vec<f32> = (f * 160..(f + 1) * 160).map(|i| out[i] - sys[i]).collect();
            assert!(slice_rms(&added) > 0.003, "cut off at {} ms", f * 10);
        }
    }

    #[test]
    fn speakers_are_noticed_only_when_the_mic_follows_the_pc_audio() {
        // Loudness of 20 s of speech, a new syllable every 120 ms.
        let speech = |seed: u32| -> Vec<f32> {
            let mut r = seed;
            (0..2000)
                .scan(0.0, |level, f| {
                    if f % 12 == 0 {
                        r = r.wrapping_mul(1664525).wrapping_add(1013904223);
                        *level = 0.12 * (r >> 16) as f32 / 65535.0;
                    }
                    Some(*level)
                })
                .collect()
        };
        let pc = speech(7);
        let watch = |mic: &dyn Fn(usize) -> f32| {
            let mut w = SpeakerWatch::default();
            pc.iter().enumerate().for_each(|(f, &s)| w.push(s, mic(f)));
            w.found
        };
        assert!(watch(&|f| if f < 7 { 0.0 } else { pc[f - 7] * 0.15 }));
        let own = speech(99);
        assert!(!watch(&|f| own[f] * 0.5), "someone else talking");
        assert!(!watch(&|_| 0.0005), "silent user with earphones");
    }

    #[test]
    fn meeting_mixer_gates_the_raw_mic_like_the_clean_one() {
        // The PC is heard in the first 0.2 s and the last 0.5 s, the user from 0.5 s on.
        let mut sys = tone_wave(24000, 200.0, 0.05);
        sys[3200..16000].fill(0.0);
        let quiet = |i: usize| i < 8000;
        let mic: Vec<MicSample> = tone_wave(24000, 430.0, 0.06)
            .iter()
            .enumerate()
            .map(|(i, &v)| match quiet(i) {
                true => MicSample {
                    pcm: 0.0002,
                    raw: 0.03,
                    vad: Some(0.05),
                    gain: 1.0,
                },
                false => MicSample {
                    pcm: v,
                    raw: v + 0.01,
                    vad: Some(0.95),
                    gain: 1.0,
                },
            })
            .collect();
        let (mut out, mut raw) = (Vec::new(), Vec::new());
        let mut mixer = MeetingMixer::new();
        for (s, m) in sys.chunks(700).zip(mic.chunks(700)) {
            mixer.process(s, m, &mut out, &mut raw);
        }
        mixer.flush(&mut out, &mut raw);
        assert_eq!((out.len(), raw.len()), (24000, 24000));
        assert_eq!(
            out[..5000],
            raw[..5000],
            "room noise must not reach the captions while the gate is closed"
        );
        assert!(
            (raw[14000] - out[14000]).abs() > 0.004,
            "the captions must get the raw voice"
        );
        assert_eq!(
            out[16800..],
            raw[16800..],
            "the mic's noise must not cover the PC audio"
        );
    }
}
