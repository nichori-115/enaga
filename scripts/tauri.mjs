// Invokes the local `@tauri-apps/cli` binary while auto-discovering rustup/cargo in PATH.
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const extra = [
  path.join(os.homedir(), '.cargo', 'bin'),
  '/opt/homebrew/opt/rustup/bin',
  '/usr/local/opt/rustup/bin',
].filter((d) => fs.existsSync(d));

const sep = process.platform === 'win32' ? ';' : ':';
const env = {
  ...process.env,
  PATH: [...extra, process.env.PATH || ''].filter(Boolean).join(sep),
};

// Compiled code names its source files. Leave the home folder, and with it the user's name, out of the app.
if (!env.CI) {
  env.CARGO_ENCODED_RUSTFLAGS = `--remap-path-prefix=${os.homedir()}=~`;
}

// Sign while bundling, so that the app inside the .dmg is signed too. The same certificate every time keeps
// the macOS permissions across versions; without it, an ad-hoc signature at least makes the app valid.
if (process.platform === 'darwin' && !env.APPLE_SIGNING_IDENTITY) {
  const name = 'Enaga Local Signing';
  const known = execFileSync('security', ['find-identity', '-p', 'codesigning'], { encoding: 'utf8' });
  env.APPLE_SIGNING_IDENTITY = known.includes(`"${name}"`) ? name : '-';
  console.log(`Signing with: ${env.APPLE_SIGNING_IDENTITY === '-' ? 'ad-hoc' : name}`);
}

const bin = path.join(
  'node_modules',
  '.bin',
  process.platform === 'win32' ? 'tauri.cmd' : 'tauri',
);
const res = spawnSync(bin, process.argv.slice(2), {
  stdio: 'inherit',
  env,
  shell: process.platform === 'win32',
});
process.exit(res.status ?? 1);
