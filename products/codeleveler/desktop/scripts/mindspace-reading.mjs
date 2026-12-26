// Real Desktop, isolated vault. Probe actual DOM stability, disk writes and keyboard focus.
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { _electron as electron } from 'playwright';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import { ensureFixture, fixtureCli } from './mindspace-graph-ux-v2-1-fixtures.mjs';

const root = fileURLToPath(new URL('..', import.meta.url));
const binary = path.resolve(process.env.LEVELER_BINARY || path.join(root, '../../../target/debug/leveler'));
const temp = await realpath(await mkdtemp(path.join(os.tmpdir(), 'ms-reading-')));
const out = process.env.LEVELER_READING_OUTPUT;
const size = process.env.LEVELER_READING_SIZE || 'mixed';
assert.ok(['mixed', '10000'].includes(size));
const errors = [];
let app;
let page;
async function shot(name) {
  await page.mouse.move(5, 5);
  await page.evaluate(async () => {
    await document.fonts.ready;
    await Promise.allSettled(document.getAnimations().filter(a => a.effect?.getTiming().iterations === 1).map(a => a.finished));
  });
  if (out) await page.screenshot({ path: path.join(out, name + '.png'), scale: 'css' });
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
}

async function prepareReading(fx) {
  // The large fixture is already at the vault scan limit. Measure a real
  // existing note instead of silently adding three unindexed files.
  if (size === '10000') {
    const first = fx.nodes[0];
    return { title: first.title, file: path.join(fx.vault, first.path), count: fx.nodes.length };
  }
  const title = '发音练习手记';
  const folder = path.join(fx.vault, '01-Projects', '语言练习');
  await mkdir(folder, { recursive: true });
  const file = path.join(folder, title + '.md');
  const notes = [
    ['跟读计划', '每天挑选一段三十秒的对话，先听两遍，再录音对比。'],
    ['听辨记录', '周四复盘 [[发音练习手记]]，把仍然听不清的词单独标记。'],
    [title, [
      '今天把一段对话放慢到四分之三速，终于听清了两个词之间那一小段停顿。再听原速时，句子也自然分成了几组。',
      '## 先听节奏，再跟读',
      '第一遍只标出重音。第二遍跟着说，遇到连读先记下来，留到最后对照 [[音标学习]] 里的例子。',
      '> 练习时先读完整句话，再回头修正一个音。',
      '## 明天的练习',
      '- [x] 听完原声，标出三处停顿\n- [ ] 根据 [[跟读计划]] 录一段对话\n- [ ] 比较两次录音，记下最明显的变化',
    ].join('\n\n')],
  ];
  for (const [name, body] of notes) await writeFile(path.join(folder, name + '.md'), '# ' + name + '\n\n' + body + '\n');
  fixtureCli(binary, fx, ['mindspace', 'reconcile', '--vault', fx.vault, '--state', fx.state, '--json']);
  return { title, file, count: fx.nodes.length + notes.length };
}

try {
  const fx = await ensureFixture({ binary, rootDir: temp, size });
  const { title, file, count } = await prepareReading(fx);
  const env = {
    PATH: process.env.PATH, HOME: temp, USERPROFILE: temp, TMPDIR: temp, XDG_CACHE_HOME: path.join(temp, 'cache'),
    LEVELER_HOME: fx.home, LEVELER_BINARY: binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '6',
  };
  app = await electron.launch(desktopLaunchOptions({ root, profile: fx.profile, env }));
  const chat = await app.firstWindow();
  const started = Date.now();
  [page] = await Promise.all([app.waitForEvent('window'), chat.locator('#nav-knowledge').click()]);
  page.on('pageerror', err => errors.push(err.message));
  const win = await app.browserWindow(page);
  const resize = async (width, height) => {
    await win.evaluate((w, [x, y]) => w.setContentSize(x, y), [width, height]);
    await page.waitForFunction(([x, y]) => innerWidth === x && innerHeight === y, [width, height], { timeout: 6000 });
  };
  await resize(1280, 800);
  const entry = page.locator('.ms-home-view .ms-recent-link').filter({ hasText: title });
  await entry.waitFor();
  const homeMs = Date.now() - started;
  const project = page.locator('.ms-dir-row[title*="01-Projects"]').first();
  const label = await project.getAttribute('title');
  if (size === 'mixed') assert.match(label, /3 篇笔记/);
  else assert.match(label, /2,?000 篇笔记/);
  await project.click();
  assert.equal(await project.getAttribute('title'), label);
  const openStart = Date.now();
  await entry.click();
  await page.locator('.ms-note-view[data-mode=read] .ms-doc-body').waitFor();
  console.log({ notes: count, homeMs, openMs: Date.now() - openStart, label });
  await shot('reading');
  const focus = page.locator('.ms-focus-mode');
  await focus.click();
  await page.locator('.ms-focused').waitFor();
  assert.equal(await page.locator('.ms-sidebar').isVisible(), false);
  await shot('reading-focus');
  await page.keyboard.press('Escape');
  await page.locator('.ms-sidebar').waitFor();
  await page.locator('.ms-tab').filter({ hasText: '知识首页' }).first().click();
  await page.getByRole('heading', { name: '继续阅读' }).waitFor();
  assert.equal(await entry.count(), 1);
  await shot('home');
  await entry.click();
  await page.locator('.ms-doc-body').waitFor();
  await resize(960, 600);
  await shot('reading-small');
  await resize(1280, 800);
  await page.getByRole('button', { name: '切换到深色主题' }).click();
  await shot('reading-dark');
  await page.getByRole('button', { name: '切换到浅色主题' }).click();
  await focus.focus();
  const before = await focus.elementHandle();
  const idle = await page.evaluate(async () => {
    const start = performance.now();
    let frames = 0;
    let maxGap = 0;
    let last = start;
    await new Promise(resolve => {
      const next = () => {
        const now = performance.now();
        maxGap = Math.max(maxGap, now - last);
        last = now;
        frames++;
        if (now - start < 5800) requestAnimationFrame(next);
        else resolve();
      };
      requestAnimationFrame(next);
    });
    return { frames, maxFrameMs: Math.round(maxGap), ms: Math.round(last - start) };
  });
  console.log({ idle });
  const focusPreserved = await before.evaluate(el => el.isConnected && document.activeElement === el);
  console.log({ focusPreserved });
  await page.locator('.ms-mode-btn[data-note-mode=edit]').click();
  const editor = page.locator('.cm-content').first();
  await editor.click();
  await page.keyboard.press('Control+End');
  const keyTime = Date.now();
  await page.keyboard.insertText('测试录音');
  await page.waitForFunction(() => document.querySelector('.cm-content')?.textContent.includes('测试录音'));
  const inputMs = Date.now() - keyTime;
  await page.locator('.ms-save-label[data-save-status="saved"]').waitFor({ timeout: 12000 });
  assert.ok((await readFile(file, 'utf8')).includes('测试录音'));
  console.log({ inputMs, savedMs: Date.now() - keyTime });
  await shot('editing');
  if (size === 'mixed') {
    await page.locator('.ms-rail-btn[aria-label^="知识图谱"]').first().click();
    await page.locator('.ms-graph-view[data-settled=true]').waitFor();
    await page.keyboard.press('Control+Shift+f');
    await page.locator('.ms-focused').waitFor();
    await shot('graph');
    const controls = page.locator('.ms-graph-toolbar');
    const graphSearch = controls.locator('input').first();
    const rect = await controls.boundingBox();
    assert.ok(rect.y < 46 && rect.x > 240 && rect.x + rect.width <= 1230);
    await graphSearch.fill('音标学习');
    const result = page.locator('.ms-graph-search-results .ms-graph-search-row').first();
    await result.waitFor();
    const bounds = await result.boundingBox();
    assert.ok(bounds.x >= 0 && bounds.x + bounds.width <= 1280);
    await graphSearch.fill('');
    await graphSearch.blur();
    const hub = page.locator('.ms-gnode[aria-label^="音标学习"]').first();
    await hub.focus();
    await page.keyboard.press('Space');
    await page.locator('.ms-gnode.selected[aria-label^="音标学习"]').waitFor();
    await shot('graph-selected');
    assert.equal(await page.locator('.ms-gnode.selected').count(), 1);
    await focus.click();
    await page.locator('.ms-sidebar').waitFor();
    await page.getByRole('button', { name: '切换到深色主题' }).click();
    await focus.click();
    await shot('graph-dark');
    await resize(960, 600);
    await shot('graph-small');
    assert.ok(await controls.isVisible());
  }
  assert.ok(focusPreserved, 'poll replaced focus');
  assert.deepEqual(errors, []);
  console.log('PASS reading, resume, focus, resize, theme, idle and save');
} catch (error) {
  if (out && page) await page.screenshot({ path: path.join(out, 'failure.png'), scale: 'css' }).catch(() => {});
  throw error;
} finally {
  await app?.evaluate(({ app }) => app.exit(0)).catch(() => {});
  await rm(temp, { recursive: true, force: true, maxRetries: 5 });
}
