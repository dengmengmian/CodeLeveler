// Real Desktop acceptance for the scheduled-task list layout.
//
// Seeds definitions in the runtime's user-global schedule store (succeeded,
// failed, never run, paused, failed-then-paused, running) and measures the
// projected rows in the real Electron window. Status chips and the row action
// button must share one horizontal centerline, columns must stay stable across
// rows, and the trailing action must stay visible at narrow widths.
//
// No model is called. The seeded shell actions are real runtime runs; the
// running row is a real shell process that waits for the test's stop file.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, realpath } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import os from 'node:os';

const exec = promisify(execFile);
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const binary = process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler');
// The runtime derives local socket paths from this directory; the macOS
// per-user temp path can exceed SUN_LEN before any test file is created.
const tempRoot = process.platform === 'darwin' ? '/tmp' : os.tmpdir();
const temporary = await mkdtemp(path.join(tempRoot, 'lv-layout-'));
const home = path.join(temporary, 'home');
const userHome = path.join(temporary, 'user-home');
const workspace = path.join(temporary, 'workspace');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.resolve(root, '../../../test-output/desktop');
await mkdir(home, { recursive: true });
await mkdir(userHome, { recursive: true });
await mkdir(output, { recursive: true });
await mkdir(workspace, { recursive: true });
if (process.platform === 'darwin') {
  // A regular file at the isolated HOME's LaunchAgents path keeps the old
  // CLI's wakeup registration unavailable in this fresh temporary directory
  // only; it never touches the user's home or any existing service.
  await mkdir(path.join(userHome, 'Library'), { recursive: true });
  await writeFile(path.join(userHome, 'Library', 'LaunchAgents'), 'test-only regular file: blocks LaunchAgents directory creation in this isolated HOME\n');
}
const canonicalWorkspace = await realpath(workspace);
const stopFile = path.join(canonicalWorkspace, 'layout-stop.txt');

// The provider only keeps the app bootable; every assertion below is about the
// runtime schedule store and the Desktop projection.
const server = createServer(async (request, response) => {
  for await (const _chunk of request) { /* drain */ }
  response.writeHead(500, { 'content-type': 'application/json' });
  response.end(JSON.stringify({ error: { message: 'schedule layout acceptance does not call a model' } }));
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\n`, { mode: 0o600 });

const evidence = {
  scope: 'real Electron UI + real leveler runtime; layout measured from the projected list',
  leveler_binary: binary,
  leveler_home: home,
  isolated_home: userHome,
  workspace: canonicalWorkspace,
};
const errors = [];
let app;
let page;
let runningRun = null;
let runningChild = null;

// The CLI receives the same isolated Leveler home explicitly via --home and
// no LEVELER_HOME environment variable; its OS HOME/USERPROFILE are a separate
// temporary directory, never the Desktop's LEVELER_HOME or HOME/.leveler.
const cliEnv = { ...process.env, HOME: userHome, USERPROFILE: userHome };
delete cliEnv.LEVELER_HOME;
delete cliEnv.LEVELER_CONFIG_DIR;
delete cliEnv.ELECTRON_RUN_AS_NODE;
const cliArgs = args => ['--home', home, ...args];
const cli = async args => {
  const { stdout, stderr } = await exec(binary, cliArgs(args), {
    env: cliEnv,
    maxBuffer: 8 * 1024 * 1024,
    timeout: 60000,
  });
  return { stdout, stderr };
};
const cliJson = async args => JSON.parse((await cli(args)).stdout);
const scheduleShow = id => cliJson(['schedule', 'show', id, '--repo', canonicalWorkspace, '--json']);
const addSchedule = (name, command) => cliJson([
  'schedule', 'add', '--repo', canonicalWorkspace,
  '--name', name, '--every', '3600',
  // The default anchor is "now", which the scheduler may execute as the
  // first slot (within the misfire grace) while the seed is still running.
  // A future anchor keeps seeded rows in the state the assertions describe;
  // the explicit run-now calls below are what create the succeeded/failed runs.
  '--anchor', new Date(Date.now() + 3_600_000).toISOString(),
  '--command', command, '--json',
]);
const grantSchedule = id => cli([
  'schedule', 'grant', id, '--allow-external-side-effects', '--repo', canonicalWorkspace, '--json',
]);
const runNow = async id => JSON.parse((await cli(['schedule', 'run-now', id, '--repo', canonicalWorkspace, '--json'])).stdout);
// A freshly added schedule can race its own anchor occurrence: skip-if-running
// may persist a skipped sibling before the explicitly requested run. Resolve
// the requested run by occurrence id instead of assuming recent_runs[0].
const runFor = (show, occurrence) => show.recent_runs?.find(run => run.occurrence_id === occurrence);

const NAMES = {
  succeeded: '布局验证-成功',
  failed: '布局验证-失败',
  never: '布局验证-未执行',
  paused: '布局验证-已暂停',
  succeededPaused: '布局验证-成功后暂停',
  failedPaused: '布局验证-失败后暂停',
  running: '布局验证-运行中',
  needsGrant: '布局验证-待授权',
  longChinese: '布局验证-这是一个特别长的中文任务名称用于确认任务名称会截断而不是挤压右侧状态与操作按钮',
  longEnglish: 'layout-check-a-very-long-english-schedule-name-that-must-truncate-instead-of-pushing-the-status-badges-or-the-row-action',
};

const seed = async () => {
  const succeeded = await addSchedule(NAMES.succeeded, 'printf layout-ok');
  await grantSchedule(succeeded.id);
  const succeededRun = await runNow(succeeded.id);
  const succeededShow = await scheduleShow(succeeded.id);
  const succeededRow = runFor(succeededShow, succeededRun.occurrence);
  assert.equal(succeededRow?.state, 'succeeded', 'the succeeded seed must be a real successful run');

  const failed = await addSchedule(NAMES.failed, 'printf layout-fail; exit 7');
  await grantSchedule(failed.id);
  const failedRun = await runNow(failed.id);
  const failedShow = await scheduleShow(failed.id);
  const failedRow = runFor(failedShow, failedRun.occurrence);
  assert.equal(failedRow?.state, 'failed', 'the failed seed must be a real failed run');
  assert.equal(failedRow?.exit_code, 7);

  const never = await addSchedule(NAMES.never, 'printf layout-never');
  await grantSchedule(never.id);

  const paused = await addSchedule(NAMES.paused, 'printf layout-paused');
  await grantSchedule(paused.id);
  await cli(['schedule', 'pause', paused.id, '--repo', canonicalWorkspace]);

  const failedPaused = await addSchedule(NAMES.failedPaused, 'printf layout-failed-paused; exit 9');
  await grantSchedule(failedPaused.id);
  const failedPausedRun = await runNow(failedPaused.id);
  const failedPausedShow = await scheduleShow(failedPaused.id);
  assert.equal(runFor(failedPausedShow, failedPausedRun.occurrence)?.state, 'failed');
  await cli(['schedule', 'pause', failedPaused.id, '--repo', canonicalWorkspace]);

  const succeededPaused = await addSchedule(NAMES.succeededPaused, 'printf layout-succeeded-paused');
  await grantSchedule(succeededPaused.id);
  const succeededPausedRun = await runNow(succeededPaused.id);
  const succeededPausedShow = await scheduleShow(succeededPaused.id);
  assert.equal(runFor(succeededPausedShow, succeededPausedRun.occurrence)?.state, 'succeeded');
  await cli(['schedule', 'pause', succeededPaused.id, '--repo', canonicalWorkspace]);

  const running = await addSchedule(
    NAMES.running,
    'while [ ! -f layout-stop.txt ]; do sleep 0.5; done; printf layout-stopped',
  );
  await grantSchedule(running.id);
  // Start the run in the background: the test keeps it alive until the final
  // cleanup writes layout-stop.txt, so the list projects a real running run.
  runningRun = new Promise(resolve => {
    runningChild = execFile(binary, cliArgs(['schedule', 'run-now', running.id, '--repo', canonicalWorkspace, '--json']), {
      env: cliEnv,
      maxBuffer: 8 * 1024 * 1024,
    }, error => resolve({ error }));
  });

  const longChinese = await addSchedule(NAMES.longChinese, 'printf layout-long-cn');
  await grantSchedule(longChinese.id);
  const longEnglish = await addSchedule(NAMES.longEnglish, 'printf layout-long-en');
  await grantSchedule(longEnglish.id);
  // One enabled shell task deliberately has no unattended grant: its row must
  // keep showing "需要授权" next to "已启用", as two separate facts.
  const needsGrant = await addSchedule(NAMES.needsGrant, 'printf layout-needs-grant');

  evidence.seed_ids = {
    succeeded: succeeded.id, failed: failed.id, never: never.id, paused: paused.id,
    failedPaused: failedPaused.id, succeededPaused: succeededPaused.id, running: running.id,
    longChinese: longChinese.id, longEnglish: longEnglish.id, needsGrant: needsGrant.id,
  };
  evidence.seed_succeeded = succeededRow.state;
  evidence.seed_failed = failedRow.state;
  evidence.seed_failed_exit = failedRow.exit_code;
};

const launch = async () => {
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: {
      ...process.env,
      HOME: userHome,
      USERPROFILE: userHome,
      LEVELER_HOME: home,
      LEVELER_CONFIG_DIR: undefined,
      LEVELER_BINARY: binary,
      LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '30',
      ELECTRON_RUN_AS_NODE: undefined,
    },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(20000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && !document.querySelector('#new-session').disabled && document.querySelector('#brand-version')?.textContent.startsWith('v'));
};

const resize = async (width, height) => {
  // The assertions below compare the CONTENT viewport (innerWidth/innerHeight),
  // so resize the content area explicitly. A hosted runner clamps the window
  // to its screen work area: wait for the width the runner can provide and
  // record the achieved height instead of requiring the requested one. The
  // main process owns the display; the renderer's `window.screen` can report a
  // zero work area on a headless runner.
  const workArea = await app.evaluate(({ screen }) => screen.getPrimaryDisplay().workAreaSize);
  const targetWidth = Math.max(1, Math.min(width, workArea?.width || width));
  await app.evaluate(({ BrowserWindow }, size) => {
    BrowserWindow.getAllWindows()[0].setContentSize(size.width, size.height);
  }, { width, height });
  // The window manager may clamp further; a wider viewport than requested still
  // satisfies the layout checks, which measure the viewport they actually get.
  await page.waitForFunction(target => innerWidth >= target && innerHeight > 0, targetWidth, { timeout: 30000 });
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  return page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
};

const setZoom = async factor => {
  await app.evaluate(({ BrowserWindow }, value) => {
    BrowserWindow.getAllWindows()[0].webContents.setZoomFactor(value);
  }, factor);
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
};

// Playwright's page screenshot captures the CSS viewport, which crops content
// once page zoom enlarges the physical layout. The Electron surface is the
// authoritative bitmap for the zoom evidence.
const captureWindow = async file => {
  const base64 = await app.evaluate(async ({ BrowserWindow }) => {
    const image = await BrowserWindow.getAllWindows()[0].webContents.capturePage();
    return image.toPNG().toString('base64');
  });
  await writeFile(file, Buffer.from(base64, 'base64'));
};

const openAutomation = async () => {
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && !document.querySelector('#permission-picker').disabled);
  await page.locator('#nav-automation').click();
  await page.waitForSelector('#entry-page:not([hidden]) .schedule-status');
  await page.waitForFunction(() => !document.querySelector('.schedule-status')?.innerText.includes('正在读取后台调度状态'));
};

const waitForRows = async () => {
  await page.waitForFunction(names => {
    const rows = [...document.querySelectorAll('.schedule-row')];
    return names.every(name => rows.some(row => row.innerText.includes(name)));
  }, Object.values(NAMES), { timeout: 30000 });
};

const waitForBadge = async (name, label) => {
  await page.waitForFunction(({ name, label }) => {
    const row = [...document.querySelectorAll('.schedule-row')].find(candidate => candidate.innerText.includes(name));
    return [...(row?.querySelectorAll('.schedule-chip') ?? [])].some(chip => chip.textContent === label);
  }, { name, label }, { timeout: 30000 });
};

// Titles can share prefixes ("失败" / "失败后暂停"); match the title exactly so
// a row locator never resolves to two schedules.
const escapeRegExp = value => value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const rowByTitle = name => page.locator('.schedule-row-wrap').filter({
  has: page.locator('.entry-row-title', { hasText: new RegExp(`^${escapeRegExp(name)}$`) }),
});

const measure = () => page.evaluate(() => {
  const rect = node => {
    const box = node.getBoundingClientRect();
    return {
      left: box.left, top: box.top, right: box.right, bottom: box.bottom,
      width: box.width, height: box.height,
      centerX: (box.left + box.right) / 2, centerY: (box.top + box.bottom) / 2,
    };
  };
  const rows = [...document.querySelectorAll('.schedule-row-wrap')].map(wrap => {
    const row = wrap.querySelector('.schedule-row');
    const title = row?.querySelector('.entry-row-title');
    const more = wrap.querySelector('.schedule-row-more');
    return {
      name: title?.textContent ?? '',
      wrap: rect(wrap),
      row: rect(row),
      title: title ? rect(title) : null,
      titleClipped: title ? title.scrollWidth > title.clientWidth : null,
      badges: [...(row?.querySelectorAll('.schedule-chip') ?? [])].map(chip => ({
        label: chip.textContent,
        ...rect(chip),
        scrollHeight: chip.scrollHeight,
      })),
      more: more ? rect(more) : null,
      moreDisabled: more?.disabled ?? null,
    };
  });
  const pane = document.querySelector('.schedule-list-pane');
  const split = document.querySelector('.schedule-split');
  return {
    viewport: { width: innerWidth, height: innerHeight, scale: window.visualViewport?.scale ?? 1 },
    documentScrollWidth: document.documentElement.scrollWidth,
    pane: pane ? { clientWidth: pane.clientWidth, scrollWidth: pane.scrollWidth } : null,
    split: split ? { clientWidth: split.clientWidth, scrollWidth: split.scrollWidth } : null,
    rows,
  };
});

const spread = values => Math.max(...values) - Math.min(...values);

const checkLayout = (snapshot, label) => {
  assert.ok(snapshot.rows.length >= Object.keys(NAMES).length, `${label}: expected the full seeded list, saw ${snapshot.rows.length}`);
  const heights = snapshot.rows.map(row => row.wrap.height);
  assert.ok(heights.every(height => Math.abs(height - heights[0]) < 0.6), `${label}: row heights diverge: ${heights.join(', ')}`);
  const moreLefts = [];
  const badgeRights = [];
  for (const row of snapshot.rows) {
    assert.ok(row.more, `${label}: ${row.name} has no row action`);
    const centers = [...row.badges.map(badge => badge.centerY), row.more.centerY];
    const centerSpread = spread(centers);
    assert.ok(centerSpread < 0.6, `${label}: ${row.name} status/action centers differ by ${centerSpread.toFixed(2)}px (${centers.map(value => value.toFixed(2)).join(', ')})`);
    for (const badge of row.badges) {
      assert.ok(Math.abs(badge.height - 22) < 0.6, `${label}: ${row.name} badge "${badge.label}" is ${badge.height}px tall`);
      assert.ok(badge.scrollHeight <= badge.height + 1, `${label}: ${row.name} badge "${badge.label}" wraps its label`);
    }
    if (row.badges.length) {
      const lastBadge = row.badges[row.badges.length - 1];
      badgeRights.push(lastBadge.right);
      assert.ok(lastBadge.right <= row.more.left - 2, `${label}: ${row.name} badges overlap the row action`);
      assert.ok(row.title.right <= row.badges[0].left + 0.6, `${label}: ${row.name} title overlaps the status column`);
    }
    moreLefts.push(row.more.left);
    assert.ok(row.more.right <= snapshot.viewport.width, `${label}: ${row.name} row action leaves the viewport`);
  }
  assert.ok(spread(moreLefts) < 0.6, `${label}: row actions are not on one column: ${moreLefts.map(value => value.toFixed(2)).join(', ')}`);
  assert.ok(spread(badgeRights) < 0.6, `${label}: status columns are not aligned: ${badgeRights.map(value => value.toFixed(2)).join(', ')}`);
  assert.ok(snapshot.documentScrollWidth <= snapshot.viewport.width, `${label}: the page scrolls horizontally (${snapshot.documentScrollWidth} > ${snapshot.viewport.width})`);
  assert.ok(snapshot.split.scrollWidth <= snapshot.split.clientWidth + 1, `${label}: the schedule split scrolls horizontally (${snapshot.split.scrollWidth} > ${snapshot.split.clientWidth})`);
  assert.ok(snapshot.pane.scrollWidth <= snapshot.pane.clientWidth + 1, `${label}: the schedule list scrolls horizontally (${snapshot.pane.scrollWidth} > ${snapshot.pane.clientWidth})`);
};

const badgesFor = (snapshot, name) => {
  const row = snapshot.rows.find(candidate => candidate.name === name);
  assert.ok(row, `missing row ${name}`);
  return row.badges.map(badge => badge.label);
};

try {
  await seed();
  evidence.states_seeded = true;

  await launch();
  await page.locator('#new-session').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status').textContent !== '连接 Runtime…');
  await openAutomation();
  const wakeupStatus = await page.locator('.schedule-status').innerText();
  assert.match(wakeupStatus, /后台唤醒未启用/);
  assert.doesNotMatch(wakeupStatus, /系统唤醒已注册/);
  evidence.wakeup_status = wakeupStatus.replace(/\s+/g, ' ');
  evidence.wakeup_registered = /系统唤醒已注册/.test(wakeupStatus);
  await waitForRows();
  await page.waitForFunction(name => {
    const row = [...document.querySelectorAll('.schedule-row')].find(candidate => candidate.innerText.includes(name));
    return [...(row?.querySelectorAll('.schedule-chip') ?? [])].some(chip => chip.textContent === '正在执行');
  }, NAMES.running, { timeout: 30000 });
  evidence.real_running_row = true;

  await resize(1280, 900);
  await page.evaluate(() => { document.querySelector('.schedule-split').scrollTop = 0; });
  const normal = await measure();
  await page.screenshot({ path: path.join(output, 'schedules-layout.png') });
  await writeFile(path.join(output, 'schedules-layout-measurements.json'), `${JSON.stringify({ phase: 'normal', ...normal }, null, 2)}\n`);

  assert.deepEqual(badgesFor(normal, NAMES.succeeded), ['已启用']);
  assert.deepEqual(badgesFor(normal, NAMES.failed), ['失败', '已启用']);
  assert.deepEqual(badgesFor(normal, NAMES.never), ['已启用']);
  assert.deepEqual(badgesFor(normal, NAMES.paused), ['已暂停']);
  assert.deepEqual(badgesFor(normal, NAMES.succeededPaused), ['已暂停']);
  assert.deepEqual(badgesFor(normal, NAMES.failedPaused), ['已暂停']);
  assert.deepEqual(badgesFor(normal, NAMES.running), ['正在执行', '已启用']);
  assert.deepEqual(badgesFor(normal, NAMES.needsGrant), ['需要授权', '已启用']);
  assert.deepEqual(badgesFor(normal, NAMES.longChinese), ['已启用']);
  assert.deepEqual(badgesFor(normal, NAMES.longEnglish), ['已启用']);
  checkLayout(normal, 'normal 1280');
  evidence.states_visible = Object.fromEntries(Object.values(NAMES).map(name => [name, badgesFor(normal, name)]));

  const rowsByName = Object.fromEntries(normal.rows.map(row => [row.name, row]));
  evidence.failed_badge_center = rowsByName[NAMES.failed].badges[0].centerY;
  evidence.failed_more_center = rowsByName[NAMES.failed].more.centerY;

  // Selecting a row still opens its detail; the narrower split list keeps the
  // same columns, and the failed run's exit code stays reachable.
  await rowByTitle(NAMES.failed).locator('.schedule-row').click();
  await page.waitForSelector('.schedule-detail');
  await page.waitForFunction(() => document.querySelector('.schedule-detail')?.innerText.includes('退出码 7'));
  const splitView = await measure();
  await page.screenshot({ path: path.join(output, 'schedules-layout-detail.png') });
  checkLayout(splitView, 'detail open 1280');
  evidence.detail_open = { exit_code_visible: true, list_width: splitView.pane.clientWidth };
  await page.locator('.schedule-detail button[aria-label="关闭详情"]').click();
  await page.waitForFunction(() => !document.querySelector('.schedule-detail'));

  // The row action uses the shared icon-button geometry: 28x28, centered icon,
  // hover and keyboard focus, with its menu anchored below.
  const moreButton = rowByTitle(NAMES.failed).locator('.schedule-row-more');
  const actionBefore = await moreButton.evaluate(node => {
    const button = node.getBoundingClientRect();
    const icon = node.querySelector('svg').getBoundingClientRect();
    const style = getComputedStyle(node);
    return {
      width: button.width, height: button.height,
      radius: style.borderRadius,
      iconCenterX: (icon.left + icon.right) / 2 - (button.left + button.right) / 2,
      iconCenterY: (icon.top + icon.bottom) / 2 - (button.top + button.bottom) / 2,
      background: style.backgroundColor,
    };
  });
  assert.deepEqual([actionBefore.width, actionBefore.height], [28, 28]);
  assert.equal(actionBefore.radius, '8px');
  assert.ok(Math.abs(actionBefore.iconCenterX) < 0.6 && Math.abs(actionBefore.iconCenterY) < 0.6, 'the row action icon must be centered');
  await moreButton.hover();
  // The shared icon-button transitions its background over --duration-fast;
  // read the settled value instead of racing the transition.
  let hoverBackground = actionBefore.background;
  const hoverDeadline = Date.now() + 2000;
  while (Date.now() < hoverDeadline) {
    hoverBackground = await moreButton.evaluate(node => getComputedStyle(node).backgroundColor);
    if (hoverBackground !== actionBefore.background) break;
    await page.waitForTimeout(16);
  }
  assert.notEqual(hoverBackground, actionBefore.background, 'the row action must have a hover state');
  await rowByTitle(NAMES.failed).locator('.schedule-row').focus();
  await page.keyboard.press('Tab');
  const focusState = await page.evaluate(() => {
    const active = document.activeElement;
    const style = getComputedStyle(active);
    return {
      isRowAction: active?.classList.contains('schedule-row-more') ?? false,
      focusVisible: active?.matches(':focus-visible') ?? false,
      outline: `${style.outlineStyle} ${style.outlineWidth} ${style.outlineColor}`,
    };
  });
  assert.equal(focusState.isRowAction, true, 'Tab from the row must reach the row action');
  assert.equal(focusState.focusVisible, true, 'the row action must show a keyboard focus ring');
  assert.notEqual(focusState.outline, 'none 0px', 'the keyboard focus ring must have an outline');
  evidence.row_action = { ...actionBefore, hoverBackground, focusState };

  await moreButton.click();
  await page.waitForSelector('.menu');
  const menu = await page.evaluate(() => {
    const node = document.querySelector('.menu');
    const anchor = document.querySelector('.schedule-row-wrap .schedule-row-more[aria-expanded="true"]')
      ?? [...document.querySelectorAll('.schedule-row-more')].find(button => button.getAttribute('aria-expanded') === 'true');
    const box = node.getBoundingClientRect();
    const anchorBox = anchor.getBoundingClientRect();
    return {
      box: { left: box.left, top: box.top, right: box.right, bottom: box.bottom, width: box.width, height: box.height },
      anchor: { left: anchorBox.left, top: anchorBox.top, right: anchorBox.right, bottom: anchorBox.bottom },
      items: [...node.querySelectorAll('.menu-item')].map(item => item.textContent),
      viewport: { width: innerWidth, height: innerHeight },
    };
  });
  assert.ok(menu.items.includes('编辑') && menu.items.includes('暂停') && menu.items.includes('删除'), 'the row menu must expose its real actions');
  assert.ok(menu.box.left >= 0 && menu.box.right <= menu.viewport.width, 'the menu must stay inside the window horizontally');
  assert.ok(menu.box.top >= menu.anchor.bottom, 'the menu must open below its anchor');
  assert.ok(menu.box.top <= menu.anchor.bottom + 24, 'the menu must stay attached to its anchor');
  await page.screenshot({ path: path.join(output, 'schedules-layout-menu.png') });
  evidence.menu = menu;
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('.menu'));

  // Pause and resume through the real row menu; the runtime store must agree.
  await rowByTitle(NAMES.never).locator('.schedule-row-more').click();
  await page.locator('.menu .menu-item', { hasText: '暂停' }).click();
  await waitForBadge(NAMES.never, '已暂停');
  const neverId = evidence.seed_ids.never;
  assert.equal((await scheduleShow(neverId)).enabled, false, 'the Desktop pause must reach the runtime store');
  await rowByTitle(NAMES.never).locator('.schedule-row-more').click();
  await page.locator('.menu .menu-item', { hasText: '恢复' }).click();
  await waitForBadge(NAMES.never, '已启用');
  assert.equal((await scheduleShow(neverId)).enabled, true, 'the Desktop resume must reach the runtime store');
  evidence.menu_pause_resume = true;

  // Narrow windows: the title gives way first; the trailing action stays fixed.
  for (const [width, height, name] of [[1600, 1000, 'wide'], [900, 900, 'narrow'], [640, 800, 'narrowest'], [560, 800, 'minimum']]) {
    await resize(width, height);
    await page.evaluate(() => { document.querySelector('.schedule-split').scrollTop = 0; });
    const snapshot = await measure();
    const actual = `${snapshot.viewport.width}x${snapshot.viewport.height}`;
    await page.screenshot({ path: path.join(output, `schedules-layout-${name}.png`) });
    await writeFile(path.join(output, `schedules-layout-${name}-measurements.json`), `${JSON.stringify({ phase: name, ...snapshot }, null, 2)}\n`);
    checkLayout(snapshot, `${name} ${actual}`);
    if (width <= 640) {
      const longChinese = snapshot.rows.find(row => row.name === NAMES.longChinese);
      const longEnglish = snapshot.rows.find(row => row.name === NAMES.longEnglish);
      assert.equal(longChinese.titleClipped, true, `${name}: the long Chinese title must truncate instead of pushing the action`);
      assert.equal(longEnglish.titleClipped, true, `${name}: the long English title must truncate instead of pushing the action`);
    }
    evidence[name] = { viewport: snapshot.viewport, row_heights: snapshot.rows.map(row => row.wrap.height), more_left: snapshot.rows.map(row => row.more.left) };
  }

  // Application zoom is a real rendering scale, not a synthetic font swap.
  // Grow the physical window first so the zoomed CSS viewport stays wide enough
  // to capture the whole row; the default screenshot then covers the layout.
  await resize(1600, 1000);
  await setZoom(1.25);
  // A hosted runner clamps the physical window to its work area, so the zoomed
  // CSS viewport is whatever that window provides divided by the zoom; measure
  // it instead of requiring a desktop-sized 1280x800.
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await page.evaluate(() => { document.querySelector('.schedule-split').scrollTop = 0; });
  const zoomed = await measure();
  await captureWindow(path.join(output, 'schedules-layout-zoom.png'));
  await writeFile(path.join(output, 'schedules-layout-zoom-measurements.json'), `${JSON.stringify({ phase: 'zoom-1.25', ...zoomed }, null, 2)}\n`);
  checkLayout(zoomed, 'zoom 1.25');
  evidence.zoom = zoomed.viewport;
  await setZoom(1);
  await resize(1280, 900);

  // Deleting through the row menu still reaches the runtime store.
  await rowByTitle(NAMES.needsGrant).locator('.schedule-row-more').click();
  await page.locator('.menu .menu-item', { hasText: '删除' }).click();
  const confirm = page.locator('.confirm-modal');
  await confirm.waitFor();
  await confirm.locator('.button.danger', { hasText: '删除' }).click();
  await confirm.waitFor({ state: 'detached' });
  await page.waitForFunction(name => ![...document.querySelectorAll('.schedule-row')].some(row => row.innerText.includes(name)), NAMES.needsGrant);
  const remaining = await cliJson(['schedule', 'list', '--repo', canonicalWorkspace, '--json']);
  assert.equal(remaining.some(item => item.id === evidence.seed_ids.needsGrant), false, 'the row-menu delete must reach the runtime store');
  evidence.menu_delete = true;

  assert.deepEqual(errors, []);
  Object.assign(evidence, { page_errors: errors, passed: true });
  await writeFile(path.join(output, 'schedules-layout-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  Object.assign(evidence, { passed: false, error: error.message, page_errors: errors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'schedules-layout-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'schedules-layout-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  await writeFile(stopFile, 'stop\n').catch(() => {});
  if (runningRun) {
    const settled = await Promise.race([
      runningRun.then(() => true),
      new Promise(resolve => setTimeout(() => resolve(false), 15000)),
    ]);
    if (!settled) {
      evidence.running_cleanup = 'stop file not observed within 15s';
      runningChild?.kill('SIGTERM');
    }
  }
  if (app) {
    // app.exit can leave the evaluate promise pending when the window was
    // zoomed or resized; never let cleanup hang the acceptance.
    await Promise.race([
      app.evaluate(({ app }) => app.exit(0)).catch(() => {}),
      new Promise(resolve => setTimeout(resolve, 5000)),
    ]);
    const electronProcess = app.process();
    if (electronProcess && electronProcess.exitCode === null && !electronProcess.killed) electronProcess.kill('SIGKILL');
  }
  // The CLI-seeded run may leave a resident scheduler for this isolated HOME.
  if (process.platform !== 'win32') {
    await exec('pkill', ['-f', temporary], { timeout: 5000 }).catch(() => {});
  }
  server.closeAllConnections?.();
  await new Promise(resolve => server.close(resolve));
}
