#!/usr/bin/env node
// Build the Windows Desktop RC: Electron app + matching Runtime, an NSIS
// per-user installer, and a manifest of the exact bytes and identities.
//
// This is a packaging step, not a second product. It reuses the same layout as
// the macOS script: the Runtime ships beside the app and `main.cjs` resolves it
// from `process.resourcesPath`, never from PATH. Signing is reported, never
// guessed: without a real Authenticode certificate the installer stays an
// unsigned local RC and must not be described as a release.
import { createHash } from 'node:crypto';
import { execFileSync, spawnSync } from 'node:child_process';
import {
  copyFileSync, cpSync, existsSync, mkdirSync, readFileSync, readdirSync,
  rmSync, statSync, writeFileSync,
} from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { packager } from '@electron/packager';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '../../../..');
const DESKTOP = path.join(ROOT, 'products/codeleveler/desktop');
const args = process.argv.slice(2);
const option = name => {
  const index = args.indexOf(name);
  return index >= 0 ? args[index + 1] : undefined;
};
const sha = file => createHash('sha256').update(readFileSync(file)).digest('hex');
const run = (command, argv, options = {}) =>
  execFileSync(command, argv, { encoding: 'utf8', ...options }).trim();

if (process.platform !== 'win32') {
  throw new Error('this packaging script builds the Windows RC only');
}

const cargoVersion = /^version\s*=\s*"([^"]+)"/m.exec(readFileSync(path.join(ROOT, 'Cargo.toml'), 'utf8'))?.[1];
if (!cargoVersion) throw new Error('cannot resolve the product version from Cargo.toml');

// The next patch pre-release, not the already-published version. An RC must
// never reuse the identity of a public release, and v<version> is refused below
// if it already exists as a tag.
const nextPatch = cargoVersion.replace(/^(\d+)\.(\d+)\.(\d+).*$/, (_, major, minor, patch) => `${major}.${minor}.${Number(patch) + 1}`);
const version = option('--version') ?? `${nextPatch}-r6b.1`;
// Offline packaging may point at a local directory containing the exact
// electron-v<version>-win32-x64.zip previously validated from the official
// release cache. The default path still downloads and verifies SHASUMS256.
const electronZipDir = option('--electron-zip-dir') ?? process.env.LEVELER_ELECTRON_ZIP_DIR;
if (!/^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$/.test(version)) {
  throw new Error(`'${version}' is not MAJOR.MINOR.PATCH with an optional pre-release suffix`);
}
if (version === cargoVersion) {
  throw new Error(`refusing to package the published version ${cargoVersion}; pass a candidate --version`);
}
try {
  const tagged = run('git', ['tag', '--list', `v${version}`], { cwd: ROOT });
  if (tagged) throw new Error(`refusing to package tag v${version}; choose a new candidate version`);
} catch (error) {
  if (/refusing/.test(String(error.message))) throw error;
  // Git is an input to provenance, not a packaging prerequisite.
}

const binary = path.resolve(option('--binary') ?? path.join(ROOT, 'target/release/leveler.exe'));
const out = path.resolve(option('--out') ?? path.join(ROOT, 'target/desktop-rc-windows'));
const installerDir = path.join(out, 'installer');
if (!existsSync(binary)) throw new Error(`release runtime missing: ${binary}`);
const binaryDir = path.dirname(binary);
const confineSource = path.join(binaryDir, 'leveler-confine.exe');
if (!existsSync(confineSource)) {
  throw new Error(`write-confinement launcher missing: ${confineSource} (build leveler-win-confine)`);
}

const runtimeVersion = run(binary, ['--version']);
const runtimeHash = sha(binary);
const computerName = 'leveler-computer-use.exe';
const computerSource = path.join(path.dirname(binary), computerName);
const computerVersion = run(computerSource, ['--version']);
if (computerVersion !== `leveler-computer-use ${cargoVersion}`) throw new Error(`component version mismatch: ${computerVersion}`);
const computerHash = sha(computerSource);
const confineHash = sha(confineSource);
const runtimeDirty = runtimeVersion.includes('UNTRUSTED');
// The MSVC-built Runtime imports VCRUNTIME140.dll; Windows ships the UCRT but
// not that DLL. Shipping it app-locally is the difference between a clean
// Windows profile and "works on a developer machine with the VC redist".
function findVcruntime() {
  const redistCandidates = root => {
    if (!existsSync(root)) return [];
    const found = [];
    const direct = path.join(root, 'x64', 'Microsoft.VC143.CRT', 'vcruntime140.dll');
    if (existsSync(direct)) found.push(direct);
    for (const entry of readdirSync(root, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      const child = path.join(root, entry.name);
      const childDirect = path.join(child, 'x64', 'Microsoft.VC143.CRT', 'vcruntime140.dll');
      if (existsSync(childDirect)) found.push(childDirect);
      const redist = path.join(child, 'VC', 'Redist', 'MSVC');
      if (existsSync(redist)) found.push(...redistCandidates(redist));
    }
    return found;
  };
  const roots = [];
  if (process.env.VCToolsRedistDir) roots.push(process.env.VCToolsRedistDir);
  const vswhere = 'C:/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe';
  if (existsSync(vswhere)) {
    try {
      const install = run(vswhere, ['-latest', '-products', '*', '-property', 'installationPath']);
      if (install) roots.push(path.join(install, 'VC', 'Redist', 'MSVC'));
    } catch { /* fall back to the default layouts below */ }
  }
  roots.push('C:/Program Files/Microsoft Visual Studio/2022', 'C:/Program Files (x86)/Microsoft Visual Studio/2022');
  for (const root of roots) {
    const found = redistCandidates(root);
    if (found.length) return found[0];
  }
  return undefined;
}
const vcruntime = findVcruntime();
if (!vcruntime) {
  throw new Error('vcruntime140.dll was not found in a Visual Studio redistributable; the Runtime would not start on a clean Windows install');
}
const numericVersion = (() => {
  const [core, prerelease = ''] = version.split('-');
  const parts = core.split('.').map(Number);
  const prereleaseNumber = /\d+/.exec(prerelease)?.[0];
  return [...parts, prereleaseNumber ? Number(prereleaseNumber) : 0].join('.');
})();
const electronVersion = JSON.parse(readFileSync(path.join(DESKTOP, 'package.json'), 'utf8')).devDependencies.electron;

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });

// ── Icon ────────────────────────────────────────────────────────────────────
// ICO entries carry the original PNG bytes (Vista+ accepts PNG-compressed
// entries), so the packaging path needs no image conversion dependency.
function icoFromPngs(entries) {
  const header = Buffer.alloc(6);
  header.writeUInt16LE(0, 0); header.writeUInt16LE(1, 2); header.writeUInt16LE(entries.length, 4);
  const directory = Buffer.alloc(16 * entries.length);
  let offset = 6 + directory.length;
  entries.forEach(({ size, png }, index) => {
    const at = index * 16;
    directory.writeUInt8(size >= 256 ? 0 : size, at);
    directory.writeUInt8(size >= 256 ? 0 : size, at + 1);
    directory.writeUInt8(0, at + 2); directory.writeUInt8(0, at + 3);
    directory.writeUInt16LE(1, at + 4); directory.writeUInt16LE(32, at + 6);
    directory.writeUInt32LE(png.length, at + 8); directory.writeUInt32LE(offset, at + 12);
    offset += png.length;
  });
  return Buffer.concat([header, directory, ...entries.map(entry => entry.png)]);
}
const iconSizes = [16, 32, 64, 128, 256];
const icon = path.join(out, 'CodeLeveler.ico');
writeFileSync(icon, icoFromPngs(iconSizes.map(size => ({
  size,
  png: readFileSync(path.join(ROOT, `assets/brand/codeleveler-desktop-icon-${size}.png`)),
}))));

// ── Runtime bundled beside the app ──────────────────────────────────────────
const runtimeStage = path.join(out, 'runtime');
mkdirSync(runtimeStage);
const stagedRuntime = path.join(runtimeStage, 'leveler.exe');
const stagedConfine = path.join(runtimeStage, 'leveler-confine.exe');
const stagedVcruntime = path.join(runtimeStage, 'vcruntime140.dll');
copyFileSync(binary, stagedRuntime);
copyFileSync(computerSource, path.join(runtimeStage, computerName));
copyFileSync(path.join(ROOT, 'vendor/cua-driver/LICENSE.md'), path.join(runtimeStage, 'CUA-LICENSE.md'));
copyFileSync(path.join(ROOT, 'vendor/cua-driver/THIRD_PARTY_NOTICES.md'), path.join(runtimeStage, 'CUA-NOTICES.md'));
copyFileSync(confineSource, stagedConfine);
copyFileSync(vcruntime, stagedVcruntime);

// ── Electron bundle ─────────────────────────────────────────────────────────
await packager({
  dir: DESKTOP,
  out,
  name: 'CodeLeveler',
  appBundleId: 'com.codeleveler.desktop',
  appVersion: version,
  buildVersion: numericVersion,
  appCopyright: 'Copyright © 2026 CodeLeveler',
  icon,
  platform: 'win32',
  arch: 'x64',
  overwrite: true,
  prune: true,
  asar: false,
  ...(electronZipDir ? { electronZipDir: path.resolve(electronZipDir) } : {}),
  extraResource: [runtimeStage],
  win32metadata: {
    CompanyName: 'CodeLeveler',
    FileDescription: 'CodeLeveler Desktop',
    InternalName: 'CodeLeveler',
    OriginalFilename: 'CodeLeveler.exe',
    ProductName: 'CodeLeveler',
  },
  ignore: [
    /^\/scripts($|\/)/,
    /^\/test($|\/)/,
    /^\/README\.md$/,
    /^\/package-lock\.json$/,
    /^\/tsconfig\.json$/,
    /^\/eslint\.config\.mjs$/,
  ],
});
const packagedRoot = path.join(out, 'CodeLeveler-win32-x64');
const appExe = path.join(packagedRoot, 'CodeLeveler.exe');
if (!existsSync(appExe)) throw new Error('packager did not produce CodeLeveler.exe');
const resources = path.join(packagedRoot, 'resources');

// electron-builder reads the packaged app's own metadata with --prepackaged;
// set the candidate identity there too so app.getVersion() and the installer
// name agree with the manifest.
const packagedPackageJson = path.join(resources, 'app/package.json');
const appPackage = JSON.parse(readFileSync(packagedPackageJson, 'utf8'));
appPackage.version = version;
appPackage.productName = 'CodeLeveler';
appPackage.description = 'CodeLeveler Desktop';
appPackage.author = { name: 'CodeLeveler' };
writeFileSync(packagedPackageJson, `${JSON.stringify(appPackage, null, 2)}\n`);

// The renderer and protocol handler resolve this sibling from
// Resources/app/src/../../../packages, which is the application root's
// `packages` directory on Windows (Contents/packages in the macOS bundle).
const packagedPackages = path.join(packagedRoot, 'packages');
mkdirSync(packagedPackages, { recursive: true });
cpSync(
  path.join(DESKTOP, '../packages/conversation-presentation'),
  path.join(packagedPackages, 'conversation-presentation'),
  { recursive: true },
);

const bundledRuntime = path.join(resources, 'runtime/leveler.exe');
const bundledConfine = path.join(resources, 'runtime/leveler-confine.exe');
const bundledVcruntime = path.join(resources, 'runtime/vcruntime140.dll');
const bundledComputer = path.join(resources, 'runtime', computerName);
if (sha(bundledComputer) !== computerHash || run(bundledComputer, ['--version']) !== computerVersion) {
  throw new Error('packaged Leveler Computer Use differs from build');
}
const checks = {
  computer_use: { version: computerVersion, sha256: computerHash },
  runtime_present: existsSync(bundledRuntime),
  runtime_version: existsSync(bundledRuntime) ? run(bundledRuntime, ['--version']) : null,
  runtime_matches_input: existsSync(bundledRuntime) ? sha(bundledRuntime) === runtimeHash : false,
  confine_present: existsSync(bundledConfine),
  confine_matches_input: existsSync(bundledConfine) ? sha(bundledConfine) === confineHash : false,
  vcruntime_present: existsSync(bundledVcruntime),
  vcruntime_vendored: existsSync(bundledVcruntime) ? sha(bundledVcruntime) === sha(vcruntime) : false,
  conversation_package: existsSync(path.join(packagedPackages, 'conversation-presentation/conversation.mjs')),
  marked: existsSync(path.join(resources, 'app/node_modules/marked/lib/marked.esm.js')),
  xterm: existsSync(path.join(resources, 'app/node_modules/@xterm/xterm/lib/xterm.mjs')),
  app_main: existsSync(path.join(resources, 'app/src/main.cjs')),
  packaged_version: JSON.parse(readFileSync(packagedPackageJson, 'utf8')).version,
};
// The launcher is the Windows write-confinement boundary; prove the packaged
// copy still wraps a real child and propagates its exit status.
const confineProbe = spawnSync(bundledConfine, [
  '--', path.join(process.env.SystemRoot ?? 'C:/Windows', 'System32/cmd.exe'), '/d', '/c', 'exit', '23',
], { encoding: 'utf8' });
checks.confine_exit = confineProbe.status;
if (confineProbe.status !== 23) {
  throw new Error(`packaged leveler-confine.exe did not propagate exit 23: ${confineProbe.status} ${confineProbe.stderr ?? ''}`);
}
if (checks.runtime_version !== runtimeVersion || !checks.runtime_matches_input || !checks.confine_matches_input || !checks.vcruntime_vendored) {
  throw new Error('the bundled runtime does not match the release input');
}
if (!checks.conversation_package || !checks.marked || !checks.xterm || !checks.app_main) {
  throw new Error(`packaged bundle is incomplete: ${JSON.stringify(checks, null, 2)}`);
}
if (checks.packaged_version !== version) {
  throw new Error(`packaged version ${checks.packaged_version} != requested ${version}`);
}

// ── Version identity and signature state ────────────────────────────────────
const psQuote = value => value.replaceAll("'", "''");
const versionInfo = JSON.parse(execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
  `$v=(Get-Item -LiteralPath '${psQuote(appExe)}').VersionInfo; [ordered]@{FileVersion=$v.FileVersion;ProductVersion=$v.ProductVersion;ProductName=$v.ProductName;CompanyName=$v.CompanyName;FileDescription=$v.FileDescription;OriginalFilename=$v.OriginalFilename} | ConvertTo-Json -Compress`], { encoding: 'utf8' }));
const signing = file => {
  try {
    return JSON.parse(execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
      `$s=Get-AuthenticodeSignature -LiteralPath '${psQuote(file)}'; [ordered]@{status=$s.Status.ToString();subject=$s.SignerCertificate.Subject;thumbprint=$s.SignerCertificate.Thumbprint} | ConvertTo-Json -Compress`], { encoding: 'utf8' }));
  } catch (error) {
    return { status: 'UNKNOWN', detail: String(error.stderr || error.message).trim() };
  }
};

// ── NSIS per-user installer ─────────────────────────────────────────────────
const builderConfig = path.join(out, 'electron-builder.json');
writeFileSync(builderConfig, JSON.stringify({
  appId: 'com.codeleveler.desktop',
  productName: 'CodeLeveler',
  copyright: 'Copyright © 2026 CodeLeveler',
  electronVersion,
  // With --prepackaged, electron-builder reads the project package.json for
  // its app metadata. Without this override the installer is named and stamped
  // 0.1.0 even though the bundled app is the candidate version.
  extraMetadata: { version, productName: 'CodeLeveler' },
  directories: { output: installerDir },
  win: {
    icon,
    signAndEditExecutable: false,
    verifyUpdateCodeSignature: false,
    target: [{ target: 'nsis', arch: ['x64'] }],
  },
  nsis: {
    oneClick: false,
    perMachine: false,
    allowElevation: false,
    allowToChangeInstallationDirectory: true,
    createDesktopShortcut: true,
    createStartMenuShortcut: true,
    shortcutName: 'CodeLeveler',
    uninstallDisplayName: 'CodeLeveler',
    deleteAppDataOnUninstall: false,
    differentialPackage: false,
    runAfterFinish: false,
    installerIcon: icon,
    uninstallerIcon: icon,
    artifactName: `CodeLeveler-${version}-Windows-x64-Setup.\${ext}`,
  },
}, null, 2));
const builderCli = path.join(DESKTOP, 'node_modules/electron-builder/cli.js');
if (!existsSync(builderCli)) throw new Error('electron-builder is not installed');
execFileSync(process.execPath, [
  builderCli, '--win', 'nsis', '--x64', '--prepackaged', packagedRoot,
  '--config', builderConfig, '--publish', 'never',
], { cwd: DESKTOP, stdio: 'inherit' });

const setup = readdirSync(installerDir).filter(name => name.endsWith('.exe') && !name.endsWith('.blockmap'));
if (setup.length !== 1) throw new Error(`expected one installer, found: ${setup.join(', ') || 'none'}`);
const installer = path.join(installerDir, setup[0]);
if (!setup[0].includes(version)) {
  throw new Error(`installer name '${setup[0]}' does not carry the candidate version ${version}`);
}
const installerHash = sha(installer);
const installerVersionInfo = JSON.parse(execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
  `$v=(Get-Item -LiteralPath '${installer.replaceAll("'", "''")}').VersionInfo; [ordered]@{FileVersion=$v.FileVersion;ProductVersion=$v.ProductVersion;ProductName=$v.ProductName;FileDescription=$v.FileDescription} | ConvertTo-Json -Compress`], { encoding: 'utf8' }));
const installerSigning = signing(installer);
const appSigning = signing(appExe);

const manifest = {
  product: 'CodeLeveler Desktop',
  candidate: true,
  version,
  runtime_version: runtimeVersion,
  source: {
    head: run('git', ['rev-parse', 'HEAD'], { cwd: ROOT }),
    // The runtime may have been built before later docs/script commits. Keep
    // the revision it actually reports so the artifact is verifiable.
    build_commit: /\(([0-9a-f]{12})(?:-dirty)?\)/.exec(runtimeVersion)?.[1] ?? null,
    dirty: run('git', ['status', '--porcelain'], { cwd: ROOT }).split('\n').filter(Boolean).length,
  },
  built_at: new Date().toISOString(),
  host: { os: os.version(), arch: process.arch, node: process.version },
  runtime: {
    path: binary, sha256: runtimeHash, version: runtimeVersion, dirty: runtimeDirty,
    confine_path: confineSource, confine_sha256: confineHash,
    vcruntime: { source: vcruntime, sha256: sha(vcruntime), version: JSON.parse(execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
      `$v=(Get-Item -LiteralPath '${vcruntime.replaceAll("'", "''")}').VersionInfo; [ordered]@{FileVersion=$v.FileVersion;ProductName=$v.ProductName} | ConvertTo-Json -Compress`], { encoding: 'utf8' })) },
  },
  checks: { ...checks, version_info: versionInfo },
  signing: { app: appSigning, installer: installerSigning, certificate_present: false, notarized: false },
  artifacts: {
    app: { path: appExe, sha256: sha(appExe) },
    installer: { path: installer, sha256: installerHash, size: statSync(installer).size, version_info: installerVersionInfo },
  },
};
writeFileSync(path.join(out, 'manifest.json'), JSON.stringify(manifest, null, 2));
console.log(JSON.stringify(manifest, null, 2));
