# Release Procedure

Enaga ships prebuilt installers/packages for **Windows 10/11 (x64)** and **macOS 13+ (Apple Silicon `arm64`)** via GitHub Releases. AI model weights are downloaded on demand from Hugging Face and are **not** bundled inside the installers.

## 1. Version Bump Checklist

Update the version number identically in all three files (plus lockfile):

1. `package.json` (`"version": "x.y.z"`)
2. `src-tauri/Cargo.toml` (`version = "x.y.z"`)
3. `src-tauri/tauri.conf.json` (`"version": "x.y.z"`)
4. Update `CHANGELOG.md` with the new version section and release date.
5. Run `npm install --package-lock-only` and `node scripts/cargo.mjs check --manifest-path src-tauri/Cargo.toml` so `package-lock.json` and `src-tauri/Cargo.lock` match the bumped version.

---

## 2. Pre-Release Verification

Run all local checks before tagging:

```bash
npm run lint
npm test
npm run test:rust
```

Complete the manual audio/OCR checks in [`docs/testing.md`](./testing.md) on Windows and macOS.

---

## 3. Packaging Artifacts

Run `npm run tauri:package` (`node scripts/tauri.mjs build && node scripts/package-rust.mjs`). Outputs are collected in `release/`:

### Windows (`win-x64`)
- `release/Enaga Setup <x.y.z>.exe` — Per-user NSIS installer (no admin privileges required; includes Japanese/English installer strings and WebView2 bootstrapper)
- `release/Enaga-<x.y.z>-win-x64-portable.zip` — Zero-install portable archive containing `Enaga.exe`, `natives/{transcribe,llama,llama-vulkan}`, and `enaga.config.example.json`

### macOS (`arm64`)
- `release/Enaga.app` — Signed macOS application bundle (verified with `codesign --verify --deep --strict`)
- `release/Enaga-<x.y.z>-arm64.dmg` — Distributable disk image

**Build Privacy & Signing Notes (`scripts/tauri.mjs`)**:
- Outside CI, `CARGO_ENCODED_RUSTFLAGS` automatically sets `--remap-path-prefix=$HOME=~` so local username paths are never embedded in release binaries.
- On macOS, if `APPLE_SIGNING_IDENTITY` is unset, `scripts/tauri.mjs` uses the `"Enaga Local Signing"` certificate if present in Keychain, falling back to ad-hoc signing (`-`).

**Personal information (`scripts/audit-private.mjs`)**:
- `npm run lint` checks the tracked files, and packaging checks the finished app. Both fail on a hit.
- Turn on the check before every push once per clone: `git config core.hooksPath .githooks`.
- List your own names, addresses and employer, one per line, in `private-terms` inside the `.git` folder. It is never committed, and the audit does not print the terms.
- Before publishing, run `npm run audit:private -- --history` and `npm run audit:private -- release/*.dmg`. Installers (`.exe`) cannot be searched inside; packaging checks their contents beforehand.

---

## 4. Publishing a GitHub Release

1. Commit the version bump and push `main` to GitHub.
2. Create and push an annotated version tag matching `v<x.y.z>`:
   ```bash
   git tag -a vx.y.z -m "Enaga x.y.z"
   git push origin main vx.y.z
   ```
   *( Note: `.github/workflows/release.yml` verifies that the git tag `vx.y.z` matches `package.json`'s `version` and fails fast on mismatch. )*
3. **Windows Assets (Automated)**: Pushing `v*` triggers `.github/workflows/release.yml`, which runs tests, builds and smoke-tests `Enaga Setup <x.y.z>.exe` and `Enaga-<x.y.z>-win-x64-portable.zip`, computes SHA-256 hashes, and creates/updates the GitHub Release.
4. **macOS Asset**: Build `release/Enaga-<x.y.z>-arm64.dmg` on an Apple Silicon Mac (there is no macOS CI; run `npm run lint`, `npm test` and `npm run test:rust` there first), compute its SHA-256 (`shasum -a 256 "release/Enaga-<x.y.z>-arm64.dmg"`), upload it to the `vx.y.z` GitHub Release (`gh release upload vx.y.z "release/Enaga-<x.y.z>-arm64.dmg"`), and add its download entry and SHA-256 checksum to the release notes.
