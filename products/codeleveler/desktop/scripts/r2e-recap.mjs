// R2-E Desktop: a reopened session's durable Goal recap, its detail toggle,
// and the same recap after a real window relaunch (snapshot restore).
//
// The Runtime, SQLite and renderer are real. The session was produced by a
// real model run in the same isolated LEVELER_HOME.
//
// Required env: R2_HOME, R2_REPO, R2_SESSION_ID, LEVELER_BINARY.
// Output: $LEVELER_ACCEPTANCE_OUTPUT or ../../../test-output/desktop-r2-recap.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT
  || path.join(root, '../../../test-output/desktop-r2-recap');
await mkdir(output, { recursive: true });
const home = process.env.R2_HOME;
const workspace = process.env.R2_REPO;
const sessionId = process.env.R2_SESSION_ID;
const binary = process.env.LEVELER_BINARY || path.resolve(root, '../../../target/debug/leveler');
for (const [name, value] of Object.entries({ R2_HOME: home, R2_REPO: workspace, R2_SESSION_ID: sessionId })) {
  if (!value) throw new Error(`${name} is required`);
}
const evidence = { scope: 'isolated real Desktop/Runtime over a real model session', sessionId, screenshots: [] };
let app;
let page;

async function launch(profile) {
  app = await electron.launch({
    args: [root, `--user-data-dir=${profile}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '60' },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(30000);
  await page.waitForFunction(() => window.desktop && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await app.evaluate(({ dialog }, folder) => {
    dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] });
  }, workspace);
}

async function openSession() {
  if (await page.locator('#add-workspace').count()) {
    await page.locator('#add-workspace').click().catch(() => {});
  }
  const row = page.locator(`.session-row[data-session-id="${sessionId}"]`).first();
  await row.waitFor({ state: 'visible', timeout: 30000 });
  await row.click();
  await page.waitForFunction(
    id => document.querySelector('.session-row[aria-selected="true"]')?.getAttribute('data-session-id') === id,
    sessionId,
  );
}

async function recapVisible(label) {
  const notice = page.locator('.message.notice', { hasText: '目标回顾' }).first();
  await notice.waitFor({ state: 'visible', timeout: 30000 });
  const text = await notice.innerText();
  evidence[`${label}_notice`] = text;
  await page.screenshot({ path: path.join(output, `${label}-collapsed.png`) });
  evidence.screenshots.push(`${label}-collapsed.png`);
  return notice;
}

try {
  const profile = path.join(root, '../../../test-output/desktop-r2-recap/profile');
  await mkdir(profile, { recursive: true });
  await launch(profile);
  await openSession();
  let notice = await recapVisible('first');
  assert.match(evidence.first_notice, /目标回顾/, 'the recap notice is not rendered');

  const toggle = notice.locator('.recap-toggle').first();
  await toggle.waitFor({ state: 'visible', timeout: 10000 });
  await toggle.click();
  const detail = notice.locator('.recap-detail');
  await detail.waitFor({ state: 'visible', timeout: 10000 });
  const detailText = await detail.innerText();
  evidence.detail = detailText;
  await page.screenshot({ path: path.join(output, 'first-expanded.png') });
  evidence.screenshots.push('first-expanded.png');
  assert.match(detailText, /已完成步骤（模型声明）/, 'the recap detail does not show completed steps');
  assert.match(detailText, /停止原因/, 'the recap detail does not show the stop reason');
  assert.match(detailText, /(已中断|已取消|本轮未完成|预算用尽|无进展)/, 'the stop reason is not user-facing');

  // A real relaunch: the durable recap must come from the snapshot, not
  // from a live event that only existed in the previous window.
  await app.evaluate(({ app: electronApp }) => electronApp.exit(0));
  app = null;
  await launch(profile);
  await openSession();
  notice = await recapVisible('reopened');
  assert.match(evidence.reopened_notice, /目标回顾/, 'the reopened snapshot lost its recap');
  await page.screenshot({ path: path.join(output, 'reopened.png') });
  evidence.screenshots.push('reopened.png');
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  if (page && !page.isClosed()) {
    await page.screenshot({ path: path.join(output, 'failure.png') }).catch(() => {});
    evidence.failure_transcript = (await page.locator('#conversation').innerText().catch(() => '')).slice(-1200);
  }
  throw error;
} finally {
  await writeFile(path.join(output, 'recap-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  if (app) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {});
}
