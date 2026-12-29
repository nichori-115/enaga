// Offline audio/video file decoding to 16 kHz mono f32 PCM using Symphonia.
use super::resample_denoise::Resampler16k;
use super::TARGET_SR;
use std::fs::File;
use std::path::Path;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Decodes an audio/video file directly to 16 kHz mono f32 PCM in Rust without transferring raw file bytes over IPC.
pub fn decode_file_to_mono_16k(path: &Path) -> Result<Vec<f32>, String> {
    let file = File::open(path).map_err(|e| format!("ファイルを開けません: {}", e))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("未対応の音声形式です: {}", e))?;

    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| "音声トラックが見つかりません".to_string())?;
    let track_id = track.id;
    let codec_params = track.codec_params.clone();

    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|e| format!("デコーダを初期化できません: {}", e))?;

    let init_sr = codec_params.sample_rate.unwrap_or(TARGET_SR);
    let mut resampler = Resampler16k::new(init_sr);
    let mut out = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(_) => break,
        };

        if packet.track_id() != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(audio_buf) => {
                let spec = *audio_buf.spec();
                let frames = audio_buf.capacity() as u64;
                let actual_frames = audio_buf.frames();
                let channels = spec.channels.count().max(1);
                resampler.set_rate(spec.rate);

                let sbuf = sample_buf.get_or_insert_with(|| SampleBuffer::<f32>::new(frames, spec));
                if sbuf.capacity() < (actual_frames * channels) {
                    *sbuf = SampleBuffer::<f32>::new(actual_frames as u64, spec);
                }
                sbuf.copy_interleaved_ref(audio_buf);
                let samples = sbuf.samples();
                let valid = actual_frames * channels;
                resampler.process_interleaved(
                    &samples[..valid.min(samples.len())],
                    channels,
                    &mut out,
                );
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        }
    }

    Ok(out)
}
