# Development Guide

## 1. Prerequisites

- **Node.js**: v24 or newer (`npm` included)
- **Rust**: `1.89` or newer via [`rustup`](https://rustup.rs/) with `rustfmt` and `clippy`:
  ```bash
  rustup component add rustfmt clippy
  ```
- **Platform SDKs**:
  - **macOS**: macOS 13+ on Apple Silicon (`arm64`) and Xcode Command Line Tools (`xcode-select --install`, required for `cc` to compile `src-tauri/src/macos_sck.m` against `ScreenCaptureKit` and `codesign`).
  - **Windows**: Windows 10/11 (x64), Visual Studio Build Tools (Desktop development with C++), and WebView2 Runtime.

---

## 2. Local Setup & Running

```bash
npm install
npm start
```

What `npm start` (`npm run tauri:dev`) does under the hood:
1. **`npm run build:ui`**: Compiles `src/renderer/*.ts` → `dist/renderer/*.js` (`tsc -p tsconfig.renderer.json`) and copies `src/static/*` → `dist/renderer/` (`scripts/copy-static.mjs`).
2. **`node scripts/stage-natives.mjs`**: Copies platform native inference libraries from `node_modules/@transcribe-cpp/*` and `node_modules/@node-llama-cpp/*` into `src-tauri/natives/` (on macOS, adds `@loader_path` rpath and ad-hoc signs `.dylib` files).
3. **`node scripts/cargo.mjs run`**: Discovers `cargo` (from `~/.cargo/bin` or Homebrew `rustup`) and launches the Tauri application.

> **UI-only edits**: Because there is no hot-reload dev server, re-run `npm run build:ui` and reload the WebView (or restart `npm start`) after editing files in `src/renderer/` or `src/static/`.

---

## 3. Build & Helper Scripts

| Script | Purpose |
|---|---|
| `npm run build:ui` | Compile TypeScript renderer and copy static HTML/CSS assets to `dist/renderer/` |
| `npm run typecheck` | Type-check `src/renderer/**/*.ts` without emitting files |
| `npm run fmt:rust` | Format all Rust files in `src-tauri/` with `rustfmt` |
| `npm run lint:rust` | Check Rust formatting and run `cargo clippy --all-targets -- -D warnings` |
| `npm run lint` | Run both `typecheck` and `lint:rust` |
| `npm test` | Build UI and run Node unit tests in `test/*.test.mjs` |
| `npm run test:rust` | Build UI, stage natives, and run `cargo test` |
| `npm run tauri:package` | Build optimized release bundles via `scripts/tauri.mjs` and collect outputs into `release/` via `scripts/package-rust.mjs` |

---

## 4. Coding Conventions

- **TypeScript (`src/renderer/`)**:
  - Vanilla TypeScript (`strict: true`, target `ES2022`). Keep `devDependencies` minimal.
  - Always write `.js` extensions in relative imports (`import { ... } from './types.js'`).
  - Keep pure logic (utterance joining, speaker turn splitting, prompt formatting, idle timing, performance tracking) in standalone modules free of DOM globals so they can be tested directly by `node --test` in `test/*.test.mjs`.
- **Rust (`src-tauri/src/`)**:
  - Edition 2021, MSRV `1.89`. Note `[profile.dev.package.sha2] opt-level = 3` in `Cargo.toml` — keep it so SHA-256 verification of 1.7 GB model files stays fast in debug/dev builds.
  - `src-tauri/build.rs` creates empty `../dist/renderer` and `natives/.keep` placeholders if missing, allowing `cargo check` and `cargo clippy` to run on a clean checkout before `stage-natives.mjs`.
- **Custom Data Directory**:
  - Set `ENAGA_USER_DATA=/tmp/enaga-dev` when testing first-run onboarding, model downloads, or crash recovery without touching your real `%APPDATA%\Enaga` or `~/Library/Application Support/Enaga` data.

---

## 5. Troubleshooting

- **`cargo` or `rustfmt` not found on macOS with Homebrew `rustup`**: Use `node scripts/cargo.mjs ...` or add `/opt/homebrew/opt/rustup/bin` (or `~/.cargo/bin`) to `PATH`.
- **macOS Screen / System Audio permission resets after every rebuild**: By default, ad-hoc signing changes code identity on each binary rebuild. Create a self-signed Code Signing certificate named `Enaga Local Signing` in Keychain Access; `scripts/tauri.mjs` detects it automatically and signs builds consistently so macOS TCC permissions persist.
- **Native library load failures in tests**: Run `node scripts/stage-natives.mjs` at least once after `npm install` (automatic when using `npm run test:rust` or `npm start`).
