# Testing Guide

Enaga combines fast deterministic unit tests (TypeScript + Rust), native FFI smoke tests, CI installer/UI checks, and manual real-hardware audio verification.

## 1. Automated Tests

### Frontend Unit Tests (`npm test`)

Runs `npm run build:ui` followed by Node's built-in test runner (`node --test test/*.test.mjs`):

- `app.test.mjs` — Recording and failure recovery, capture cleanup, model switching, offline jobs, and settings with simulated dependencies
- `bridge.test.mjs` — PCM conversion, command mapping, and listener disposal
- `audio.test.mjs` — System/mic stream acquisition constraints, platform error classification, PCM16/WAV encoding, test audio ring buffer
- `idle.test.mjs` — Auto-rest when hidden/unattended and hourly prompt behavior during active recordings
- `langpair.test.mjs` — Spoken/translation language pair auto-flipping and model size/label helpers
- `liveperf.test.mjs` — Real-time factor (RTF) tracking, partial preview throttling, and Nano model suggestion logic
- `markdown.test.mjs` — Minutes shown as elements, with HTML and links left as text
- `prompt.test.mjs` — AI prompt generation with timestamps and optional captured screen slides
- `screentext.test.mjs` — Screen drag-area normalization and text/table TSV clipboard formatting
- `speakers.test.mjs` — Speaker turn change splitting, backchannel filtering, and audio slicing without sample loss
- `typing.test.mjs` — Typewriter pacing, in-place corrections, emoji grapheme safety, and bounded line queues
- `utterance.test.mjs` — Sentence boundary detection, unfinished fragment re-joining, segmenter clean-vs-raw stream alignment, and quiet-point emergency splitting

### Backend Unit & FFI Tests (`npm run test:rust`)

Stages native libraries into `src-tauri/natives/` and runs `cargo test --manifest-path src-tauri/Cargo.toml`:

- **DSP & Audio (`audio`, `loudness`, `wav`)**: 48 kHz/44.1 kHz → 16 kHz resampling, rumble filter, `MicDenoiser` clean/raw alignment, `MeetingMixer` echo bleed rejection and soft-word preservation, loopback stall silence padding, and disk-full WAV survival.
- **Inference FFI (`transcribe_ffi`, `mt_worker`, `tests/llama_isolated.rs`)**: Verifies dynamic loading, ABI struct sizes, and GPU/CPU backend probing for `transcribe.cpp` and `llama.cpp`.
- **Scheduling & Models (`scheduler`, `autoselect`, `models`, `download`)**: Bounded live queues, shared-CPU ASR priority over MT, model SHA-256 verification, proxy tunneling (`requests_go_through_the_proxy`), and manual model drop-in fallback.
- **OCR & Layout (`ocr`, `ocr_layout`)**: Region cropping, table grid reconstruction, paragraph/column joining, and taskbar-safe window placement.
- **Storage & MCP (`store`, `outside`)**: Path traversal prevention, interrupted WAV crash recovery, slide and minutes retention across re-transcription, refusal to overwrite minutes, upgrades from every recording format (`tests/formats/`), interrupted upgrades, newer formats left untouched, filters by meeting and period, and MCP JSON-RPC protocol/chunking tests.

### Model-Dependent OCR Test (Ignored by Default)

`ocr::tests::reads_a_slide_with_the_downloaded_model` downloads the PP-OCRv6 small ONNX models (if not already cached) and recognizes `src-tauri/tests/slide.png`:

```bash
node scripts/cargo.mjs test --manifest-path src-tauri/Cargo.toml --release --lib -- --ignored --nocapture reads_a_slide
```

### Windows Package & Screen Translation Smoke Tests

On Windows (and in `.github/workflows/windows.yml`), `scripts/test-screen-translation.ps1` launches a packaged `Enaga.exe`, triggers screen translation on a test slide, and captures verification screenshots. Both `windows.yml` and `release.yml` also verify silent NSIS install, launch window title, bundled native DLLs, and clean uninstall.

---

## 2. Manual Hardware Verification Checklist

CI runners lack real microphones, speakers, and macOS TCC screen-capture grants. Verify the following on real machines before cutting a release:

1. **PC Audio (`PC音声`)**: Play a video or meeting call; verify live captions appear promptly and pause/resume cleanly when playback stops and restarts.
2. **Microphone (`マイク`)**: Verify mic picker in Settings, input level meter & test playback, noise suppression toggle, and live caption accuracy.
3. **Both (`両方` — Earphones + Mic)**: Join a call or play speech over earphones while speaking into the mic; verify both voices are transcribed and speaker changes split lines cleanly.
4. **Simultaneous Translation**: Enable `→ 日本語` or `→ English`; verify `--mt-worker` starts, downloads Hy-MT3 on first use, and keeps up without stalling ASR captions.
5. **Screen Translation (`Ctrl+Alt+T` / `⌘⌥T`)**: Drag over a slide and a table; verify Enaga hides during capture, displays aligned text/table cells, and only attaches the slide to a recording when **「録音に残す」** is clicked.
6. **Recording & Refinement**: Start/stop a recording (`Ctrl+Alt+R` / `⌘⌥R`), verify post-recording full refinement, re-transcription of several recordings picked with `⌘`/`Ctrl` and `Shift`, closing the app during the refinement and opening it again, audio click-to-seek playback, `.txt`/`.md`/`.srt`/audio export, and `✨` AI prompt copy.
