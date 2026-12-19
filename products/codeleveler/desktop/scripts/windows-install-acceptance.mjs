// Real Windows installer acceptance: silent per-user install, launch the
// installed GUI (not the source tree), prove which Runtime it actually runs,
// exercise one real turn against a test-only SSE provider, then uninstall and
// verify user data survives.
//
// The installed app is an explicit input: --installer and --install-dir. This
// script never replaces an existing installation, never touches the real
// provider configuration, and never elevates.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';
import { existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

const option = name => {
  const index = process.argv.indexOf(name);
  return index >= 0 ? process.argv[index + 1] : undefined;
};
const installer = option('--installer') && path.resolve(option('--installer'));
const installDir = option('--install-dir') && path.resolve(option('--install-dir'));
const output = path.resolve(option('--out') ?? path.join(process.cwd(), 'test-output', 'windows-install'));
const evidence = { scope: 'installed Windows Desktop + matching Runtime + test SSE provider + silent uninstall', steps: {} };
if (!installer || !existsSync(installer)) throw new Error('--installer must name the built setup executable');
if (!installDir) throw new Error('--install-dir must name an empty, non-product directory');
if (existsSync(installDir) && statSync(installDir).isDirectory()) {
  const entries = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
    `@(Get-ChildItem -LiteralPath '${installDir.replaceAll("'", "''")}' -Force -ErrorAction SilentlyContinue).Count`], { encoding: 'utf8' }).trim();
  if (entries !== '0') throw new Error(`refusing to install over a non-empty directory: ${installDir}`);
}
mkdirSync(output, { recursive: true });
const sha = file => createHash('sha256').update(readFileSync(file)).digest('hex');
const psQuote = value => value.replaceAll("'", "''");
const ps = script => execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], { encoding: 'utf8' }).trim();
const processList = executable => {
  const raw = ps(`@(Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -eq '${psQuote(executable)}' } | Select-Object ProcessId,ParentProcessId,CommandLine) | ConvertTo-Json -Compress`);
  if (!raw) return [];
  const parsed = JSON.parse(raw);
  return Array.isArray(parsed) ? parsed : [parsed];
};

const runtime = path.join(installDir, 'resources', 'runtime', 'leveler.exe');
const parallelRuntime = path.join(installDir, 'resources', 'runtime', 'leveler-confine.exe');
const vcruntime = path.join(installDir, 'resources', 'runtime', 'vcruntime140.dll');
const appExe = path.join(installDir, 'CodeLeveler.exe');
const temporary = path.join(os.tmpdir(), `leveler-install-acceptance-${process.pid}`);
rmSync(temporary, { recursive: true, force: true });
const home = path.join(temporary, 'home');
const workspace = path.join(temporary, 'workspace');
const profile = path.join(temporary, 'profile');
const userDataMarker = path.join(profile, 'acceptance-marker.txt');
const homeMarker = path.join(home, 'acceptance-marker.txt');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(profile, { recursive: true });
await writeFile(homeMarker, `home-marker ${Date.now()}\n`);
await writeFile(path.join(workspace, 'readme.txt'), 'INSTALL_ACCEPTANCE\n');

let server;
let app;
let page;
const installStarted = Date.now();
try {
  evidence.steps.installer = { path: installer, sha256: sha(installer), unsigned: ps(`(Get-AuthenticodeSignature -LiteralPath '${psQuote(installer)}').Status.ToString()`) };
  // `/D=` must be the last argument and unquoted: NSIS does not parse a quoted
  // value. A per-user install must not trigger elevation.
  execFileSync(installer, ['/S', `/D=${installDir}`], { timeout: 600000, stdio: 'ignore' });
  evidence.steps.install = { elapsed_ms: Date.now() - installStarted };
  for (const file of [appExe, runtime, parallelRuntime, vcruntime,
    path.join(installDir, 'packages', 'conversation-presentation', 'conversation.mjs')]) {
    if (!existsSync(file)) throw new Error(`installer did not place ${file}`);
  }
  const versionInfo = JSON.parse(ps(`$v=(Get-Item -LiteralPath '${psQuote(appExe)}').VersionInfo; [ordered]@{FileVersion=$v.FileVersion;ProductVersion=$v.ProductVersion;ProductName=$v.ProductName;CompanyName=$v.CompanyName} | ConvertTo-Json -Compress`));
  evidence.steps.installed = {
    app_exe: appExe, runtime,
    app_sha256: sha(appExe), runtime_sha256: sha(runtime), confine_sha256: sha(parallelRuntime),
    vcruntime_sha256: sha(vcruntime),
    version_info: versionInfo,
    app_signature: ps(`(Get-AuthenticodeSignature -LiteralPath '${psQuote(appExe)}').Status.ToString()`),
    runtime_version: execFileSync(runtime, ['--version'], { encoding: 'utf8' }).trim(),
  };
  const manifestPath = option('--manifest');
  const sourceHead = manifestPath
    ? (() => {
      const source = JSON.parse(readFileSync(manifestPath, 'utf8')).source;
      return source.build_commit ?? source.head;
    })()
    : execFileSync('git', ['rev-parse', 'HEAD'], { cwd: path.resolve(import.meta.dirname, '../../../..'), encoding: 'utf8' }).trim();
  assert.match(evidence.steps.installed.runtime_version, new RegExp(`\\(${sourceHead.slice(0, 12)}(-dirty)?\\)`), 'installed Runtime is not the source revision that produced this build');
  const desktopDir = ps("[Environment]::GetFolderPath('Desktop')");
  const programsDir = ps("[Environment]::GetFolderPath('Programs')");
  const shortcuts = {
    desktop: path.join(desktopDir, 'CodeLeveler.lnk'),
    start_menu: path.join(programsDir, 'CodeLeveler.lnk'),
  };
  evidence.steps.installed.shortcuts = Object.fromEntries(Object.entries(shortcuts).map(([name, file]) => [name, { path: file, present: existsSync(file) }]));
  assert.equal(evidence.steps.installed.shortcuts.start_menu.present, true, 'the installer created no Start Menu entry');

  // A test-only provider: this script proves installation and startup, not a
  // real model. Real-provider dogfood is a separate, explicit run.
  let prompts = 0;
  server = createServer(async (request, response) => {
    let body = '';
    for await (const chunk of request) body += chunk;
    const parsed = JSON.parse(body);
    if (!(parsed.tools ?? []).length) {
      // Auxiliary prediction/classification calls are not turns.
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '{"candidates":[]}' }, finish_reason: 'stop' }] }));
      return;
    }
    prompts += 1;
    response.writeHead(200, { 'content-type': 'text/event-stream' });
    response.write(`data: ${JSON.stringify({ id: 'p', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'INSTALL_ACCEPTANCE_OK' }, finish_reason: null }] })}\n\n`);
    response.end(`data: ${JSON.stringify({ id: 'p', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\ndata: [DONE]\n\n`);
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\n`, { mode: 0o600 });
  await writeFile(userDataMarker, `profile-marker ${Date.now()}\n`);

  app = await electron.launch({
    executablePath: appExe,
    args: [`--user-data-dir=${profile}`],
    env: {
      ...process.env,
      LEVELER_HOME: home,
      LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10',
    },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(60000);
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  const brand = (await page.locator('#brand-version').innerText()).trim();
  evidence.steps.desktop = { brand, executable: appExe, version: await app.evaluate(({ app: electronApp }) => electronApp.getVersion()) };

  // The running child must be the installed bytes, not a PATH lookup or a
  // development target. Ask the OS for the real image of every process whose
  // executable is the bundled runtime.
  const runtimeProcesses = processList(runtime);
  assert.ok(runtimeProcesses.length > 0, 'the installed Desktop did not start its bundled Runtime');
  assert.ok(runtimeProcesses.some(entry => String(entry.CommandLine).includes('desktop-bridge')), 'the bundled Runtime was not started as the Desktop bridge');

  await page.locator('#new-session').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status').textContent !== '连接 Runtime…');
  const sessionId = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  const info = await page.evaluate(() => window.desktop.runtimeInfo());
  evidence.steps.runtime = {
    processes: runtimeProcesses,
    info,
    revision_matches_source: String(info.build?.revision ?? '').startsWith(sourceHead.slice(0, 12)),
    version_matches_binary: info.version === evidence.steps.installed.runtime_version.split(' ')[0],
  };
  assert.equal(evidence.steps.runtime.revision_matches_source, true, 'the Runtime reported a different build revision');
  assert.equal(evidence.steps.runtime.version_matches_binary, true, 'runtime_info version differs from the installed binary --version');

  await page.locator('#message').fill('只回复这段文字，不调用工具：INSTALL_ACCEPTANCE');
  await page.locator('#send').click();
  await page.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('INSTALL_ACCEPTANCE_OK'), null, { timeout: 120000 });
  await page.waitForFunction(() => ['已回答', '已完成'].includes(document.querySelector('#conversation-status').textContent), null, { timeout: 120000 });
  assert.equal(await page.locator('.message.user').count(), 1);
  assert.equal(prompts, 1);
  await page.screenshot({ path: path.join(output, 'installed-session.png') });
  evidence.steps.turn = { session_id: sessionId, prompts, answer: 'INSTALL_ACCEPTANCE_OK', user_messages: 1 };

  const runtimePid = runtimeProcesses[0].ProcessId;
  const exited = new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('installed Desktop did not exit after its window closed')), 20000);
    app.process().once('exit', () => { clearTimeout(timer); resolve(); });
  });
  await page.evaluate(() => window.close());
  await exited;
  app = null;
  evidence.steps.close = { exited: true };
  // The Desktop must not kill an Execution Host that still owns work; with no
  // work, the configured idle timeout retires it without leaving a process.
  await new Promise(resolve => setTimeout(resolve, 16000));
  const remaining = processList(runtime);
  evidence.steps.close.runtime_pid = runtimePid;
  evidence.steps.close.remaining_runtime_processes = remaining;
  assert.equal(evidence.steps.close.remaining_runtime_processes.length, 0, 'the Runtime outlived its idle timeout');

  // Uninstall must remove the application but not the person's data.
  const uninstaller = path.join(installDir, 'Uninstall CodeLeveler.exe');
  assert.ok(existsSync(uninstaller), 'the installer did not place an uninstaller');
  execFileSync(uninstaller, ['/S'], { timeout: 300000, stdio: 'ignore' });
  for (let attempt = 0; attempt < 120
    && (existsSync(appExe) || existsSync(shortcuts.start_menu) || existsSync(shortcuts.desktop));
    attempt += 1) {
    await new Promise(resolve => setTimeout(resolve, 500));
  }
  assert.equal(existsSync(appExe), false, 'uninstall did not remove the installed application');
  assert.equal(existsSync(homeMarker), true, 'uninstall removed Runtime user data');
  assert.equal(existsSync(userDataMarker), true, 'uninstall removed Desktop user data');
  assert.equal(existsSync(shortcuts.start_menu), false, 'uninstall left the Start Menu entry behind');
  assert.equal(existsSync(shortcuts.desktop), false, 'uninstall left the desktop shortcut behind');
  evidence.steps.uninstall = {
    app_removed: true, runtime_home_preserved: true, desktop_profile_preserved: true,
    install_dir_present: existsSync(installDir),
    install_dir_entries: existsSync(installDir) ? execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
      `Get-ChildItem -LiteralPath '${psQuote(installDir)}' -Force -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name`], { encoding: 'utf8' }).trim().split('\n').filter(Boolean) : [],
  };
  evidence.passed = true;
  writeFileSync(path.join(output, 'windows-install-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'windows-install-failure.png') }).catch(() => {});
  writeFileSync(path.join(output, 'windows-install-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  if (app) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {});
  if (server) await new Promise(resolve => server.close(resolve));
}
