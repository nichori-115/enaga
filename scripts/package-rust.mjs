// Collects `tauri build` installer outputs into release/ with clean filenames,
// and also produces the portable Windows .zip alongside the NSIS Setup.exe installer.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const pkg = JSON.parse(fs.readFileSync('package.json', 'utf8'));
const version = pkg.version;
const nativesSrc = path.join('src-tauri', 'natives');
const bundleRoot = path.join('src-tauri', 'target', 'release', 'bundle');
fs.mkdirSync('release', { recursive: true });
/** Nothing is packaged that names a person or shows a home folder; an installer cannot be searched, its program can. */
const audit = (...built) => execFileSync(process.execPath, ['scripts/audit-private.mjs', ...built], { stdio: 'inherit' });

if (process.platform === 'win32') {
  // 1) NSIS Installer -> release/Enaga Setup <version>.exe
  const nsisDir = path.join(bundleRoot, 'nsis');
  if (fs.existsSync(nsisDir)) {
    const setupExe = fs.readdirSync(nsisDir).find((f) => f.includes(`_${version}_`) && f.toLowerCase().endsWith('.exe'));
    if (setupExe) {
      const destSetup = path.join('release', `Enaga Setup ${version}.exe`);
      fs.copyFileSync(path.join(nsisDir, setupExe), destSetup);
      console.log(`Packaged Windows NSIS installer: ${destSetup}`);
    }
  }

  // 2) Portable folder + .zip -> release/Enaga-<version>-win-x64-portable.zip
  const exeSrc = path.join('src-tauri', 'target', 'release', 'enaga.exe');
  if (fs.existsSync(exeSrc)) {
    audit(exeSrc, nativesSrc);
    const folderName = `Enaga-${version}-win-x64`;
    const outDir = path.join('release', folderName);
    const zipPath = path.join('release', `${folderName}-portable.zip`);

    fs.rmSync(outDir, { recursive: true, force: true });
    fs.rmSync(zipPath, { force: true });
    fs.mkdirSync(outDir, { recursive: true });

    fs.copyFileSync(exeSrc, path.join(outDir, 'Enaga.exe'));
    fs.cpSync(nativesSrc, path.join(outDir, 'natives'), { recursive: true });
    fs.copyFileSync(
      path.join('resources', 'enaga.config.example.json'),
      path.join(outDir, 'enaga.config.example.json'),
    );

    execFileSync('tar', ['-a', '-cf', `${folderName}-portable.zip`, folderName], {
      cwd: 'release',
      stdio: 'inherit',
    });
    console.log(`Packaged Windows portable archive: ${zipPath}`);
  }
} else if (process.platform === 'darwin') {
  // 1) .app bundle -> release/Enaga.app
  const builtApp = path.join(bundleRoot, 'macos', 'Enaga.app');
  if (fs.existsSync(builtApp)) {
    audit(builtApp);
    const destApp = path.join('release', 'Enaga.app');
    fs.rmSync(destApp, { recursive: true, force: true });
    execFileSync('ditto', [builtApp, destApp]);
    execFileSync('codesign', ['--verify', '--deep', '--strict', destApp], { stdio: 'inherit' });
    console.log(`Packaged macOS app: ${destApp}`);
  }

  // 2) .dmg installer -> release/Enaga-<version>-arm64.dmg
  const dmgDir = path.join(bundleRoot, 'dmg');
  if (fs.existsSync(dmgDir)) {
    const dmgFile = fs.readdirSync(dmgDir).find((f) => f.includes(`_${version}_`) && f.toLowerCase().endsWith('.dmg'));
    if (dmgFile) {
      const destDmg = path.join('release', `Enaga-${version}-arm64.dmg`);
      fs.copyFileSync(path.join(dmgDir, dmgFile), destDmg);
      console.log(`Packaged macOS DMG installer: ${destDmg}`);
    }
  }
}
