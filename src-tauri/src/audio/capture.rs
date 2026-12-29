// Active audio capture session management, cpal microphone / Windows WASAPI loopback streams,
// and the real-time pump/flusher thread.
#[cfg(target_os = "macos")]
use super::macos_sck;
use super::mixer::MeetingMixer;
use super::resample_denoise::{MicDenoiser, MicSample, Resampler16k};
use super::{CaptureErrorPayload, MicDeviceInfo, CHUNK_SAMPLES, TARGET_SR};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn list_mics() -> Vec<MicDeviceInfo> {
    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dev in devices {
        if let Ok(name) = dev.name() {
            if !name.is_empty() && name != "default" {
                out.push(MicDeviceInfo {
                    device_id: name.clone(),
                    label: name,
                });
            }
        }
    }
    out
}

struct SendStream(#[allow(dead_code)] Stream);
// Safety: we only hold `cpal::Stream` to keep it alive and drop it on a dedicated control mutex when stopping.
unsafe impl Send for SendStream {}

struct ActiveSession {
    stopped: Arc<AtomicBool>,
    flusher: Option<std::thread::JoinHandle<()>>,
    _mic_stream: Option<SendStream>,
    #[cfg(target_os = "windows")]
    _sys_stream: Option<SendStream>,
    #[cfg(target_os = "macos")]
    _sck_stream: Option<macos_sck::SckStream>,
}

impl ActiveSession {
    fn stop(mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        drop(self._mic_stream.take());
        #[cfg(target_os = "windows")]
        drop(self._sys_stream.take());
        #[cfg(target_os = "macos")]
        drop(self._sck_stream.take());
        if let Some(h) = self.flusher.take() {
            let _ = h.join();
        }
    }
}

#[derive(Clone, Default)]
pub struct AudioCaptureManager {
    active: Arc<Mutex<Option<ActiveSession>>>,
    /// Serializes start(), which may wait on a permission prompt.
    starting: Arc<Mutex<()>>,
}

type PcmCallback = Arc<dyn Fn(&[f32], &[f32]) + Send + Sync>;
type EventCallback = Arc<dyn Fn() + Send + Sync>;

impl AudioCaptureManager {
    pub fn stop(&self) {
        let prev = self.active.lock().unwrap().take();
        if let Some(sess) = prev {
            sess.stop();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &self,
        source: &str,
        mic_device_id: &str,
        mic_noise_suppression: bool,
        mic_auto_gain: bool,
        // The clean sound, and the same moment before noise suppression (empty when there is no difference).
        on_pcm: PcmCallback,
        on_ended: EventCallback,
        on_speakers: EventCallback,
    ) -> Result<(), CaptureErrorPayload> {
        let _starting = self.starting.lock().unwrap();
        self.stop();

        #[cfg(target_os = "macos")]
        if (source == "mic" || source == "mix") && !macos_sck::request_mic_access() {
            return Err(CaptureErrorPayload::new(
                "permission",
                "mic",
                "MIC_PERMISSION_DENIED",
            ));
        }

        let stopped = Arc::new(AtomicBool::new(false));
        let ended_once = Arc::new(AtomicBool::new(false));
        let notify_ended = {
            let stopped = stopped.clone();
            let ended_once = ended_once.clone();
            let on_ended = on_ended.clone();
            Arc::new(move || {
                if !stopped.load(Ordering::SeqCst) && !ended_once.swap(true, Ordering::SeqCst) {
                    on_ended();
                }
            })
        };

        let want_mic = source == "mic" || source == "mix";
        let want_sys = source == "system" || source == "mix";
        let is_mix = source == "mix";
        let has_raw = want_mic && mic_noise_suppression;

        let mic_buf: Arc<Mutex<VecDeque<MicSample>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(8192)));
        let sys_buf: Arc<Mutex<VecDeque<f32>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(8192)));

        let mic_stream = if want_mic {
            let buf = mic_buf.clone();
            let err_end = notify_ended.clone();
            Some(build_mic_stream(
                mic_device_id,
                mic_noise_suppression,
                mic_auto_gain,
                buf,
                err_end,
            )?)
        } else {
            None
        };

        #[cfg(target_os = "windows")]
        let sys_stream = if want_sys {
            let buf = sys_buf.clone();
            let err_end = notify_ended.clone();
            match build_windows_loopback_stream(buf, err_end) {
                Ok(s) => Some(s),
                Err(e) => {
                    drop(mic_stream);
                    return Err(e);
                }
            }
        } else {
            None
        };

        #[cfg(target_os = "macos")]
        let sck_stream = if want_sys {
            let buf = sys_buf.clone();
            let resampler = Mutex::new(Resampler16k::new(48000));
            let err_end = notify_ended.clone();
            match macos_sck::SckStream::start(
                move |mono, sr| {
                    let mut tmp = Vec::new();
                    {
                        let mut rs = resampler.lock().unwrap();
                        rs.set_rate(sr);
                        rs.process_mono(mono, &mut tmp);
                    }
                    if !tmp.is_empty() {
                        let mut q = buf.lock().unwrap();
                        q.extend(tmp);
                        if q.len() > TARGET_SR as usize * 5 {
                            let excess = q.len() - TARGET_SR as usize * 5;
                            q.drain(..excess);
                        }
                    }
                },
                move |_err| {
                    err_end();
                },
            ) {
                Ok(s) => Some(s),
                Err(e) => {
                    drop(mic_stream);
                    return Err(e);
                }
            }
        } else {
            None
        };

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        if want_sys {
            drop(mic_stream);
            return Err(CaptureErrorPayload::new(
                "unsupported",
                "system",
                "この OS ではシステム音声のネイティブ取得に対応していません。",
            ));
        }

        // Dedicated Pump / Mixer thread: delivers steady ~32-64ms chunks of 16 kHz mono PCM,
        // prevents silence on system loopback from stalling microphone audio in mix mode,
        // and runs the PC-priority MeetingMixer in "Both" (`mix`) mode.
        let stop_flag = stopped.clone();
        let flusher = std::thread::Builder::new()
            .name("enaga-audio-pump".to_string())
            .spawn(move || {
                let mut out_chunk = Vec::with_capacity(CHUNK_SAMPLES * 2);
                let mut raw_chunk = Vec::with_capacity(CHUNK_SAMPLES * 2);
                let send =
                    |clean: &[f32], raw: &[f32]| on_pcm(clean, if has_raw { raw } else { &[] });
                let mut mix_sys_in = Vec::with_capacity(CHUNK_SAMPLES * 2);
                let mut mix_mic_in = Vec::with_capacity(CHUNK_SAMPLES * 2);
                let mut mixer = MeetingMixer::new();
                let mut told_speakers = false;
                let mut last_sys_arrival = Instant::now();
                let mut sys_idle_clock: Option<Instant> = None;
                let mut last_mic_arrival = Instant::now();

                while !stop_flag.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(25));
                    out_chunk.clear();
                    raw_chunk.clear();

                    if is_mix {
                        mix_sys_in.clear();
                        mix_mic_in.clear();
                        {
                            let mut mq = mic_buf.lock().unwrap();
                            let mut sq = sys_buf.lock().unwrap();
                            if !mq.is_empty() {
                                last_mic_arrival = Instant::now();
                            }
                            if !sq.is_empty() {
                                last_sys_arrival = Instant::now();
                            }

                            // When one stream is silent (e.g. WASAPI/SCK produces no callbacks while nothing plays),
                            // drain the active stream padded with zeros on the idle side so captions never stall.
                            let sys_stalled = sq.is_empty()
                                && (mq.len() >= CHUNK_SAMPLES
                                    || last_sys_arrival.elapsed() >= Duration::from_millis(45));
                            let mic_stalled = mq.is_empty()
                                && (sq.len() >= CHUNK_SAMPLES
                                    || last_mic_arrival.elapsed() >= Duration::from_millis(45));

                            let n = if !mq.is_empty() && !sq.is_empty() {
                                mq.len().min(sq.len()).min(CHUNK_SAMPLES * 2)
                            } else if sys_stalled {
                                mq.len().min(CHUNK_SAMPLES * 2)
                            } else if mic_stalled {
                                sq.len().min(CHUNK_SAMPLES * 2)
                            } else {
                                0
                            };

                            for _ in 0..n {
                                let m = mq.pop_front().unwrap_or(MicSample {
                                    pcm: 0.0,
                                    raw: 0.0,
                                    vad: Some(0.0),
                                    gain: 1.0,
                                });
                                let s = sq.pop_front().unwrap_or(0.0);
                                mix_mic_in.push(m);
                                mix_sys_in.push(s);
                            }
                        }
                        if !mix_sys_in.is_empty() {
                            mixer.process(&mix_sys_in, &mix_mic_in, &mut out_chunk, &mut raw_chunk);
                        }
                        if !told_speakers && mixer.hears_speakers() {
                            told_speakers = true;
                            on_speakers();
                        }
                    } else if want_mic {
                        let mut mq = mic_buf.lock().unwrap();
                        let n = mq.len().min(CHUNK_SAMPLES * 2);
                        for s in mq.drain(..n) {
                            out_chunk.push(s.pcm);
                            raw_chunk.push(s.raw);
                        }
                    } else if want_sys {
                        let mut sq = sys_buf.lock().unwrap();
                        drain_or_pad_system_stream(
                            &mut sq,
                            Instant::now(),
                            &mut last_sys_arrival,
                            &mut sys_idle_clock,
                            &mut out_chunk,
                        );
                    }

                    if !out_chunk.is_empty() {
                        send(&out_chunk, &raw_chunk);
                    }
                }

                // Final flush on stop
                out_chunk.clear();
                raw_chunk.clear();
                if is_mix {
                    mix_sys_in.clear();
                    mix_mic_in.clear();
                    {
                        let mut mq = mic_buf.lock().unwrap();
                        let mut sq = sys_buf.lock().unwrap();
                        let n = mq.len().max(sq.len());
                        for _ in 0..n {
                            let m = mq.pop_front().unwrap_or(MicSample {
                                pcm: 0.0,
                                raw: 0.0,
                                vad: Some(0.0),
                                gain: 1.0,
                            });
                            let s = sq.pop_front().unwrap_or(0.0);
                            mix_mic_in.push(m);
                            mix_sys_in.push(s);
                        }
                    }
                    if !mix_sys_in.is_empty() {
                        mixer.process(&mix_sys_in, &mix_mic_in, &mut out_chunk, &mut raw_chunk);
                    }
                    mixer.flush(&mut out_chunk, &mut raw_chunk);
                } else if want_mic {
                    for s in mic_buf.lock().unwrap().drain(..) {
                        out_chunk.push(s.pcm);
                        raw_chunk.push(s.raw);
                    }
                } else if want_sys {
                    out_chunk.extend(sys_buf.lock().unwrap().drain(..));
                }
                if !out_chunk.is_empty() {
                    send(&out_chunk, &raw_chunk);
                }
            })
            .map_err(|e| CaptureErrorPayload::new("unknown", "mic", e.to_string()))?;

        *self.active.lock().unwrap() = Some(ActiveSession {
            stopped,
            flusher: Some(flusher),
            _mic_stream: mic_stream,
            #[cfg(target_os = "windows")]
            _sys_stream: sys_stream,
            #[cfg(target_os = "macos")]
            _sck_stream: sck_stream,
        });

        Ok(())
    }
}

fn build_mic_stream(
    mic_device_id: &str,
    noise_suppression: bool,
    auto_gain: bool,
    dest_buf: Arc<Mutex<VecDeque<MicSample>>>,
    on_err_end: Arc<dyn Fn() + Send + Sync>,
) -> Result<SendStream, CaptureErrorPayload> {
    let host = cpal::default_host();
    let device = if mic_device_id.is_empty() {
        host.default_input_device()
            .ok_or_else(|| CaptureErrorPayload::new("no-audio", "mic", "マイクが見つかりません"))?
    } else {
        let mut matched = None;
        if let Ok(devs) = host.input_devices() {
            for d in devs {
                if d.name().ok().as_deref() == Some(mic_device_id) {
                    matched = Some(d);
                    break;
                }
            }
        }
        matched.ok_or_else(|| {
            CaptureErrorPayload::new("overconstrained", "mic", "選択されたマイクが見つかりません")
        })?
    };

    let supported = device
        .default_input_config()
        .map_err(|e| classify_cpal_err(&e.to_string(), "mic"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let denoiser = (noise_suppression || auto_gain)
        .then(|| MicDenoiser::with(config.sample_rate.0, noise_suppression, auto_gain));
    build_cpal_mic_stream(
        &device,
        &config,
        sample_format,
        denoiser,
        dest_buf,
        on_err_end,
    )
}

/// Drains system loopback PCM when active, or emits wall-clock 16 kHz silence when WASAPI/SCK stops
/// firing callbacks during playback pauses so the final caption flushes and recording time stays accurate.
fn drain_or_pad_system_stream(
    sq: &mut VecDeque<f32>,
    now: Instant,
    last_arrival: &mut Instant,
    idle_clock: &mut Option<Instant>,
    out: &mut Vec<f32>,
) {
    if !sq.is_empty() {
        *last_arrival = now;
        *idle_clock = None;
        let n = sq.len().min(CHUNK_SAMPLES * 2);
        out.extend(sq.drain(..n));
        return;
    }
    if now.saturating_duration_since(*last_arrival) < Duration::from_millis(60) {
        return;
    }
    let clock = idle_clock.get_or_insert_with(|| *last_arrival + Duration::from_millis(25));
    let elapsed = now.saturating_duration_since(*clock).as_secs_f64();
    let due = ((elapsed * TARGET_SR as f64) as usize).min(CHUNK_SAMPLES * 2);
    if due >= 400 {
        *clock += Duration::from_secs_f64(due as f64 / TARGET_SR as f64);
        out.resize(due, 0.0);
    }
}

#[cfg(target_os = "windows")]
fn build_windows_loopback_stream(
    dest_buf: Arc<Mutex<VecDeque<f32>>>,
    on_err_end: Arc<dyn Fn() + Send + Sync>,
) -> Result<SendStream, CaptureErrorPayload> {
    let host = cpal::default_host();
    // On Windows WASAPI, opening an input stream on an output device captures WASAPI loopback directly.
    let device = host.default_output_device().ok_or_else(|| {
        CaptureErrorPayload::new("no-audio", "system", "既定の再生デバイスが見つかりません")
    })?;
    let supported = device
        .default_output_config()
        .map_err(|e| classify_cpal_err(&e.to_string(), "system"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    build_cpal_raw_stream(
        &device,
        &config,
        sample_format,
        "system",
        dest_buf,
        on_err_end,
    )
}

fn classify_cpal_err(msg: &str, src: &str) -> CaptureErrorPayload {
    let lower = msg.to_ascii_lowercase();
    let code =
        if lower.contains("permission") || lower.contains("denied") || lower.contains("access") {
            "permission"
        } else if lower.contains("not found") || lower.contains("no device") {
            "no-audio"
        } else {
            "busy"
        };
    CaptureErrorPayload::new(code, src, msg)
}

fn build_cpal_mic_stream(
    device: &cpal::Device,
    config: &StreamConfig,
    format: SampleFormat,
    mut denoiser: Option<MicDenoiser>,
    dest_buf: Arc<Mutex<VecDeque<MicSample>>>,
    on_err_end: Arc<dyn Fn() + Send + Sync>,
) -> Result<SendStream, CaptureErrorPayload> {
    let channels = config.channels as usize;
    let mut resampler = Resampler16k::new(config.sample_rate.0);
    let err_cb = move |_err: cpal::StreamError| {
        on_err_end();
    };

    let push_f32 = move |interleaved: &[f32]| {
        let mut samples = Vec::new();
        match &mut denoiser {
            Some(d) => d.process_interleaved_samples(interleaved, channels, &mut samples),
            None => {
                let mut tmp = Vec::new();
                resampler.process_interleaved(interleaved, channels, &mut tmp);
                samples.extend(tmp.into_iter().map(|pcm| MicSample {
                    pcm,
                    raw: pcm,
                    vad: None,
                    gain: 1.0,
                }));
            }
        }
        if !samples.is_empty() {
            let mut q = dest_buf.lock().unwrap();
            q.extend(samples);
            if q.len() > TARGET_SR as usize * 5 {
                let excess = q.len() - TARGET_SR as usize * 5;
                q.drain(..excess);
            }
        }
    };

    let stream = match format {
        SampleFormat::F32 => {
            let mut cb = push_f32;
            device
                .build_input_stream(config, move |data: &[f32], _| cb(data), err_cb, None)
                .map_err(|e| classify_cpal_err(&e.to_string(), "mic"))?
        }
        SampleFormat::I16 => {
            let mut cb = push_f32;
            device
                .build_input_stream(
                    config,
                    move |data: &[i16], _| {
                        let f: Vec<f32> = data.iter().map(|&s| (s as f32) / 32768.0).collect();
                        cb(&f);
                    },
                    err_cb,
                    None,
                )
                .map_err(|e| classify_cpal_err(&e.to_string(), "mic"))?
        }
        SampleFormat::U16 => {
            let mut cb = push_f32;
            device
                .build_input_stream(
                    config,
                    move |data: &[u16], _| {
                        let f: Vec<f32> = data
                            .iter()
                            .map(|&s| ((s as f32) - 32768.0) / 32768.0)
                            .collect();
                        cb(&f);
                    },
                    err_cb,
                    None,
                )
                .map_err(|e| classify_cpal_err(&e.to_string(), "mic"))?
        }
        _ => {
            return Err(CaptureErrorPayload::new(
                "unsupported",
                "mic",
                "未対応のサンプルフォーマットです",
            ));
        }
    };

    stream
        .play()
        .map_err(|e| classify_cpal_err(&e.to_string(), "mic"))?;
    Ok(SendStream(stream))
}

#[cfg(target_os = "windows")]
fn build_cpal_raw_stream(
    device: &cpal::Device,
    config: &StreamConfig,
    format: SampleFormat,
    src_kind: &'static str,
    dest_buf: Arc<Mutex<VecDeque<f32>>>,
    on_err_end: Arc<dyn Fn() + Send + Sync>,
) -> Result<SendStream, CaptureErrorPayload> {
    let channels = config.channels as usize;
    let mut resampler = Resampler16k::new(config.sample_rate.0);
    let err_cb = move |_err: cpal::StreamError| {
        on_err_end();
    };

    let push_f32 = move |interleaved: &[f32]| {
        let mut tmp = Vec::new();
        resampler.process_interleaved(interleaved, channels, &mut tmp);
        if !tmp.is_empty() {
            let mut q = dest_buf.lock().unwrap();
            q.extend(tmp);
            if q.len() > TARGET_SR as usize * 5 {
                let excess = q.len() - TARGET_SR as usize * 5;
                q.drain(..excess);
            }
        }
    };

    let stream = match format {
        SampleFormat::F32 => {
            let mut cb = push_f32;
            device
                .build_input_stream(config, move |data: &[f32], _| cb(data), err_cb, None)
                .map_err(|e| classify_cpal_err(&e.to_string(), src_kind))?
        }
        SampleFormat::I16 => {
            let mut cb = push_f32;
            device
                .build_input_stream(
                    config,
                    move |data: &[i16], _| {
                        let f: Vec<f32> = data.iter().map(|&s| (s as f32) / 32768.0).collect();
                        cb(&f);
                    },
                    err_cb,
                    None,
                )
                .map_err(|e| classify_cpal_err(&e.to_string(), src_kind))?
        }
        SampleFormat::U16 => {
            let mut cb = push_f32;
            device
                .build_input_stream(
                    config,
                    move |data: &[u16], _| {
                        let f: Vec<f32> = data
                            .iter()
                            .map(|&s| ((s as f32) - 32768.0) / 32768.0)
                            .collect();
                        cb(&f);
                    },
                    err_cb,
                    None,
                )
                .map_err(|e| classify_cpal_err(&e.to_string(), src_kind))?
        }
        _ => {
            return Err(CaptureErrorPayload::new(
                "unsupported",
                src_kind,
                "未対応のサンプルフォーマットです",
            ));
        }
    };

    stream
        .play()
        .map_err(|e| classify_cpal_err(&e.to_string(), src_kind))?;
    Ok(SendStream(stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_system_loopback_emits_wall_clock_silence_until_playback_resumes() {
        let mut sq: VecDeque<f32> = (0..800).map(|_| 0.25).collect();
        let t0 = Instant::now();
        let mut last = t0;
        let mut idle_clock = None;
        let mut out = Vec::new();

        // Active playback drains real samples without synthetic padding.
        drain_or_pad_system_stream(&mut sq, t0, &mut last, &mut idle_clock, &mut out);
        assert_eq!(out.len(), 800);
        assert!(out.iter().all(|&v| v == 0.25));

        // Short 30 ms callback jitter does not inject zeros.
        out.clear();
        drain_or_pad_system_stream(
            &mut sq,
            t0 + Duration::from_millis(30),
            &mut last,
            &mut idle_clock,
            &mut out,
        );
        assert!(out.is_empty());

        // When WASAPI pauses callbacks for 1 s, wall-clock silence (~16 kHz) is emitted so captions flush.
        let mut padded = 0usize;
        for step in 3..=40 {
            out.clear();
            drain_or_pad_system_stream(
                &mut sq,
                t0 + Duration::from_millis(step * 25),
                &mut last,
                &mut idle_clock,
                &mut out,
            );
            assert!(out.iter().all(|&v| v == 0.0));
            padded += out.len();
        }
        assert!((15_000..=16_200).contains(&padded), "padded={padded}");

        // Resuming playback switches straight back to real audio.
        sq.extend((0..400).map(|_| -0.2));
        out.clear();
        drain_or_pad_system_stream(
            &mut sq,
            t0 + Duration::from_millis(1025),
            &mut last,
            &mut idle_clock,
            &mut out,
        );
        assert_eq!(out.len(), 400);
        assert!(out.iter().all(|&v| v == -0.2));
        assert!(idle_clock.is_none());
    }
}
