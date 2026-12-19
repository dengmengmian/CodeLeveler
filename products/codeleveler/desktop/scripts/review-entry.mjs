// Real Electron acceptance for the Composer review entry: the Lucide
// clipboard-pen-line glyph in a manual-only review flow.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const root = fileURLToPath(new URL('..', import.meta.url));
const temporary = await mkdtemp('/tmp/leveler-desktop-review-entry-');
const home = path.join(temporary, 'home');
const label = process.env.LEVELER_EVIDENCE_LABEL || 'run';
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop/review-entry', label);
await mkdir(home, { recursive: true });
await mkdir(output, { recursive: true });
await writeFile(path.join(home, 'config.toml'), 'default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:1"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="fixture"\ncontext_window=131072\n', { mode: 0o600 });

const evidence = { scope: 'real Electron, review entry glyph and manual-only dialog; no inference' };
let application;
let page;
const errors = [];

try {
  application = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, ELECTRON_RUN_AS_NODE: undefined, LEVELER_HOME: home, LEVELER_CONFIG_DIR: undefined, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler'), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10' },
  });
  page = await application.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.locator('#new-session').click();
  await page.waitForFunction(() => {
    const button = document.querySelector('#review-entry');
    return document.querySelector('.session-row[aria-selected="true"]')
      && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…'
      && button && !button.disabled;
  });

  const entry = page.locator('#review-entry');
  assert.equal(await entry.getAttribute('aria-label'), '发起审查');
  assert.equal(await entry.getAttribute('data-tooltip'), '发起审查', 'tooltip is the manual review label');
  assert.equal(await entry.evaluate(node => node.classList.contains('composer-round')), true, 'entry keeps the round composer button');

  const entryBox = await entry.boundingBox();
  const attachmentBox = await page.locator('#attachment-add').boundingBox();
  assert.ok(entryBox && Math.abs(entryBox.width - 28) <= 0.5 && Math.abs(entryBox.height - 28) <= 0.5, `entry size ${JSON.stringify(entryBox)}`);
  assert.ok(attachmentBox && Math.abs((entryBox.y + entryBox.height / 2) - (attachmentBox.y + attachmentBox.height / 2)) <= 1, 'entry stays on the composer tool row');

  const glyph = await entry.locator('svg').evaluate(node => ({
    width: node.getAttribute('width'),
    height: node.getAttribute('height'),
    stroke: node.getAttribute('stroke-width'),
    paths: [...node.querySelectorAll('path')].map(pathNode => pathNode.getAttribute('d')),
  }));
  assert.deepEqual({ width: glyph.width, height: glyph.height, stroke: glyph.stroke }, { width: '16', height: '16', stroke: '1.5' });
  assert.equal(glyph.paths.length, 5, 'Lucide clipboard-pen-line carries its five shapes');
  assert.ok(glyph.paths.some(pathData => pathData.includes('M21.378 12.626')), 'the pen must be the Lucide clipboard-pen-line pen');
  assert.ok(!glyph.paths.some(pathData => pathData.includes('M9 14l2 2 4-4')), 'the old file-with-check glyph is gone');
  evidence.icon = { entry: { width: entryBox.width, height: entryBox.height }, glyph };

  await page.screenshot({ path: path.join(output, 'review-entry-light.png') });
  await entry.hover();
  await page.screenshot({ path: path.join(output, 'review-entry-hover.png') });
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await page.mouse.move(0, 0);
  await page.screenshot({ path: path.join(output, 'review-entry-dark.png') });
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
  evidence.lightDarkScreenshots = true;

  // Opening the dialog is not a review request: no review exists and the
  // transcript stays empty until the user submits from the dialog.
  const sessionId = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  await entry.click();
  await page.waitForSelector('#review-dialog');
  assert.equal(await page.locator('#review-dialog h2').first().innerText(), '发起审查');
  assert.equal(await page.locator('#conversation .review-card').count(), 0);
  await page.waitForTimeout(500);
  const snapshot = await page.evaluate(id => window.desktop.snapshot(id), sessionId);
  assert.deepEqual(snapshot.reviews ?? [], [], 'opening the dialog must not submit a review');
  evidence.noAutomaticReview = true;
  await page.screenshot({ path: path.join(output, 'review-dialog.png') });

  await page.locator('#review-dialog button[aria-label="关闭审查对话框"]').click();
  await page.waitForFunction(() => !document.querySelector('#review-dialog'));
  assert.equal(await page.locator('#review-entry').getAttribute('aria-label'), '发起审查');
  evidence.dialogClosesWithoutSubmit = true;

  assert.deepEqual(errors, []);
  evidence.pageErrors = errors;
  evidence.passed = true;
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`).catch(() => {});
  throw error;
} finally {
  if (application) await application.evaluate(({ app }) => app.exit(0)).catch(() => {});
}
await writeFile(path.join(output, 'evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
