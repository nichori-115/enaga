// Which speech-recognition model file to use, and which ones are no longer needed.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

// Fixed revisions with their SHA-256: a file that is replaced at the source, or damaged on the way, is not loaded.

/// Cohere Transcribe 2 (2.0, 2B). About 40 % fewer Japanese errors on FLEURS than the old model.
pub const DEFAULT_ASR_MODEL_URL: &str =
    "https://huggingface.co/handy-computer/cohere-transcribe-2.0-gguf/resolve/c5ee570b152bafdede71a08da15a10526d889209/cohere-transcribe-2.0-Q5_K_M.gguf";

/// Cohere Transcribe 2 Nano (450M): about 4x faster and a quarter of the download, somewhat less accurate.
pub const NANO_ASR_MODEL_URL: &str =
    "https://huggingface.co/handy-computer/cohere-transcribe-2.0-nano-gguf/resolve/e964315c3683c5c767418452ccce0819f455ac11/cohere-transcribe-2.0-nano-Q5_K_M.gguf";

/// Tells voices apart (up to 8), so that captions can be divided by speaker.
pub const SPEAKER_MODEL_URL: &str =
    "https://huggingface.co/handy-computer/Nemotron-3-Diarization-gguf/resolve/dfb4385f5adcd8a108821404b787dbf3835b4590/Nemotron-3-Diarization-Q8_0.gguf";

pub const DEFAULT_MT_MODEL_URL: &str =
    "https://huggingface.co/tencent/Hy-MT3-1.8B-GGUF/resolve/02969629feae5b30a9c084179517a5de188f8862/Hy-MT3-1.8B-Q4_K_M.gguf";

/// PP-OCRv6 small reads the text in a picture: one model finds the lines, the other reads them.
/// The files are recognized by their size: both are called "inference.onnx".
pub const OCR_FIND_MODEL_URL: &str =
    "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_det_onnx/resolve/28fe5895c24fd108c19eb3e8479f4ab385fbfc62/inference.onnx";
pub const OCR_FIND_MODEL_SIZE: u64 = 9_880_512;
pub const OCR_MODEL_URL: &str =
    "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/b8f84f0b80c529de40b4fbb3544b84fa7233a513/inference.onnx";
pub const OCR_MODEL_SIZE: u64 = 21_159_378;

/// What the file at one of the addresses above must be. Nothing is known about other addresses, which an
/// organisation can set.
pub fn sha256_of_url(url: &str) -> Option<&'static str> {
    Some(match url {
        DEFAULT_ASR_MODEL_URL => "dc4636fdfaee6f073eedc9f596277571b0d8ae978d5cb350aea1b68f9b1d6c72",
        NANO_ASR_MODEL_URL => "b4777c482d026ef4f9b9df26692e41abf0a214cf4324ebbee86756e97c16286f",
        SPEAKER_MODEL_URL => "8bb6dbb3de10c94f2b413e83e0219f6a7c4a86e3a9be3074e2b46e17b9770028",
        DEFAULT_MT_MODEL_URL => "bae6e591103654ff43ef0de7d1492f6e6df1f955505f6bb2cc52e86fc399a942",
        OCR_FIND_MODEL_URL => "d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e",
        OCR_MODEL_URL => "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634",
        _ => return None,
    })
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AsrSize {
    #[default]
    Standard,
    Nano,
}

fn base_name(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

pub fn is_asr_model_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("cohere") && lower.ends_with(".gguf")
}

pub fn is_obsolete_asr_model(file_or_path: &str) -> bool {
    base_name(file_or_path)
        .to_ascii_lowercase()
        .contains("cohere-transcribe-03-2026")
}

pub fn asr_size_of(file_or_path: &str) -> AsrSize {
    if base_name(file_or_path)
        .to_ascii_lowercase()
        .contains("nano")
    {
        AsrSize::Nano
    } else {
        AsrSize::Standard
    }
}

/// A little less than the size of the models the app downloads, to tell a file that was cut off.
pub fn least_size(file_or_path: &str) -> u64 {
    let name = base_name(file_or_path).to_ascii_lowercase();
    if name.starts_with("cohere-transcribe-2.0-nano-q5_k_m") {
        380_000_000
    } else if name.starts_with("cohere-transcribe-2.0-q5_k_m") {
        1_500_000_000
    } else if name.starts_with("hy-mt3-1.8b-q4_k_m") {
        1_340_000_000
    } else if name.starts_with("nemotron-3-diarization-q8_0") {
        108_000_000
    } else {
        0
    }
}

/// File name a download URL saves to.
pub fn file_name_of_url(url_str: &str, fallback: &str) -> String {
    if let Ok(parsed) = url::Url::parse(url_str) {
        if let Some(seg) = parsed
            .path_segments()
            .and_then(|mut segs| segs.next_back())
            .filter(|s| !s.is_empty())
        {
            if let Ok(decoded) = urlencoding::decode(seg) {
                if !decoded.is_empty() {
                    return decoded.into_owned();
                }
            }
            return seg.to_string();
        }
    }
    fallback.to_string()
}

/// Pick among candidate paths (in priority order): a current model of the wanted size, else any current
/// model (it keeps working while the wanted one downloads), else an obsolete one.
pub fn pick_asr_model(paths: &[String], want: AsrSize) -> Option<String> {
    let current: Vec<&String> = paths.iter().filter(|p| !is_obsolete_asr_model(p)).collect();
    current
        .iter()
        .find(|p| asr_size_of(p) == want)
        .copied()
        .or_else(|| current.first().copied())
        .or_else(|| paths.first())
        .cloned()
}

/// The app should download `download_url` when the model it found by itself is obsolete or of the other
/// size. A model the user picked explicitly is kept, and so is an organisation's download URL that still
/// points at an obsolete model of the same size.
pub fn needs_asr_download(found: Option<&str>, explicit_path: &str, download_url: &str) -> bool {
    let Some(found) = found else {
        return false;
    };
    if !explicit_path.is_empty() && explicit_path == found {
        return false;
    }
    let target = file_name_of_url(download_url, "model.gguf");
    if asr_size_of(found) != asr_size_of(&target) {
        return true;
    }
    is_obsolete_asr_model(found) && !is_obsolete_asr_model(&target)
}

/// Model files (finished or partial downloads) among `names` that are no longer needed: obsolete models,
/// and current models of a size not in `keep_sizes`. Protected paths are never listed.
pub fn stale_asr_files(
    names: &[String],
    keep_sizes: &[AsrSize],
    protect: &[String],
) -> Vec<String> {
    let keep: HashSet<String> = protect
        .iter()
        .filter(|p| !p.is_empty())
        .map(|p| base_name(p).to_ascii_lowercase())
        .collect();

    names
        .iter()
        .filter(|n| {
            let lower = n.to_ascii_lowercase();
            if !(lower.ends_with(".gguf") || lower.ends_with(".gguf.part")) {
                return false;
            }
            if !lower.contains("cohere") {
                return false;
            }
            if !is_obsolete_asr_model(n) && keep_sizes.contains(&asr_size_of(n)) {
                return false;
            }
            let stripped = lower.strip_suffix(".part").unwrap_or(&lower);
            !keep.contains(stripped)
        })
        .cloned()
        .collect()
}

/// Sizes to keep, given the model in use and the wanted size. Nothing is deleted (`None`) while the model
/// in use is obsolete or missing: then no current model is complete yet.
pub fn asr_sizes_to_keep(in_use: Option<&str>, want: AsrSize) -> Option<Vec<AsrSize>> {
    let in_use = in_use?;
    if is_obsolete_asr_model(in_use) {
        return None;
    }
    let cur = asr_size_of(in_use);
    if cur == want {
        Some(vec![cur])
    } else {
        Some(vec![cur, want])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_nano_urls_match_cohere_transcribe_2() {
        assert!(DEFAULT_ASR_MODEL_URL.contains("cohere-transcribe-2.0-Q5_K_M.gguf"));
        assert!(NANO_ASR_MODEL_URL.contains("cohere-transcribe-2.0-nano-Q5_K_M.gguf"));
        assert_eq!(asr_size_of(DEFAULT_ASR_MODEL_URL), AsrSize::Standard);
        assert_eq!(asr_size_of(NANO_ASR_MODEL_URL), AsrSize::Nano);
    }

    #[test]
    fn obsolete_detection_and_picking() {
        assert!(is_obsolete_asr_model(
            "/models/cohere-transcribe-03-2026-Q5_K_M.gguf"
        ));
        assert!(!is_obsolete_asr_model(
            "/models/cohere-transcribe-2.0-Q5_K_M.gguf"
        ));

        let cands = vec![
            "/a/cohere-transcribe-03-2026-Q5_K_M.gguf".to_string(),
            "/b/cohere-transcribe-2.0-nano-Q5_K_M.gguf".to_string(),
            "/c/cohere-transcribe-2.0-Q5_K_M.gguf".to_string(),
        ];
        assert_eq!(
            pick_asr_model(&cands, AsrSize::Standard).as_deref(),
            Some("/c/cohere-transcribe-2.0-Q5_K_M.gguf")
        );
        assert_eq!(
            pick_asr_model(&cands, AsrSize::Nano).as_deref(),
            Some("/b/cohere-transcribe-2.0-nano-Q5_K_M.gguf")
        );
    }

    #[test]
    fn upgrade_and_cleanup_rules() {
        assert!(needs_asr_download(
            Some("/m/cohere-transcribe-03-2026-Q5_K_M.gguf"),
            "",
            DEFAULT_ASR_MODEL_URL
        ));
        assert!(!needs_asr_download(
            Some("/m/cohere-transcribe-03-2026-Q5_K_M.gguf"),
            "/m/cohere-transcribe-03-2026-Q5_K_M.gguf",
            DEFAULT_ASR_MODEL_URL
        ));
        assert!(needs_asr_download(
            Some("/m/cohere-transcribe-2.0-Q5_K_M.gguf"),
            "",
            NANO_ASR_MODEL_URL
        ));

        let names = vec![
            "cohere-transcribe-03-2026-Q5_K_M.gguf".to_string(),
            "cohere-transcribe-2.0-nano-Q5_K_M.gguf".to_string(),
            "cohere-transcribe-2.0-Q5_K_M.gguf".to_string(),
            "Hy-MT3-1.8B-Q4_K_M.gguf".to_string(),
        ];
        let stale = stale_asr_files(&names, &[AsrSize::Standard], &[]);
        assert_eq!(
            stale,
            vec![
                "cohere-transcribe-03-2026-Q5_K_M.gguf".to_string(),
                "cohere-transcribe-2.0-nano-Q5_K_M.gguf".to_string(),
            ]
        );

        let protected = stale_asr_files(
            &names,
            &[AsrSize::Standard],
            &["/custom/cohere-transcribe-2.0-nano-Q5_K_M.gguf".to_string()],
        );
        assert_eq!(
            protected,
            vec!["cohere-transcribe-03-2026-Q5_K_M.gguf".to_string()]
        );
    }

    #[test]
    fn covers_org_urls_part_files_windows_paths_and_size_transitions() {
        let old_win = r"C:\Enaga\models\cohere-transcribe-03-2026-Q8_0.gguf";
        let old_url = "https://intranet.example/enaga/cohere-transcribe-03-2026-Q5_K_M.gguf";
        let std_path = "/data/models/cohere-transcribe-2.0-Q5_K_M.gguf";
        let nano_path = "/data/models/cohere-transcribe-2.0-nano-Q5_K_M.gguf";

        assert!(is_obsolete_asr_model(old_win));
        assert_eq!(
            file_name_of_url(DEFAULT_ASR_MODEL_URL, "fallback.gguf"),
            "cohere-transcribe-2.0-Q5_K_M.gguf"
        );
        assert_eq!(
            file_name_of_url(NANO_ASR_MODEL_URL, "fallback.gguf"),
            "cohere-transcribe-2.0-nano-Q5_K_M.gguf"
        );

        // Stale explicit path not in use does not block upgrade; org serving obsolete model does not loop.
        assert!(needs_asr_download(
            Some(old_win),
            "/gone/elsewhere.gguf",
            DEFAULT_ASR_MODEL_URL
        ));
        assert!(!needs_asr_download(Some(old_win), "", old_url));
        assert!(!needs_asr_download(None, "", DEFAULT_ASR_MODEL_URL));

        // Keep both sizes while the newly selected size is still downloading (.part), then drop old size.
        assert_eq!(
            asr_sizes_to_keep(Some(std_path), AsrSize::Nano),
            Some(vec![AsrSize::Standard, AsrSize::Nano])
        );
        assert_eq!(
            asr_sizes_to_keep(Some(nano_path), AsrSize::Nano),
            Some(vec![AsrSize::Nano])
        );
        assert_eq!(asr_sizes_to_keep(Some(old_win), AsrSize::Nano), None);
        assert_eq!(asr_sizes_to_keep(None, AsrSize::Standard), None);

        let files = vec![
            "cohere-transcribe-03-2026-Q8_0.gguf.part".to_string(),
            "cohere-transcribe-03-2026-notes.txt".to_string(),
            "cohere-transcribe-2.0-Q5_K_M.gguf".to_string(),
            "cohere-transcribe-2.0-nano-Q5_K_M.gguf.part".to_string(),
        ];
        assert_eq!(
            stale_asr_files(&files, &[AsrSize::Standard, AsrSize::Nano], &[]),
            vec!["cohere-transcribe-03-2026-Q8_0.gguf.part".to_string()]
        );
    }
}
