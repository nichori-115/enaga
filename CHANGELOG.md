# Changelog

All notable changes to **Enaga** are documented in this file.

## [0.6.0] - 2026-12-29

### Added
- **Minutes kept with recordings**: Minutes written by an AI can be pasted into a recording (`✨` menu), edited, deleted and searched. They are stored as `minutes.md` in the recording's folder; re-transcription does not touch them. MCP tools `get_minutes` / `save_minutes` and CLI commands `enaga minutes` / `save-minutes` follow the existing access setting and organization policy, and replace existing minutes only with an explicit `overwrite`. Replaced versions are kept in `minutes-old/`.
- **Meeting details**: Each recording has the date and time of the meeting (estimated from the file for imports; recordings are sorted by it) and an optional meeting name shared by recordings of the same meeting. MCP and CLI can filter by meeting name and period (`meeting`, `since`, `until`), and write the meeting name with `set_meeting` (`enaga set-meeting`).
- **Versioned recording format**: `meta.json` now carries `formatVersion`. Version 1 adds `heldAt`. Older recordings are upgraded at their next edit, with the original kept as `meta.v0.json`; recordings from a newer version, or with a damaged `meta.json`, are listed with the reason instead of disappearing; unknown top-level fields survive saving.
- **Local CLI & MCP Server (`outside`)**: Optional read/search/rename CLI (`enaga list`, `search`, `show`, `rename`) and stdio MCP server (`enaga mcp`), off by default and controllable via organization policy (`allowOutsideAccess`). The settings copy a request that has an AI app register Enaga with itself, or explain how. Connected AIs are told to ask once for the style of the minutes, and to ask who spoke instead of guessing.
- **Screen Text Retention in Recordings**: Option to keep recognized screen/slide text inside an active recording at the captured timestamp and include it in AI prompt exports.
- **Resilient WAV Recording (`wav.rs`)**: Disk-full survival during active recordings with in-memory fallback, silence padding when memory limits are reached, and recovery reporting.
- **macOS CI & Rust Linting**: Added `.github/workflows/macos.yml` (Apple Silicon DMG build, test, and codesign check) alongside `rustfmt` and `clippy` lint scripts.
- **Developer Documentation**: Added `AGENTS.md` and `docs/` guides (`architecture.md`, `development.md`, `testing.md`, `release.md`).
- **Several recordings at once**: `⌘`-click (`Ctrl` on Windows), `Shift`-click and `⌘A` pick recordings in the history. A right click or `Delete` moves them to the trash after asking, and they can be transcribed again together.
- **Audit for personal information** (`npm run audit:private`): Checks files, Git history and finished apps for private names, home folders, keys and e-mail addresses. It is part of `lint` and packaging, and a Git hook runs it before a push.

### Changed
- **One toolbar**: Audio source, languages, recording, history and screen translation share a single row, without a logo. Elapsed time appears beside the record button; pin moved into the menu.
- **Quieter views**: Captions show the time once per minute, less-used recording actions moved into a "…" menu, and model names moved from the status line to settings.

### Fixed
- Opening one menu closes the other, the empty view no longer says captions are not saved while recording, and window backgrounds and the audio player follow the light theme.
- Saved recordings are divided into sentences more often: a stretch that is recognized without any punctuation is read again, and the new reading is used only when it keeps the words.
- Captions and transcripts no longer run on for many lines when the recognizer leaves out punctuation: Japanese lines over 80 characters (240 in other languages) are divided after a clause, or at a pause between phrases.
- The pass over a finished recording cuts the audio at a pause when the speaker changes, not inside a word.
- One stretch the recognizer gets stuck on, for example speech in another language than the one selected, no longer makes the whole import or re-transcription fail. It is read again in two parts, and only what still cannot be read is marked （聞き取れませんでした）.
- Transcribing a recording again keeps the present text until the new one is complete, and for good if it fails. It asks before replacing text that was corrected by hand.
- The pass that refines a recording after it was stopped goes on at the next start if the app was closed meanwhile, and says when it fails.
- Failures of transcription and translation show their reason instead of "undefined".

## [0.5.0] - 2026-12-28

### Added
- **macOS (Apple Silicon) Distribution**: Official `arm64` `.dmg` packaging, ad-hoc / local certificate codesigning during bundling, and macOS `ScreenCaptureKit` system audio & screen capture support.
- **Screen Area OCR & Translation**: Shortcut (`Ctrl+Alt+T` / `⌘⌥T`) and toolbar action to select a screen region, recognize text locally with PP-OCRv6 small (`rten` ONNX), preserve paragraph and table structure, and translate side-by-side.
- **Idle & Long-Recording Guards**: Automatically pauses live transcription when hidden for 10 minutes or untouched for 65 minutes while not recording; prompts hourly during long recordings without stopping capture.

### Changed
- Strip build machine `$HOME` paths from compiled Rust binaries (`--remap-path-prefix`) outside CI.
- Improved result window placement to stay clear of the Windows taskbar, typewriter pacing on slower PCs, and detailed model download failure diagnostics with browser download fallback.

## [0.4.0] - 2026-12-26

### Added
- **Rust + Tauri v2 Architecture**: Complete migration from Electron to a native Rust + Tauri v2 backend and lightweight vanilla TypeScript frontend.
- **Speaker Diarization**: Local speaker change detection powered by NVIDIA Nemotron-3-Diarization (`gguf`) to split captions and transcript segments when speakers switch.
- **AI Prompt Copy (`✨`)**: Copy ready-to-paste meeting minutes, summary, or proofreading prompts bundled with the timestamped transcript.
- **Automated Hardware Model Selection (`autoselect`)**: Benchmarks a 10-second audio clip on first run to choose between Cohere Transcribe 2 Standard and Nano automatically.
- **Windows CI & Automated Releases**: GitHub Actions workflows to build, smoke-test (NSIS install/launch/uninstall + portable zip), and publish Windows release assets.

### Changed
- Reworked `"mix"` (Mic + PC Audio) meeting mixer with cross-correlation echo suppression, lookahead voice onset preservation, and raw-vs-denoised dual stream handling.
- Isolated `llama.cpp` translation engine into a dedicated `--mt-worker` child process managed by `ComputeScheduler`.

## [0.3.2] - 2026-12-20

### Added
- Automatic spoken/translation language pair flipping so source and target languages never collide.
- Active ASR model name display in the status footer and Windows Visual C++ Redistributable version check.

## [0.3.1] - 2026-12-19

### Fixed
- Reconnect stalled or slow (< ~8.5 KB/s for 30 s) model downloads automatically and fix retry counter tracking.

## [0.3.0] - 2026-12-18

### Added
- Upgraded speech recognition to **Cohere Transcribe 2** (`2B`) and added selectable **Cohere Transcribe 2 Nano** (`450M`) lightweight model.

## [0.2.1] - 2026-12-16

### Fixed
- Prevent shutdown crash when status updates fire after window destruction.

## [0.2.0] - 2026-12-15

### Added
- Unprocessed Windows system audio loopback capture, Mic + PC audio mix mode, and in-app audio input level/playback tester in Settings.

## [0.1.0] - 2026-12-13

### Added
- Initial public release of Enaga under the MIT License with offline transcription, live captions, and local translation.
