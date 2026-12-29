# Architecture

Enaga runs speech recognition, speaker diarization, simultaneous translation, and screen OCR completely offline on Windows (x64) and macOS (Apple Silicon).

## 1. Process Model & Execution Modes

`src-tauri/src/main.rs` dispatches into one of three modes from a single compiled binary:

```mermaid
flowchart TD
    Bin["enaga binary (main.rs)"]
    Bin -->|"--mt-worker"| MtWorker["mt_worker.rs (llama.cpp stdio worker)"]
    Bin -->|"list | search | show | rename | minutes | save-minutes | set-meeting | mcp"| Outside["outside.rs (CLI & stdio MCP server)"]
    Bin -->|"no CLI args"| Gui["lib.rs (Tauri v2 GUI application)"]

    Gui -->|"Tauri IPC / Events"| WebView["WebView Renderer (src/renderer/)"]
    Gui -->|"libloading FFI"| Transcribe["transcribe.cpp (Cohere ASR + Diarization)"]
    Gui -->|"rten ONNX"| Ocr["ocr*.rs (PP-OCRv6 det + rec)"]
    Gui -->|"child process stdio"| MtWorker
```

1. **Tauri v2 Desktop App (`lib.rs`)**: Manages windows, global shortcuts (`Ctrl/⌘+Alt+R` for recording, `Ctrl/⌘+Alt+T` for screen translation), native audio capture, ASR/OCR inference, model downloads, and persistent storage.
2. **Isolated Translation Worker (`--mt-worker`, `mt_worker.rs`)**: `translate.rs` spawns the app binary itself with `--mt-worker` and communicates via JSON lines over stdin/stdout. Running `llama.cpp` out-of-process isolates GPU/Vulkan/Metal driver faults so a translation crash never interrupts live captions or an active recording.
3. **CLI & MCP Server (`outside.rs`)**: Exposes local transcripts to terminal commands or MCP-compatible AI clients over stdin/stdout without opening any network port. Disabled by default (`allow_outside_access: false`) and blockable by organization policy (`enaga.config.json`). Can save minutes, but replaces existing ones only with an explicit `overwrite`. Never exposes raw audio or deletion commands.

---

## 2. Audio Capture & Signal Processing

All internal speech pipelines run on **16 kHz mono `f32` PCM**, indexed by a monotonic sample counter (`clock`).

- **Platform Capture (`audio/capture.rs`, `audio/macos_sck.rs`, `macos_sck.m`)**:
  - `audio/resample_denoise.rs` and `audio/mixer.rs` isolate signal processing from capture. File imports use `audio/decode.rs`.
  - **Microphone (`mic`)**: Captured via `cpal`, high-pass filtered, resampled (`Resampler16k`), optionally denoised with `nnnoiseless` (`MicDenoiser`), and level-normalized (`loudness.rs`). `MicDenoiser` outputs both denoised `pcm` (for VAD/segmentation) and time-aligned `raw` audio (preferred by Cohere ASR).
  - **System Audio (`system`)**: WASAPI loopback on Windows; `ScreenCaptureKit` (`src/macos_sck.m` Objective-C bridge) on macOS. When playback pauses and loopback callbacks stall, a flusher emits wall-clock silence so segment timers keep advancing.
  - **Both (`mix`)**: `MeetingMixer` combines microphone and PC loopback audio in fixed frames, suppressing speaker-to-mic echo bleed via cross-correlation while preserving near-field speech onsets with a lookahead buffer.
- **Offline File Decoding**: Imported audio/video files (`wav`, `mp3`, `m4a`, `mp4`, `ogg`, `flac`, etc.) are decoded and resampled to 16 kHz mono in Rust using `symphonia` (`decode_file_to_mono_16k`).
- **Crash-Safe Recording (`wav.rs`, `store.rs`)**: While recording is active, incoming 16 kHz samples stream directly to `<recording>/audio.wav`. If the disk fills up mid-meeting, `wav.rs` buffers audio in memory (up to a cap, then records silence duration) and flushes or reports any missing seconds cleanly on stop (`repair_interrupted` recovers unfinished sessions after crashes).

---

## 3. Inference Engines & `ComputeScheduler`

| Capability | Engine / Runtime | Model | Module |
|---|---|---|---|
| Speech-to-Text (ASR) | `transcribe.cpp` (`libloading` FFI) | Cohere Transcribe 2 (`2B` Standard / `450M` Nano, GGUF) | `transcribe_ffi.rs`, `asr.rs` |
| Speaker Diarization | `transcribe.cpp` (`libloading` FFI) | NVIDIA Nemotron-3-Diarization (`Q8_0` GGUF) | `speakers.rs` |
| Text Translation (MT) | `llama.cpp` (`libloading` FFI in child) | Tencent Hy-MT3 1.8B (`Q4_K_M` GGUF) | `translate.rs`, `mt_worker.rs` |
| Screen Text OCR | `rten` (pure Rust ONNX runtime) | PaddlePaddle PP-OCRv6 small (`det` + `rec` ONNX) | `ocr.rs`, `ocr_small.rs`, `ocr_layout.rs` |

### Compute Scheduling (`scheduler.rs` & `autoselect.rs`)
- **`ComputeScheduler`** coordinates two lanes (`Asr` and `Mt`) across five priority queues (`AsrControl` > `AsrLive` > `MtLive` > `AsrOffline` > `MtOffline`).
- When both ASR and MT run on CPU (`should_share_cpu`), only one heavy job runs at a time so translation never starves live speech recognition. When running on GPU (Metal on macOS, Vulkan on Windows), ASR and MT lanes can execute concurrently.
- Live queues are strictly bounded: stale partial previews and backlogged live items are dropped rather than letting latency grow unboundedly.
- **`AutoSelect`** (`autoselect.rs`) benchmarks `assets/speedtest.pcm` with the Nano model on first launch (and checks system RAM) to pick `Standard` vs `Nano` automatically.

---

## 4. Frontend Renderer Architecture

The UI lives in `src/static/` + `src/renderer/` as bundlerless ES2022 modules loaded into three Tauri WebView windows:

- **Main Window (`index.html` → `app.ts`)**:
  - `app.ts` owns shared settings and wires the controllers. `live.ts` handles capture and captions. `recording.ts` manages recording and offline jobs. `library.ts`, `settings.ts`, and `status.ts` manage their views using helpers in `dom.ts`.
  - `commands/mod.rs` re-exports Rust handlers from audio, inference, models, recording, and settings for registration in `lib.rs`.
  - `bridge.ts`: Thin typed wrapper around `window.__TAURI__.core.invoke` and `event.listen`.
  - `audio.ts` & `segmenter.ts`: Consumes `audio:pcm` events from Rust (with Web Audio fallback support) and slices speech segments using energy/silence VAD.
  - `utterance.ts` & `src-tauri/src/sentences.rs`: Joins incomplete fragments across pauses (`UtteranceJoiner`), re-recognizes unfinished tails with audio lead-in, and finalizes completed sentences.
  - `speakers.ts`: Tracks speaker turns (`SpeakerTrack`) and splits captions/segments cleanly at speaker handoffs while ignoring brief backchannels.
  - `captionview.ts` & `typing.ts`: Renders live captions and translations with smooth typewriter pacing (`LineQueue`, `Typewriter`) and stable row allocation.
  - `liveperf.ts` & `idle.ts`: Monitors real-time factor (RTF) and skipped jobs to throttle partial previews or suggest switching to Nano (`LivePerfTracker`), and rests capture when the window is hidden or unattended (`IdleWatch`).
  - `markdown.ts`: Shows saved minutes as DOM elements; HTML in them stays text and links are not followed.
  - `prompt.ts`: Formats timestamped transcripts and captured screen slides into prompts for external AI chats.
- **Snipping Overlay (`snip.html` → `snip.ts`)**: Full-screen selection overlay opened on `Ctrl/⌘+Alt+T` (`ocr.rs` hides the main window briefly while taking the screenshot).
- **Screen Translation Window (`ocr.html` → `ocr.ts`, `screentext.ts`)**: Displays OCR paragraphs and reconstructed tables (`ocr_layout.rs`) alongside translations, with buttons to copy text/TSV or attach the slide to the current recording.

---

## 5. Storage, Downloads & Organization Config

User data lives in `Store::default_user_data_dir()` (overrideable via `ENAGA_USER_DATA`):
- **Windows**: `%APPDATA%\Enaga\`
- **macOS**: `~/Library/Application Support/Enaga/`

Contents:
- `settings.json` — User preferences and cached `AutoSelect` benchmark result
- `models/` — Downloaded `.gguf` and `.onnx` models (resumable `.part` downloads in `download.rs`, verified by SHA-256 from `models.rs`)
- `recordings/<id>/` — `meta.json` (`RecordingMeta`: segments, translations, captured screen `slides`, and the details below) + `audio.<ext>` + optional `minutes.md` and `minutes-old/` with replaced versions (a file of its own, so that transcribing again cannot touch it) + `meta.v<n>.json` (the file as it was before its format was upgraded)
- `enaga.log` — Rotating local diagnostic log

### Meeting details

- `heldAt`: when the meeting took place; recordings are sorted by it. `held.rs` estimates it for imported files. `createdAt` is when the recording was added.
- `meeting`: the name that recordings of the same meeting share.

### Changing the recording format

`meta.json` carries `formatVersion`; a file without it is version 0. `format.rs` upgrades older versions step by step in memory when they are read. The file itself changes only at the next edit, after the original has been copied to `meta.v<n>.json`. A file of a newer version is listed with an explanation and never written.

- **Adding an optional field at the top level** (such as a project name): no new version. Give it `#[serde(default, skip_serializing_if = ...)]`. Versions that do not know it keep it (`RecordingMeta::extra`).
- **Anything else** (renaming, removing, moving or changing the meaning of a field, or adding one inside `segments` or `slides`, where unknown fields are lost):
  1. Raise `FORMAT_VERSION` and add one step to `STEPS`. Leave released steps as they are.
  2. Let the step pass over data that already has the new shape: Enaga 0.5.0 drops `formatVersion` when it saves.
  3. Add `src-tauri/tests/formats/v<n>.json`, a sample of the new version. Keep the old ones; the tests upgrade each of them.
- **Long or independent content** (such as minutes): a file of its own in the recording's folder.

Test with the samples and temporary folders only, never with real recordings.

**Organization Defaults (`enaga.config.json`)**: Placing `enaga.config.json` (see `resources/enaga.config.example.json`) next to the executable or in the bundled `resources/` directory sets default settings, custom internal model mirror URLs, or `allowOutsideAccess: false` policy enforcement.
