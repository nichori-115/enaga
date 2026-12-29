// Invokes `cargo` while auto-discovering Homebrew keg-only rustup or ~/.cargo/bin on macOS/Windows/Linux.
import { spawnSync } from 'node:child_process';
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

const res = spawnSync('cargo', process.argv.slice(2), { stdio: 'inherit', env });
process.exit(res.status ?? 1);
