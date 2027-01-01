// Measure Desktop cold start (Electron process launch -> connected runtime UI)
// over repeated launches against an isolated profile/home. Produces
// desktop-cold-start.json in LEVELER_ACCEPTANCE_OUTPUT.
import { _electron as electron } from 'playwright';
import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT;
const home = process.env.LEVELER_HOME;
const binary = process.env.LEVELER_BINARY;
const samples = Number(process.env.LEVELER_PERF_SAMPLES ?? '20');
if (!output || !home || !binary) {
  console.error('LEVELER_ACCEPTANCE_OUTPUT, LEVELER_HOME and LEVELER_BINARY are required');
  process.exit(2);
}
await mkdir(output, { recursive: true });
const durations = [];
const errors = [];
let failed = 0;
for (let index = 0; index < samples; index += 1) {
  const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-perf-desktop-'));
  let app;
  try {
    const profile = path.join(temporary, 'profile');
    await mkdir(profile, { recursive: true });
    const started = performance.now();
    app = await electron.launch({
      args: [root, `--user-data-dir=${profile}`],
      env: { ...process.env, LEVELER_BINARY: binary, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '5' },
    });
    const page = await app.firstWindow();
    page.setDefaultTimeout(15000);
    await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
    await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 15000 });
    const elapsed = performance.now() - started;
    durations.push(Number(elapsed.toFixed(2)));
    await app.evaluate(({ app: electronApp }) => electronApp.exit(0));
    await new Promise(resolve => setTimeout(resolve, 80));
  } catch (error) {
    failed += 1;
    errors.push({ sample: index, error: String(error?.message ?? error).slice(0, 300) });
    try { await app?.evaluate(({ app: electronApp }) => electronApp.exit(0)); } catch {}
  } finally {
    await rm(temporary, { recursive: true, force: true }).catch(() => {});
  }
}
const payload = { platform: process.platform, requested_samples: samples, samples_ms: durations, failures: failed, errors };
await writeFile(path.join(output, 'desktop-cold-start.json'), JSON.stringify(payload, null, 2));
console.log(JSON.stringify(payload));
