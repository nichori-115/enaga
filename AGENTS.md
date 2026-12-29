# AGENTS.md

Repository conventions and working rules for AI coding agents and contributors working on **Enaga（エナガ）**.

## Overview

Enaga is a fully offline desktop speech-to-text, live captioning, simultaneous translation, and screen-area OCR translation app built with **Rust + Tauri v2** and **vanilla TypeScript** (no UI framework, no JS bundler).

- **Platforms**: Windows 10/11 (x64), macOS 13+ (Apple Silicon `arm64`)
- **Rust MSRV**: `1.89` (`src-tauri/Cargo.toml`)
- **Node.js**: `24` recommended (used in CI)

## Directory Layout

- `src/renderer/` — TypeScript frontend modules compiled directly to `dist/renderer/*.js` by `tsc`
- `src/static/` — Static HTML/CSS/Worklet assets (`index.html`, `ocr.html`, `snip.html`, `styles.css`, `recorder-worklet.js`) copied into `dist/renderer/`
- `src-tauri/` — Rust backend, Tauri v2 config, Objective-C `ScreenCaptureKit` bridge (`src/macos_sck.m`), and embedded assets (`assets/`)
- `scripts/` — Cross-platform Node build helpers (`cargo.mjs`, `tauri.mjs`, `stage-natives.mjs`, `copy-static.mjs`, `package-rust.mjs`)
- `test/` — Frontend unit tests (`node --test test/*.test.mjs`) importing compiled modules from `dist/renderer/`
- `resources/` — Bundled static resources (`DISCLAIMER.txt`, `enaga.config.example.json`)
- `docs/` — Developer documentation (`architecture.md`, `development.md`, `testing.md`, `release.md`, `decisions.md`)

## Common Commands

```bash
npm install           # Install JS dev tooling and prebuilt native inference packages
npm start             # Build UI, stage native shared libraries, and run Tauri in dev mode
npm run lint          # Run tsc --noEmit, cargo fmt --check, and cargo clippy (-D warnings)
npm run fmt:rust      # Format Rust code with cargo fmt
npm test              # Build UI and run TypeScript unit tests (node:test)
npm run test:rust     # Build UI, stage natives, and run Rust unit + integration tests
npm run tauri:package # Build release installers/bundles into release/
```

> Always invoke Cargo and Tauri via `npm run ...` or `node scripts/cargo.mjs` / `node scripts/tauri.mjs` so `~/.cargo/bin` and Homebrew `rustup` toolchains are discovered consistently.

## Critical Architectural Rules

1. **Bundlerless ES Modules (`src/renderer/`)**:
   - There is no Vite/Webpack/esbuild step. `tsc -p tsconfig.renderer.json` emits one `.js` file per `.ts` file into `dist/renderer/`.
   - **Always include the `.js` extension** on relative TypeScript imports (e.g. `import { ensureApi } from './bridge.js';`). Omitting `.js` breaks both the Tauri WebView and `node --test`.
   - `app.ts`, `ocr.ts`, and `snip.ts` are direct `<script type="module">` entry points referenced by `src/static/*.html`. Keep their output filenames intact.
2. **Native Inference Libraries (`src-tauri/natives/`)**:
   - `transcribe-cpp` and `node-llama-cpp` are listed in `package.json` **only** to fetch prebuilt native shared libraries (`.dll` / `.dylib` / `contract.json`).
   - `scripts/stage-natives.mjs` copies those shared libraries into `src-tauri/natives/{transcribe,llama,llama-vulkan}` and strips Node `.node` addons. Rust loads them dynamically via `libloading`.
3. **Single Binary, Three Execution Modes (`src-tauri/src/main.rs`)**:
   - **Default (no CLI args)**: Starts the Tauri v2 desktop GUI (`enaga_lib::run()`).
   - **`--mt-worker`**: Runs an isolated `llama.cpp` translation worker over stdin/stdout (`mt_worker::run_worker_stdio()`) so backend crashes or GPU/driver faults cannot take down live captions or active recordings.
   - **CLI / MCP (`list`, `search`, `show`, `rename`, `minutes`, `save-minutes`, `set-meeting`, `mcp`, `--help`, `--version`)**: Handled by `outside::run()` before Tauri initializes. Gives local CLI users or MCP clients read/rename access to transcripts and read/save access to minutes **only** when explicitly enabled in settings (and not forbidden by org config).
4. **Offline-First & Privacy Invariants**:
   - Never add telemetry, cloud API calls, or external network requests for user audio, transcripts, or screen captures.
   - Network access exists strictly in `download.rs` for fetching open-weight AI models (verified by SHA-256 against `models.rs` unless overridden by an organization mirror URL).
5. **Preserve Tauri IPC Compatibility**:
   - Frontend calls Tauri commands via `src/renderer/bridge.ts`. When refactoring Rust commands, preserve command function names and serde payload shapes (`camelCase` where configured).
6. **Recording Format (`src-tauri/src/format.rs`)**:
   - Before changing what `meta.json` holds, follow "Changing the recording format" in `docs/architecture.md`: new version, one migration step, one sample file. Never try migrations on real recordings.
7. **Protect Internal / Company Documentation**:
   - Never commit or copy secrets/company-specific details from `README.internal.md`, `*.internal.md`, `docs/internal/`, or `enaga.config.json`. Keep public docs generic.

## Before Committing

- Run `npm run lint`, `npm test`, and `npm run test:rust`.
- Keep commits focused and independently reversible, especially when touching real-time audio capture (`src-tauri/src/audio/`, `src/renderer/audio.ts`), utterance joining (`utterance.ts`), or Tauri IPC commands (`src-tauri/src/commands/`).
