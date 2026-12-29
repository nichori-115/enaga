// Copies the platform's native inference shared libraries (transcribe.cpp + llama.cpp)
// into src-tauri/natives/ so `tauri build` bundles them cleanly without Electron or Node addons.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const targetArg = process.env.TAURI_ENV_TARGET_TRIPLE || process.argv[2] || '';
const isWin = targetArg ? targetArg.includes('windows') : process.platform === 'win32';
const isMac = targetArg ? targetArg.includes('apple-darwin') : process.platform === 'darwin';

const outRoot = path.join('src-tauri', 'natives');
fs.rmSync(outRoot, { recursive: true, force: true });
fs.mkdirSync(path.join(outRoot, 'transcribe'), { recursive: true });
fs.mkdirSync(path.join(outRoot, 'llama'), { recursive: true });

function copySharedLibs(srcDir, destDir) {
  if (!fs.existsSync(srcDir)) return 0;
  fs.mkdirSync(destDir, { recursive: true });
  let count = 0;
  for (const entry of fs.readdirSync(srcDir, { withFileTypes: true })) {
    if (!entry.isFile()) continue;
    const lower = entry.name.toLowerCase();
    // Skip Node N-API addons (.node), import libs (.lib), and unused llama-common helper library
    if (lower.endsWith('.node') || lower.endsWith('.lib') || lower.includes('llama-common')) continue;
    if (
      lower.endsWith('.dylib') ||
      lower.endsWith('.dll') ||
      lower.endsWith('.so') ||
      lower === 'contract.json'
    ) {
      const dst = path.join(destDir, entry.name);
      fs.copyFileSync(path.join(srcDir, entry.name), dst);
      if (isMac && process.platform === 'darwin' && (lower.endsWith('.dylib') || lower.endsWith('.so'))) {
        try {
          execFileSync('install_name_tool', ['-add_rpath', '@loader_path', dst], { stdio: 'ignore' });
          execFileSync('codesign', ['-f', '-s', '-', dst], { stdio: 'ignore' });
        } catch { /* @loader_path already present */ }
      }
      count++;
    }
  }
  return count;
}

if (isMac) {
  const trCount = copySharedLibs(
    path.join('node_modules', '@transcribe-cpp', 'darwin-arm64-metal'),
    path.join(outRoot, 'transcribe'),
  );
  const llCount = copySharedLibs(
    path.join('node_modules', '@node-llama-cpp', 'mac-arm64-metal', 'bins', 'mac-arm64-metal'),
    path.join(outRoot, 'llama'),
  );
  console.log(`staged macOS natives: transcribe=${trCount}, llama=${llCount}`);
} else if (isWin) {
  const trCount = copySharedLibs(
    path.join('node_modules', '@transcribe-cpp', 'win32-x64-cpu-vulkan'),
    path.join(outRoot, 'transcribe'),
  );
  const llVkCount = copySharedLibs(
    path.join('node_modules', '@node-llama-cpp', 'win-x64-vulkan', 'bins', 'win-x64-vulkan'),
    path.join(outRoot, 'llama-vulkan'),
  );
  const llCpuCount = copySharedLibs(
    path.join('node_modules', '@node-llama-cpp', 'win-x64', 'bins', 'win-x64'),
    path.join(outRoot, 'llama'),
  );
  console.log(`staged Windows natives: transcribe=${trCount}, llama-vulkan=${llVkCount}, llama-cpu=${llCpuCount}`);
}
