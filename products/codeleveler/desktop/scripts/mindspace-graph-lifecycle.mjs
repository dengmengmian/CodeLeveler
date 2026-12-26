// Real graph lifecycle probe. Requires the generated 1000/10000 fixtures
// from mindspace-graph-ux-v2-1-bench.mjs, offline while they are copied.
// Run with LEVELER_BINARY, LEVELER_BENCH_FIXTURES and LEVELER_LIFECYCLE_OUT.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cp, lstat, mkdir, mkdtemp, readFile, readdir, realpath, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const desktop = path.resolve(process.env.LEVELER_GRAPH_ROOT || fileURLToPath(new URL('..', import.meta.url)));
const { _electron: electron } = createRequire(path.join(desktop, 'package.json'))('playwright');
const binary = path.resolve(process.env.LEVELER_BINARY || path.join(desktop, '../../../target/debug/leveler'));
const fixtures = path.resolve(process.env.LEVELER_BENCH_FIXTURES || '/tmp/mindspace-v21-fixtures');
const output = path.resolve(process.env.LEVELER_LIFECYCLE_OUT || path.join(os.tmpdir(), 'graph-lifecycle.json'));
const cycles = 40;
const sha = value => createHash('sha256').update(value).digest('hex');
const report = {
  started: new Date().toISOString(), desktop, binary, sha256: sha(await readFile(binary)),
  node: process.version, os: os.release(), cycles, datasets: {}, errors: [],
  units: 'Heap bytes, working set KiB, CPU percent over interval since previous getAppMetrics, elapsed ms',
};
await mkdir(path.dirname(output), { recursive: true });

async function fixture(size) {
  // Never follow paths from the source manifest. Copy only the synthetic
  // Vault and state, without any sessions, auth, preferences or live profile.
  const source = path.join(fixtures, size, 'home/mindspace');
  const temp = await realpath(await mkdtemp(path.join(os.tmpdir(), 'ms-life-')));
  const vault = path.join(temp, 'vault');
  const state = path.join(temp, 'state');
  const profile = path.join(temp, 'profile');
  const leveler = path.join(temp, '.leveler');
  await mkdir(leveler);
  await mkdir(profile);
  const marker = JSON.parse(await readFile(path.join(source, 'vault/.mindspace/space.json'), 'utf8'));
  assert.equal(marker.name, 'Graph UX V2.1 ' + size);
  assert.match(marker.space_id, /^sp_[0-9a-z]+$/);
  for (const name of ['vault', 'state']) {
    await cp(path.join(source, name), path.join(temp, name), {
      recursive: true, filter: async file => {
        const entry = await lstat(file);
        assert.ok(entry.isFile() || entry.isDirectory(), 'unsafe fixture entry');
        assert.ok(!file.endsWith('-wal') || !entry.size, 'fixture must be offline');
        return true;
      },
    });
  }
  const sqlPath = vault.replaceAll("'", "''");
  const count = execFileSync('sqlite3', [path.join(state, 'state.sqlite'),
    "UPDATE spaces SET vault_path='" + sqlPath + "' WHERE space_id='" + marker.space_id + "'; SELECT changes();"],
  { encoding: 'utf8' });
  assert.equal(count.trim(), '1');
  await writeFile(path.join(leveler, 'config.toml'), [
    'lang = "zh"', '[mindspace]', 'enabled = true',
    'vault_path = ' + JSON.stringify(vault), 'state_path = ' + JSON.stringify(state),
    'space_id = ' + JSON.stringify(marker.space_id), 'auto_capture = false', 'auto_dream = false', '',
  ].join('\n'), { mode: 0o600 });
  const env = {
    PATH: process.env.PATH, HOME: temp, USERPROFILE: temp, TMPDIR: temp,
    XDG_CACHE_HOME: path.join(temp, 'cache'), LEVELER_HOME: leveler,
    LEVELER_BINARY: binary, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '6',
  };
  return { temp, vault, profile, env };
}

async function vaultHash(root) {
  const digest = createHash('sha256');
  for (const name of (await readdir(root, { recursive: true })).sort()) {
    const full = path.join(root, name);
    if ((await lstat(full)).isFile()) digest.update(name).update('\0').update(await readFile(full)).update('\0');
  }
  return digest.digest('hex');
}

function alive(pid) {
  assert.ok(Number.isInteger(pid) && pid > 0);
  try { process.kill(pid, 0); return true; }
  catch (error) { if (error.code === 'ESRCH') return false; throw error; }
}
async function waitExit(pid) {
  const start = Date.now();
  while (alive(pid) && Date.now() - start < 10000) await delay(50);
  return { pid, exited: !alive(pid), elapsedMs: Date.now() - start };
}

// Use a separate CDP session so worker heap samples describe the worker's V8
// isolate. This runs in the Electron main process, never in the graph code.
async function attachProbe(win) {
  const cdp = win.webContents.debugger;
  const live = new Set();
  const events = [];
  let peak = 0;
  cdp.attach();
  cdp.on('message', (_, method, arg) => {
    if (method === 'Target.attachedToTarget' && arg.targetInfo.type === 'worker') {
      live.add(arg.sessionId);
      peak = Math.max(peak, live.size);
      events.push({ created: Date.now(), script: arg.targetInfo.url, live: live.size });
    } else if (method === 'Target.detachedFromTarget' && live.delete(arg.sessionId)) {
      events.push({ closed: Date.now(), live: live.size });
    }
  });
  await cdp.sendCommand('Target.setAutoAttach', { autoAttach: true, waitForDebuggerOnStart: false, flatten: true });
  const read = async () => ({
    heap: await cdp.sendCommand('Runtime.getHeapUsage'),
    dom: await cdp.sendCommand('Memory.getDOMCounters'),
    workers: await Promise.all([...live].map(id => cdp.sendCommand('Runtime.getHeapUsage', {}, id))),
  });
  return {
    counts: () => ({ peak, live: live.size, events }),
    async snapshot() {
      const before = await read();
      await cdp.sendCommand('HeapProfiler.collectGarbage');
      for (const id of live) await cdp.sendCommand('HeapProfiler.collectGarbage', {}, id);
      const after = await read();
      return { before, after };
    },
  };
}

async function metrics(app, pid) {
  return app.evaluate(({ app }, rendererPid) => {
    const all = app.getAppMetrics();
    const renderer = all.find(p => p.pid === rendererPid);
    return {
      at: Date.now(),
      totalKiB: all.reduce((sum, p) => sum + p.memory.workingSetSize, 0),
      totalCPU: all.reduce((sum, p) => sum + p.cpu.percentCPUUsage, 0),
      rendererKiB: renderer?.memory.workingSetSize ?? null,
      rendererCPU: renderer?.cpu.percentCPUUsage ?? null,
    };
  }, pid);
}

async function observe(app, pid, action) {
  const samples = [];
  let monitoring = true;
  await metrics(app, pid);
  const sampling = (async () => {
    while (monitoring) {
      await delay(50);
      samples.push(await metrics(app, pid));
    }
  })();
  try { await action(); }
  finally { monitoring = false; await sampling; }
  return samples;
}

const settled = page => page.locator('.ms-graph-view[data-settled="true"] .ms-gnode').first().waitFor({ state: 'attached' });
async function graphData(page) {
  const data = await page.evaluate(() => {
    const root = document.querySelector('.ms-graph-view');
    const nodes = [...root.querySelectorAll('.ms-gnode')].map(n => [n.dataset.nodeId, n.getAttribute('transform')]);
    return {
      indexed: Number(root.dataset.totalIndexed), rendered: root.querySelectorAll('.ms-gnode:not(.ms-gnode-stub)').length,
      edges: root.querySelectorAll('.ms-gedge').length, runner: root.dataset.layoutRunner, nodes,
    };
  });
  const { nodes, ...stats } = data;
  assert.ok(nodes.every(([id, t]) => id && t && !/NaN|Infinity/.test(t)));
  return { ...stats, positions: sha(JSON.stringify(nodes)) };
}

async function exerciseWindow(app, chat, size, result, round) {
  const [page] = await Promise.all([app.waitForEvent('window', { timeout: 30000 }), chat.locator('#nav-knowledge').click()]);
  page.setDefaultTimeout(30000);
  const win = await app.browserWindow(page);
  const pid = await win.evaluate(w => { w.setSize(1280, 800); return w.webContents.getOSProcessId(); });
  assert.ok(alive(pid));
  const probe = await win.evaluateHandle(attachProbe);
  const data = { pid, tabs: [] };
  result.windows.push(data);
  const snapshot = async () => ({ ...await probe.evaluate(p => p.snapshot()), process: await metrics(app, pid) });
  await page.locator('.ms-tree-row.ms-dir-row').first().waitFor();
  const open = async () => {
    await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').first().click();
    await settled(page);
  };
  if (round === 0) {
    data.initial = await snapshot();
    for (let n = 0; n < cycles; n++) {
      const tab = {};
      data.tabs.push(tab);
      tab.loading = await observe(app, pid, open);
      tab.graph = await graphData(page);
      if (n === 0) {
        result.initialGraph = tab.graph;
        assert.equal(tab.graph.indexed, Number(size));
        assert.equal(tab.graph.rendered, Math.min(Number(size), 2000));
        assert.ok(tab.graph.edges > 0);
        assert.equal(tab.graph.runner, 'worker');
        await metrics(app, pid);
        // Keep the final paint and compositor warm-up separate from idle.
        await delay(1500);
        data.afterLoad = await metrics(app, pid);
        data.idle = [];
        for (let i = 0; i < 3; i++) {
          await delay(1500);
          data.idle.push(await metrics(app, pid));
        }
        const before = await probe.evaluate(p => p.counts().events.length);
        data.interaction = await observe(app, pid, async () => {
          const input = page.locator('input[aria-label="搜索图谱节点"]');
          for (const query of ['知识', 'Knowledge', '0001', '节点', 'Knowledge']) await input.fill(query);
          await page.locator('.ms-graph-search-row .ms-graph-search-title').filter({ hasText: 'Knowledge' }).first().waitFor();
          await page.locator('.ms-gnode.ms-match').first().waitFor({ state: 'attached' });
          await input.press('Escape');
        });
        data.searchWorkerEvents = await probe.evaluate(p => p.counts().events.length) - before;
      } else if (n % 2 === 1) {
        await page.locator('.ms-graph-settings-trigger').click();
        const relayout = page.getByRole('button', { name: '重新布局' });
        // Wait for the first worker to actually start before superseding it.
        const initial = await probe.evaluate(p => p.counts().events.length);
        const started = page.waitForEvent('worker', { timeout: 5000 });
        await relayout.click();
        await started;
        tab.pending = await page.locator('.ms-graph-view').getAttribute('data-layout-runner');
        await relayout.click();
        await settled(page);
        tab.relayout = await graphData(page);
        tab.workerEvents = await probe.evaluate(p => p.counts().events.length) - initial;
        assert.equal(tab.relayout.runner, 'worker');
        assert.equal(tab.relayout.positions, result.initialGraph.positions);
      }
      assert.equal(tab.graph.positions, result.initialGraph.positions);
      tab.open = await snapshot();
      await page.locator('.ms-tab[data-key="graph"] .ms-tab-close').click();
      await page.locator('.ms-graph-view').waitFor({ state: 'detached' });
      await page.locator('.ms-home-view').waitFor();
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
      tab.closed = await snapshot();
      console.log(size, n + 1, tab.graph.runner, 'closed', tab.closed.after.heap.usedSize, tab.closed.after.dom, tab.closed.after.workers.length);
    }
    await metrics(app, pid);
    await delay(1500);
    data.closedIdle = await metrics(app, pid);
  } else {
    await open();
    data.reopened = await graphData(page);
    assert.equal(data.reopened.positions, result.initialGraph.positions);
    data.active = await snapshot();
  }
  data.worker = await probe.evaluate(p => p.counts());
  data.preClose = await metrics(app, pid);
  const closed = page.waitForEvent('close', { timeout: 10000 });
  await win.evaluate(w => w.close());
  await closed;
  data.exit = await waitExit(pid);
  data.postClose = await metrics(app, pid);
  await probe.dispose();
  await win.dispose();
}

function summarize(result) {
  const first = result.windows[0];
  const stable = first.tabs.slice(2).map(t => t.closed.after);
  const median = a => [...a].sort((x, y) => x - y)[Math.floor(a.length / 2)];
  const drift = value => median(stable.slice(-3).map(value)) - median(stable.slice(0, 3).map(value));
  // Compare post-GC windows after warming the data and layout caches. Report
  // the raw samples too; this is a finite retention check, not a proof for all time.
  result.drift = {
    heapBytes: drift(s => s.heap.usedSize),
    listeners: drift(s => s.dom.jsEventListeners),
    nodes: drift(s => s.dom.nodes),
  };
  const tail = first.tabs.slice(-20).map(t => t.closed.process.rendererKiB);
  result.drift.last20RendererKiB = median(tail.slice(10)) - median(tail.slice(0, 10));
  result.cancellations = first.tabs.filter(t => t.pending === 'pending' && t.workerEvents >= 3).length;
  result.checks = {
    metricsAvailable: first.idle.length > 0 && first.idle.every(s => Number.isFinite(s.rendererCPU))
      && first.tabs.every(t => [t.open.process, t.closed.process].every(m => Number.isFinite(m.rendererKiB) && m.rendererKiB > 0)),
    cancellationObserved: result.cancellations > 0,
    idleSettles: median(first.idle.map(s => s.rendererCPU)) <= 1,
    // Allow retained native allocation pools but fail a growing working set.
    rendererBounded: result.drift.last20RendererKiB < 16 * 1024,
    noWorkerAfterTabClose: first.tabs.every(t => !t.closed.after.workers.length) && !first.worker.live,
    measuredWorkers: first.tabs.filter((_, i) => i === 0 || i % 2 === 1).every(t => t.open.after.workers.length === 1),
    searchReusesWorker: first.searchWorkerEvents === 0,
    fullWindowCleanup: result.windows.every(w => w.exit.exited && w.postClose.rendererKiB === null),
    heapBounded: result.drift.heapBytes < 1048576 && first.tabs.every(t => t.closed.after.heap.usedSize < t.open.after.heap.usedSize),
    domBounded: result.drift.nodes < 64 && result.drift.listeners < 8,
    vaultUnchanged: result.vaultBefore === result.vaultAfter,
    electronExited: result.electronExit.exited,
  };
  return Object.values(result.checks).every(Boolean);
}

try {
  for (const size of ['1000', '10000']) {
    const fx = await fixture(size);
    const result = { temp: fx.temp, vaultBefore: await vaultHash(fx.vault), windows: [] };
    report.datasets[size] = result;
    report.version = execFileSync(binary, ['--version'], { env: fx.env, encoding: 'utf8' }).trim();
    const app = await electron.launch({ args: [desktop, '--user-data-dir=' + fx.profile], env: fx.env });
    const pid = app.process().pid;
    try {
      app.on('window', page => {
        page.on('pageerror', err => report.errors.push(err.message));
        page.on('crash', () => report.errors.push('renderer crashed'));
      });
      const chat = await app.firstWindow();
      for (let round = 0; round < 3; round++) await exerciseWindow(app, chat, size, result, round);
    } finally {
      await app.close();
      result.electronExit = await waitExit(pid);
      result.vaultAfter = await vaultHash(fx.vault);
    }
    if (!summarize(result)) process.exitCode = 1;
    console.log(size, result.drift, result.checks);
  }
  if (report.errors.length) process.exitCode = 1;
} catch (error) {
  report.errors.push(error.stack || String(error));
  console.error(error);
  process.exitCode = 1;
} finally {
  report.finished = new Date().toISOString();
  report.passed = !process.exitCode;
  await writeFile(output, JSON.stringify(report, null, 2) + '\n');
  console.log('Evidence:', output);
}
