// MindSpace Graph UX V2.1 benchmark / screenshot harness.
//
// Runs the real Electron Desktop + real Rust Runtime against persistent,
// isolated fixtures. The same script is pointed at the V2 baseline desktop
// root / binary and the V2.1 candidate root / binary to produce a same-data,
// same-machine before/after comparison.
/* global PerformanceObserver */
import { _electron as electron } from 'playwright';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';
import { ensureFixture, prepareFixture, BENCH_SIZES } from './mindspace-graph-ux-v2-1-fixtures.mjs';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const defaultDesktopRoot = path.resolve(scriptDir, '..');
const desktopRoot = path.resolve(process.env.LEVELER_GRAPH_ROOT || defaultDesktopRoot);
const repoRoot = process.env.LEVELER_REPO_ROOT ? path.resolve(process.env.LEVELER_REPO_ROOT) : path.resolve(scriptDir, '../../../..');
const binary = process.env.LEVELER_BINARY
  || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const fixturesRoot = process.env.LEVELER_BENCH_FIXTURES || '/tmp/mindspace-v21-fixtures';
const outPath = process.env.LEVELER_BENCH_OUT || path.join(fixturesRoot, 'bench-default.json');
const label = process.env.LEVELER_BENCH_LABEL || 'candidate';
const sizes = (process.env.LEVELER_BENCH_SIZES || '20,200,1000,10000,real').split(',').map(v => v.trim()).filter(Boolean);
for (const size of sizes) if (!BENCH_SIZES.includes(size)) throw new Error(`unknown size ${size}`);
const shotsDir = process.env.LEVELER_BENCH_SHOTS || '';
const captureShots = Boolean(shotsDir);
if (captureShots) await mkdir(shotsDir, { recursive: true });
await mkdir(path.dirname(outPath), { recursive: true });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

const chatServer = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  const body = (() => { try { return JSON.parse(raw); } catch { return {}; } })();
  if (body?.stream === false) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'graph-ux-v21-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message: { role: 'assistant', content: 'GRAPH_UX_V21_OK' }, finish_reason: 'stop' }] }));
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'graph-ux-v21-fixture', object: 'chat.completion.chunk', created: 1, model: 'fixture-vision', choices: [{ index: 0, delta: { content: 'GRAPH_UX_V21_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'graph-ux-v21-fixture', object: 'chat.completion.chunk', created: 1, model: 'fixture-vision', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => chatServer.listen(0, '127.0.0.1', resolve));
const providerPort = chatServer.address().port;

function desktopLaunchOptions({ root, profile, env, timeout = 60000 }) {
  const installed = process.env.LEVELER_DESKTOP_EXE;
  if (installed) return { executablePath: path.resolve(installed), args: [...(profile ? [`--user-data-dir=${profile}`] : []), ...(shotsDir ? [`--window-size=1280,800`] : [])], env, timeout };
  return { args: [root, ...(profile ? [`--user-data-dir=${profile}`] : [])], env, timeout };
}

async function hashVault(vault) {
  const hash = createHash('sha256');
  const walk = async dir => {
    const entries = await (await import('node:fs/promises')).readdir(dir, { withFileTypes: true }).catch(() => []);
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) await walk(full);
      else if (entry.isFile()) {
        hash.update(path.relative(vault, full).split(path.sep).join('/'));
        hash.update('\0');
        hash.update(await readFile(full));
        hash.update('\0');
      }
    }
  };
  await walk(vault);
  return hash.digest('hex');
}

let activeApp = null;
async function closeActiveApp() {
  if (!activeApp) return;
  const app = activeApp;
  activeApp = null;
  await Promise.race([app.close().catch(() => {}), new Promise(resolve => setTimeout(resolve, 8000))]);
}

async function launchGraphApp(fx, { width = 1280, height = 800 } = {}) {
  const env = { ...fx.env, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '300' };
  delete env.LEVELER_DESKTOP_EXE;
  const started = Date.now();
  const app = await electron.launch(desktopLaunchOptions({ root: desktopRoot, profile: fx.profile, env, timeout: 60000 }));
  activeApp = app;
  const errors = [];
  app.on('window', page => {
    page.on('pageerror', error => errors.push(`pageerror: ${error.message}`));
    page.on('console', msg => {
      if (msg.type() === 'error' && !/DevTools|Autofill|Electron Security Warning|Failed to load resource/.test(msg.text())) errors.push(`console: ${msg.text().slice(0, 300)}`);
    });
  });
  const chat = await app.firstWindow();
  chat.setDefaultTimeout(45000);
  await chat.waitForFunction(() => window.desktop && document.querySelector('#new-session'), null, { timeout: 45000 });
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, fx.workspace);
  await chat.locator('#add-workspace').click();
  const group = chat.locator(`.workspace-group[data-workspace-path="${fx.workspace}"]`);
  await group.waitFor({ timeout: 20000 });
  await group.locator('.group-new').click();
  await chat.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…', null, { timeout: 30000 });
  await chat.locator('#message').fill('Graph UX V2.1 bench probe');
  await chat.locator('#send').click();
  await chat.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('GRAPH_UX_V21_OK'), null, { timeout: 30000 });
  const launchMs = Date.now() - started;
  const windowPromise = app.waitForEvent('window');
  await chat.locator('#nav-knowledge').click();
  const page = await Promise.race([windowPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not open')), 30000))]);
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(`mindspace pageerror: ${error.message}`));
  page.on('console', msg => {
    if (msg.type() === 'error' && !/DevTools|Autofill|Electron Security Warning|Failed to load resource/.test(msg.text())) errors.push(`mindspace console: ${msg.text().slice(0, 300)}`);
  });
  await page.waitForFunction(() => document.querySelector('.ms-shell'), null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('.ms-tree-row.ms-dir-row'), null, { timeout: 30000 });
  await app.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
    win?.setSize(size.width, size.height);
  }, { width, height });
  await page.waitForFunction(size => innerWidth === size.width && innerHeight === size.height, { width, height }, { timeout: 10000 });
  return { app, chat, page, errors, launchMs };
}

async function openGraphPage(page) {
  await page.evaluate(() => {
    window.__benchLongTasks = [];
    window.__benchLongTaskObserver?.disconnect?.();
    try {
      window.__benchLongTaskObserver = new PerformanceObserver(list => {
        for (const entry of list.getEntries()) window.__benchLongTasks.push(Math.round(entry.duration * 10) / 10);
      });
      window.__benchLongTaskObserver.observe({ entryTypes: ['longtask'] });
    } catch { /* longtask unsupported */ }
  });
  const started = Date.now();
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').first().click();
  await page.waitForSelector('.ms-graph-stage', { timeout: 60000 });
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length > 0, null, { timeout: 60000 });
  const firstNodesMs = Date.now() - started;
  await page.waitForFunction(() => document.querySelector('.ms-graph-view')?.dataset.settled === 'true', null, { timeout: 60000 });
  const settledMs = Date.now() - started;
  await sleep(200);
  return { openMs: settledMs, firstNodesMs, settledMs };
}

async function measureGraph(page) {
  return page.evaluate(() => {
    const root = document.querySelector('.ms-graph-view');
    const stage = document.querySelector('.ms-graph-stage');
    const stageRect = stage?.getBoundingClientRect();
    const nodes = [...document.querySelectorAll('.ms-gnode')];
    const realNodeCount = nodes.filter(node => !node.classList.contains('ms-gnode-stub')).length;
    const stubCount = nodes.length - realNodeCount;
    const labels = [...document.querySelectorAll('.ms-glabel')].filter(label => label.style.display !== 'none');
    const edges = [...document.querySelectorAll('.ms-gedge')];
    return {
      stats: document.querySelector('.ms-graph-stats')?.innerText ?? '',
      dataset: { ...(root?.dataset ?? {}) },
      nodeCount: nodes.length,
      realNodeCount,
      stubCount,
      edgeCount: edges.length,
      labelCount: labels.length,
      totalLabels: document.querySelectorAll('.ms-glabel').length,
      workerSupported: typeof Worker !== 'undefined',
      heapMB: performance.memory ? Math.round((performance.memory.usedJSHeapSize / 1048576) * 10) / 10 : null,
      stage: stageRect ? { x: stageRect.x, y: stageRect.y, width: stageRect.width, height: stageRect.height } : null,
      zoom: Number(root?.dataset.zoom ?? 0),
      transforms: [...document.querySelectorAll('.ms-gnode')].slice(0, 40).map(node => node.getAttribute('transform')),
      bodyText: root?.innerText.slice(0, 400) ?? '',
    };
  });
}

async function blankPoint(page) {
  return page.evaluate(() => {
    const stage = document.querySelector('.ms-graph-stage');
    const rect = stage.getBoundingClientRect();
    const nodes = [...document.querySelectorAll('.ms-gnode')].map(node => node.getBoundingClientRect());
    const avoid = box => nodes.some(node => box.x >= node.x - 20 && box.x <= node.x + node.width + 20 && box.y >= node.y - 20 && box.y <= node.y + node.height + 20);
    const candidates = [
      [rect.x + 26, rect.y + rect.height - 30],
      [rect.x + rect.width - 26, rect.y + 26],
      [rect.x + rect.width - 26, rect.y + rect.height - 30],
      [rect.x + 26, rect.y + 26],
      [rect.x + rect.width * 0.08, rect.y + rect.height * 0.92],
    ];
    for (const [x, y] of candidates) if (!avoid({ x, y, width: 1, height: 1 })) return { x, y };
    return { x: candidates[0][0], y: candidates[0][1] };
  });
}

function frameStats(gaps) {
  if (!gaps.length) return { samples: 0, p50: null, p95: null, max: null, dropped: 0, fps: null };
  const sorted = [...gaps].sort((a, b) => a - b);
  const q = p => sorted[Math.min(sorted.length - 1, Math.floor(p * (sorted.length - 1)))];
  const mean = gaps.reduce((a, b) => a + b, 0) / gaps.length;
  return {
    samples: gaps.length,
    p50: Math.round(q(0.5) * 10) / 10,
    p95: Math.round(q(0.95) * 10) / 10,
    max: Math.round(q(1) * 10) / 10,
    dropped: gaps.filter(gap => gap > 33.4).length,
    fps: Math.round((1000 / mean) * 10) / 10,
  };
}

async function measurePanZoom(page) {
  const result = {};
  for (const mode of ['pan', 'zoom']) {
    const blank = await blankPoint(page);
    await page.evaluate(() => {
      window.__frameGaps = [];
      window.__lagSamples = [];
      window.__recordFrames = true;
      let last = 0;
      const tick = ts => {
        if (!window.__recordFrames) return;
        if (last) window.__frameGaps.push(ts - last);
        last = ts;
        window.__frameRaf = requestAnimationFrame(tick);
      };
      window.__frameRaf = requestAnimationFrame(tick);
      let lastLag = performance.now();
      window.__lagTimer = setInterval(() => {
        const now = performance.now();
        window.__lagSamples.push(now - lastLag - 16);
        lastLag = now;
      }, 16);
    });
    const started = Date.now();
    if (mode === 'pan') {
      await page.mouse.move(blank.x, blank.y);
      await page.mouse.down();
      for (let step = 1; step <= 80; step += 1) {
        const dx = Math.round(120 * Math.sin((step / 80) * Math.PI));
        const dy = Math.round(70 * Math.sin((step / 80) * Math.PI));
        await page.mouse.move(blank.x + dx, blank.y - dy);
        await sleep(10);
      }
      await page.mouse.up();
    } else {
      await page.mouse.move(blank.x, blank.y);
      for (let step = 0; step < 60; step += 1) {
        const direction = step < 30 ? -220 : 220;
        await page.mouse.wheel(0, direction);
        await sleep(10);
      }
    }
    const elapsed = Date.now() - started;
    const recorded = await page.evaluate(() => {
      window.__recordFrames = false;
      cancelAnimationFrame(window.__frameRaf);
      clearInterval(window.__lagTimer);
      const lags = window.__lagSamples;
      const maxLag = lags.length ? Math.max(...lags) : 0;
      const p95Lag = lags.length ? [...lags].sort((a, b) => a - b)[Math.floor(lags.length * 0.95)] : 0;
      return { gaps: window.__frameGaps, maxLag: Math.max(0, maxLag), p95Lag: Math.max(0, p95Lag) };
    });
    result[mode] = { ...frameStats(recorded.gaps), maxLagMs: Math.round(recorded.maxLag * 10) / 10, p95LagMs: Math.round(recorded.p95Lag * 10) / 10, elapsedMs: elapsed };
    // Reset view between passes.
    await page.locator('.ms-graph-zoom button[aria-label="重置 / 适配视图"]').click().catch(() => {});
    await sleep(120);
  }
  return result;
}

async function measureSearch(page, fx) {
  const searchInput = page.locator('input[aria-label="搜索图谱节点"]');
  if (!(await searchInput.count())) return { local: null };
  const visibleTitle = await page.evaluate(() => (document.querySelector('.ms-gnode:not(.ms-gnode-stub)')?.getAttribute('aria-label') ?? '').split('（')[0]);
  const query = (visibleTitle || (fx.nodes[Math.min(3, fx.nodes.length - 1)]?.title ?? '')).slice(0, 2);
  const started = Date.now();
  await searchInput.fill(query);
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode.ms-match').length > 0, null, { timeout: 15000 });
  const localMs = Date.now() - started;
  const matchNodes = await page.locator('.ms-gnode.ms-match').count();
  await searchInput.fill('');
  await page.keyboard.press('Escape').catch(() => {});
  await sleep(120);
  return { local: localMs, matchNodes };
}

async function measureProcesses(app, page) {
  const info = await app.evaluate(({ app: electronApp }) => ({
    processes: electronApp.getAppMetrics().map(metric => ({
      type: metric.type,
      pid: metric.pid,
      cpuPercent: Math.round((metric.cpu?.percentCPUUsage ?? 0) * 10) / 10,
      memoryMB: Math.round(((metric.memory?.workingSetSize ?? 0) / 1024) * 10) / 10,
    })),
  }));
  const heap = await page.evaluate(() => (performance.memory ? Math.round((performance.memory.usedJSHeapSize / 1048576) * 10) / 10 : null));
  const totals = { cpuPercent: 0, memoryMB: 0, rendererCpu: 0, rendererMemory: 0 };
  for (const proc of info.processes) {
    totals.cpuPercent += proc.cpuPercent;
    totals.memoryMB += proc.memoryMB;
    if (proc.type === 'Tab' || proc.type === 'Renderer') { totals.rendererCpu += proc.cpuPercent; totals.rendererMemory += proc.memoryMB; }
  }
  return { ...info, heapMB: heap, totals };
}

async function measureIdle(app, page) {
  await sleep(1200);
  const before = await measureProcesses(app, page);
  await sleep(1500);
  const after = await measureProcesses(app, page);
  const delta = Math.max(0, after.totals.cpuPercent - before.totals.cpuPercent);
  return { sample1: before.totals, sample2: after.totals, idle_cpu_percent: after.totals.cpuPercent, idle_cpu_delta: Math.round(delta * 10) / 10, heapMB: after.heapMB };
}

async function runOne(size) {
  let fx = await ensureFixture({ binary, rootDir: fixturesRoot, size, providerPort });
  fx = await prepareFixture(fx, { binary, providerPort });
  const vaultBefore = await hashVault(fx.vault);
  const { app, page, errors, launchMs } = await launchGraphApp(fx);
  const open = await openGraphPage(page);
  const measured = await measureGraph(page);
  const longTasks = await page.evaluate(() => window.__benchLongTasks ?? []);
  const layoutMs = Number(measured.dataset.layoutMs ?? NaN);
  const panZoom = await measurePanZoom(page);
  const search = await measureSearch(page, fx);
  // Hover latency: real mouse to first node, wait for hover class, measure round trip.
  const hoverPoint = await page.evaluate(() => {
    const stage = document.querySelector('.ms-graph-stage');
    const stageRect = stage?.getBoundingClientRect();
    if (!stageRect) return null;
    const candidates = [...document.querySelectorAll('.ms-gnode:not(.ms-gnode-stub)')];
    for (const node of candidates.slice(0, Math.min(candidates.length, 400))) {
      const box = node.getBoundingClientRect();
      const x = box.x + box.width / 2;
      const y = box.y + box.height / 2;
      if (x < stageRect.x + 4 || y < stageRect.y + 4 || x > stageRect.x + stageRect.width - 4 || y > stageRect.y + stageRect.height - 4) continue;
      const hit = document.elementFromPoint(x, y)?.closest?.('.ms-gnode');
      if (hit === node) return { x, y };
    }
    return null;
  });
  let hoverMs = null;
  if (hoverPoint) {
    const hoverStart = Date.now();
    await page.mouse.move(hoverPoint.x, hoverPoint.y);
    await page.waitForFunction(() => Boolean(document.querySelector('.ms-gnode.ms-hovered')), null, { timeout: 5000 }).catch(() => { hoverMs = 'timeout'; });
    if (hoverMs !== 'timeout') hoverMs = Date.now() - hoverStart;
  } else {
    hoverMs = 'no-hit-target';
  }
  await page.mouse.move(10, 10).catch(() => {});
  await sleep(120);
  const idle = await measureIdle(app, page);
  // Reopen stability: leave graph tab and re-enter.
  const stability = await page.evaluate(async () => {
    const before = [...document.querySelectorAll('.ms-gnode')].map(n => n.getAttribute('transform'));
    const tabHome = [...document.querySelectorAll('.ms-tab .ms-tab-name')].find(el => el.textContent === '知识首页');
    tabHome?.closest('.ms-tab')?.click();
    await new Promise(resolve => setTimeout(resolve, 250));
    const tabGraph = [...document.querySelectorAll('.ms-tab .ms-tab-name')].find(el => el.textContent === '知识图谱');
    tabGraph?.closest('.ms-tab')?.click();
    await new Promise(resolve => setTimeout(resolve, 900));
    const after = [...document.querySelectorAll('.ms-gnode')].map(n => n.getAttribute('transform'));
    return { equal: JSON.stringify(before) === JSON.stringify(after), beforeSample: before.slice(0, 5), afterSample: after.slice(0, 5) };
  }).catch(error => ({ equal: false, error: String(error) }));
  // Repeated open/close and memory recovery.
  const heapBeforeCycles = await page.evaluate(() => (performance.memory ? Math.round((performance.memory.usedJSHeapSize / 1048576) * 10) / 10 : null));
  for (let i = 0; i < 4; i += 1) {
    await page.evaluate(async () => {
      const tabHome = [...document.querySelectorAll('.ms-tab .ms-tab-name')].find(el => el.textContent === '知识首页');
      tabHome?.closest('.ms-tab')?.click();
      await new Promise(resolve => setTimeout(resolve, 200));
      const tabGraph = [...document.querySelectorAll('.ms-tab .ms-tab-name')].find(el => el.textContent === '知识图谱');
      tabGraph?.closest('.ms-tab')?.click();
      await new Promise(resolve => setTimeout(resolve, 350));
    });
    await sleep(150);
  }
  await page.waitForFunction(() => document.querySelector('.ms-graph-view')?.dataset.settled === 'true', null, { timeout: 30000 }).catch(() => {});
  await sleep(400);
  const afterCycles = await measureProcesses(app, page);
  const heapAfterCycles = afterCycles.heapMB;
  const diagnosticSnapshot = await page.evaluate(() => {
    const root = document.querySelector('.ms-graph-view');
    const g = window.__msGraphDiagnostics ? { ...window.__msGraphDiagnostics } : null;
    return { dataset: { ...(root?.dataset ?? {}) }, diagnostics: g };
  });

  let shots = [];
  if (captureShots) {
    const snap = async name => {
      const file = path.join(shotsDir, `${label}-${size}-${name}.png`);
      await page.screenshot({ path: file });
      shots.push(file);
    };
    await page.locator('.ms-graph-zoom button[aria-label="重置 / 适配视图"]').click().catch(() => {});
    await sleep(200);
    await snap('overview-light');
    // Hover.
    await page.locator('.ms-gnode').first().hover().catch(() => {});
    await page.waitForFunction(() => Boolean(document.querySelector('.ms-gnode.ms-hovered')), null, { timeout: 5000 }).catch(() => {});
    await snap('hover-light');
    await page.mouse.move(10, 10).catch(() => {});
    // Dark theme.
    const themeBtn = page.getByRole('button', { name: '切换到深色主题' });
    if (await themeBtn.count()) {
      await themeBtn.click().catch(() => {});
      await sleep(250);
      await snap('overview-dark');
      const lightBtn = page.getByRole('button', { name: '切换到浅色主题' });
      if (await lightBtn.count()) await lightBtn.click().catch(() => {});
      await sleep(200);
    }
    // Local graph around a real node whose center is actually clickable
    // (dense graphs may have overlapping hit circles on the first DOM node).
    const localPoint = await page.evaluate(() => {
      const stageRect = document.querySelector('.ms-graph-stage')?.getBoundingClientRect();
      if (!stageRect) return null;
      const candidates = [...document.querySelectorAll('.ms-gnode:not(.ms-gnode-stub)')];
      for (const node of candidates) {
        const box = node.getBoundingClientRect();
        const x = box.x + box.width / 2;
        const y = box.y + box.height / 2;
        if (x < stageRect.x + 4 || y < stageRect.y + 4 || x > stageRect.x + stageRect.width - 4 || y > stageRect.y + stageRect.height - 4) continue;
        if (document.elementFromPoint(x, y)?.closest?.('.ms-gnode') === node) return { x, y };
      }
      return null;
    });
    if (localPoint) await page.mouse.click(localPoint.x, localPoint.y, { button: 'right' });
    const ctx = page.locator('.ms-graph-context-menu .ms-graph-ctx-item').filter({ hasText: '查看局部关系' });
    if (await ctx.count()) {
      await ctx.first().click().catch(() => {});
      await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱'), null, { timeout: 15000 }).catch(() => {});
      await page.waitForFunction(() => document.querySelector('.ms-graph-view')?.dataset.settled === 'true', null, { timeout: 20000 }).catch(() => {});
      await sleep(250);
      await snap('local-light');
      const back = page.locator('.ms-graph-toolbar button').filter({ hasText: '返回全局' });
      if (await back.count()) await back.click().catch(() => {});
      await sleep(250);
    }
  }
  const vaultAfter = await hashVault(fx.vault);
  const result = {
    size,
    label,
    desktopRoot,
    binary,
    launchMs,
    open,
    counts: {
      total_indexed: Number(measured.dataset.totalIndexed ?? NaN),
      returned_nodes: Number(measured.dataset.returnedNodes ?? NaN),
      rendered_nodes: measured.realNodeCount,
      rendered_stubs: measured.stubCount,
      rendered_edges: measured.edgeCount,
      rendered_labels: measured.labelCount,
      total_indexed_edges: measured.dataset.totalEdges ?? null,
      sampled: measured.dataset.sampled ?? null,
      components: measured.dataset.components ?? null,
    },
    dataset: measured.dataset,
    stats_text: measured.stats,
    layout_ms: Number.isFinite(layoutMs) ? layoutMs : null,
    long_tasks: { count: longTasks.length, total_ms: Math.round(longTasks.reduce((a, b) => a + b, 0) * 10) / 10, max_ms: longTasks.length ? Math.max(...longTasks) : 0 },
    pan: panZoom.pan,
    zoom: panZoom.zoom,
    search,
    hover_ms: hoverMs,
    idle,
    stability,
    cycles: { heap_before_mb: heapBeforeCycles, heap_after_mb: heapAfterCycles, processes_after: afterCycles.processes, totals_after: afterCycles.totals },
    diagnostics: diagnosticSnapshot,
    shots,
    vault_hash_before: vaultBefore,
    vault_hash_after: vaultAfter,
    vault_unchanged: vaultBefore === vaultAfter,
    errors,
  };
  result.pass_errors = errors.length === 0;
  await app.close();
  activeApp = null;
  await sleep(250);
  return result;
}

const evidence = {
  label,
  started_at: new Date().toISOString(),
  environment: {
    platform: process.platform,
    arch: process.arch,
    node: process.version,
    electron: (await readFile(path.join(desktopRoot, 'package.json'), 'utf8').then(t => JSON.parse(t).devDependencies?.electron).catch(() => null)),
    os_release: os.release(),
    cpus: os.cpus()[0]?.model ?? 'unknown',
    cpu_count: os.cpus().length,
    total_mem_mb: Math.round(os.totalmem() / 1048576),
    desktop_root: desktopRoot,
    binary,
    binary_sha256: createHash('sha256').update(await readFile(binary)).digest('hex'),
    binary_version: spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout.trim(),
    fixtures_root: fixturesRoot,
  },
  datasets: {},
};
try {
  console.log('environment', evidence.environment);
  for (const size of sizes) {
    console.log(`\n=== ${label} ${size} ===`);
    const started = Date.now();
    const result = await runOne(size);
    result.durationMs = Date.now() - started;
    evidence.datasets[size] = result;
    console.log(JSON.stringify({
      size, counts: result.counts, open_ms: result.open.openMs, first_nodes_ms: result.open.firstNodesMs,
      layout_ms: result.layout_ms, long_tasks: result.long_tasks, pan: result.pan, zoom: result.zoom,
      search: result.search, hover_ms: result.hover_ms, idle: result.idle.idle_cpu_percent,
      heap_after_mb: result.cycles.heap_after_mb, memory_after_mb: result.cycles.totals_after.memoryMB,
      vault_unchanged: result.vault_unchanged, errors: result.errors,
    }));
  }
} catch (error) {
  evidence.fatal = error.stack || String(error);
  console.error('FATAL', error);
  process.exitCode = 1;
} finally {
  await closeActiveApp();
  chatServer.close();
  evidence.finished_at = new Date().toISOString();
  await writeFile(outPath, `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(`\nwrote ${outPath}`);
}