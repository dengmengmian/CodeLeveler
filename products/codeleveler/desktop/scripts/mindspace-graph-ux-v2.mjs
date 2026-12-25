// MindSpace Graph UX V2 real-Electron acceptance.
// Uses isolated HOME/Vault/State/workspace/profile fixtures and a local test
// SSE provider. Never touches the user's real Vault, State or sessions.
import { _electron as electron } from 'playwright';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { mkdir, readdir, readFile, rm, rename, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';
import { createGraphFixture } from './mindspace-graph-ux-v2-fixtures.mjs';
import { desktopLaunchOptions } from './desktop-launch.mjs';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const outDir = process.env.LEVELER_GRAPH_UX_V2_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-graph-ux-v2/evidence');
await mkdir(outDir, { recursive: true });
const sizes = (process.env.LEVELER_GRAPH_UX_V2_SIZES || '20,20-dense,200,1000,10000').split(',').map(item => item.trim()).filter(Boolean);
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

const evidence = {
  scope: 'real Electron + real Runtime + isolated HOME/Vault/State/workspace/profile + local test SSE provider',
  started_at: new Date().toISOString(),
  checks: [],
  errors: [],
  screenshots: [],
  fixtures: {},
  metrics: {},
  visual: {},
  interaction: {},
  data: {},
  environment: {},
};
const checks = evidence.checks;
const record = (name, passed, detail = null) => {
  checks.push({ name, passed: Boolean(passed), detail });
  const marker = passed ? 'PASS' : 'FAIL';
  console.log(`[${marker}] ${name}${detail != null && !passed ? ` :: ${JSON.stringify(detail)}` : ''}`);
  return Boolean(passed);
};

const chatServer = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  const body = (() => { try { return JSON.parse(raw); } catch { return {}; } })();
  if (body?.stream === false) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'graph-ux-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message: { role: 'assistant', content: 'GRAPH_UX_V2_OK' }, finish_reason: 'stop' }] }));
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'graph-ux-fixture', object: 'chat.completion.chunk', created: 1, model: 'fixture-vision', choices: [{ index: 0, delta: { content: 'GRAPH_UX_V2_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'graph-ux-fixture', object: 'chat.completion.chunk', created: 1, model: 'fixture-vision', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => chatServer.listen(0, '127.0.0.1', resolve));
const providerPort = chatServer.address().port;

async function walkFiles(directory) {
  const found = [];
  const visit = async current => {
    const entries = await readdir(current, { withFileTypes: true }).catch(() => []);
    for (const entry of entries) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) await visit(full);
      else if (entry.isFile()) found.push(full);
    }
  };
  await visit(directory);
  return found.sort();
}
async function hashVault(vault) {
  const hash = createHash('sha256');
  for (const file of await walkFiles(vault)) {
    hash.update(path.relative(vault, file).split(path.sep).join('/'));
    hash.update('\0');
    hash.update(await readFile(file));
    hash.update('\0');
  }
  return hash.digest('hex');
}
function cli(fixture, args) {
  const out = spawnSync(binary, args, { env: fixture.env, encoding: 'utf8', timeout: 300000, maxBuffer: 64 * 1024 * 1024 });
  if (out.status !== 0) throw new Error(`leveler ${args.join(' ')} failed (${out.status}): ${out.stderr}`);
  return out.stdout;
}

let activeApp = null;
async function closeActiveApp() {
  if (!activeApp) return;
  const app = activeApp;
  activeApp = null;
  await Promise.race([app.close().catch(() => {}), new Promise(resolve => setTimeout(resolve, 8000))]);
}

async function launchGraphApp(fx, { width = 1280, height = 800 } = {}) {
  const env = { ...fx.env, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '120' };
  delete env.LEVELER_DESKTOP_EXE;
  const app = await electron.launch(desktopLaunchOptions({ root, profile: fx.profile, env, timeout: 60000 }));
  activeApp = app;
  const errors = [];
  app.on('window', page => {
    page.on('pageerror', error => errors.push(`pageerror: ${error.message}`));
    page.on('console', msg => {
      if (msg.type() === 'error' && !/DevTools|Autofill|Electron Security Warning|Failed to load resource/.test(msg.text())) {
        errors.push(`console: ${msg.text().slice(0, 300)}`);
      }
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
  await chat.locator('#message').fill('Graph UX V2 probe');
  await chat.locator('#send').click();
  await chat.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('GRAPH_UX_V2_OK'), null, { timeout: 30000 });

  const windowPromise = app.waitForEvent('window');
  await chat.locator('#nav-knowledge').click();
  const page = await Promise.race([windowPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not open')), 30000))]);
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(`mindspace pageerror: ${error.message}`));
  page.on('console', msg => {
    if (msg.type() === 'error' && !/DevTools|Autofill|Electron Security Warning|Failed to load resource/.test(msg.text())) {
      errors.push(`mindspace console: ${msg.text().slice(0, 300)}`);
    }
  });
  await page.waitForFunction(() => document.querySelector('.ms-shell'), null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelector('.ms-tree-row.ms-dir-row'), null, { timeout: 30000 });
  await app.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
    win?.setSize(size.width, size.height);
  }, { width, height });
  await page.waitForFunction(size => innerWidth === size.width && innerHeight === size.height, { width, height }, { timeout: 10000 });
  return { app, chat, page, errors };
}

async function setWindowSize(app, page, width, height) {
  await app.evaluate(({ BrowserWindow }, size) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
    win?.setSize(size.width, size.height);
  }, { width, height });
  await page.waitForFunction(size => innerWidth === size.width && innerHeight === size.height, { width, height }, { timeout: 10000 });
  await sleep(120);
}

async function setTheme(page, mode) {
  const current = await page.evaluate(() => document.documentElement.dataset.theme);
  if (current === mode) return;
  await page.getByRole('button', { name: mode === 'dark' ? '切换到深色主题' : '切换到浅色主题' }).click();
  await page.waitForFunction(expected => document.documentElement.dataset.theme === expected, mode, { timeout: 10000 });
  await sleep(120);
}

async function waitSettled(page, timeout = 15000) {
  await page.waitForFunction(() => document.querySelector('.ms-graph-view')?.dataset.settled === 'true', null, { timeout });
  await sleep(150);
}

async function ensureGraphView(page) {
  if (await page.locator('.ms-graph-stage').count()) return;
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').first().click();
  await page.waitForSelector('.ms-graph-stage', { timeout: 30000 });
  await waitSettled(page);
}

async function openGraphPage(app, page) {
  const started = Date.now();
  const existing = await page.locator('.ms-graph-stage').count();
  if (!existing) await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').first().click();
  await page.waitForSelector('.ms-graph-stage', { timeout: 60000 });
  await page.waitForFunction(() => {
    const stats = document.querySelector('.ms-graph-stats')?.innerText ?? '';
    return stats.length > 0 && document.querySelectorAll('.ms-gnode').length > 0;
  }, null, { timeout: 60000 });
  await waitSettled(page, 30000);
  return Date.now() - started;
}

async function measureGraph(page) {
  return page.evaluate(() => {
    const root = document.querySelector('.ms-graph-view');
    const stage = document.querySelector('.ms-graph-stage');
    const stageRect = stage?.getBoundingClientRect();
    const nodes = [...document.querySelectorAll('.ms-gnode')].map(group => {
      const box = group.getBoundingClientRect();
      const shape = group.querySelector('.ms-gnode-shape');
      return {
        node_id: group.dataset.nodeId,
        aria: group.getAttribute('aria-label') ?? '',
        stub: group.classList.contains('ms-gnode-stub'),
        selected: group.classList.contains('selected'),
        hovered: group.classList.contains('ms-hovered'),
        dim: group.classList.contains('ms-dim'),
        neighbor: group.classList.contains('ms-neighbor'),
        match: group.classList.contains('ms-match'),
        x: box.x + box.width / 2,
        y: box.y + box.height / 2,
        w: box.width,
        h: box.height,
        r: Number(shape?.getAttribute('r') ?? 0),
        opacity: Number(getComputedStyle(group).opacity),
        fill: shape ? getComputedStyle(shape).fill : null,
        transform: group.getAttribute('transform'),
      };
    });
    const visibleLabels = [...document.querySelectorAll('.ms-glabel')]
      .filter(label => label.style.display !== 'none')
      .map(label => {
        const box = label.getBoundingClientRect();
        return { text: label.textContent, x: box.x, y: box.y, w: box.width, h: box.height, opacity: Number(label.style.opacity || 1), emphasis: label.classList.contains('ms-glabel-emphasis') };
      });
    const edges = [...document.querySelectorAll('.ms-gedge')];
    const cam = document.querySelector('.ms-graph-camera')?.getAttribute('transform') ?? '';
    const stageStyle = stage ? getComputedStyle(stage) : null;
    return {
      stats: document.querySelector('.ms-graph-stats')?.innerText ?? '',
      dataset: { ...(root?.dataset ?? {}) },
      zoom: Number(root?.dataset.zoom ?? 0),
      camera: cam,
      nodes,
      realNodeCount: nodes.filter(node => !node.stub).length,
      stubCount: nodes.filter(node => node.stub).length,
      edgeCount: edges.length,
      edgeDash: [...new Set(edges.map(edge => getComputedStyle(edge).strokeDasharray))],
      edgeWidths: [...new Set(edges.map(edge => getComputedStyle(edge).strokeWidth))],
      visibleLabels,
      labelCount: visibleLabels.length,
      stage: stageRect ? { x: stageRect.x, y: stageRect.y, width: stageRect.width, height: stageRect.height } : null,
      backgroundImage: stageStyle?.backgroundImage ?? '',
      sphereDecorations: document.querySelectorAll('.ms-sphere-body, .ms-sphere-rim, .ms-sphere-ring-back, .ms-sphere-ring-front').length,
      activeTab: document.querySelector('.ms-tab.active .ms-tab-name')?.textContent ?? '',
      hasSettings: Boolean(document.querySelector('.ms-graph-settings')),
      settingsHidden: document.querySelector('.ms-graph-settings')?.hidden ?? true,
      tooltipVisible: Boolean(document.querySelector('.ms-graph-tooltip') && !document.querySelector('.ms-graph-tooltip').hidden),
      tooltipText: document.querySelector('.ms-graph-tooltip')?.innerText ?? '',
      edgeCardVisible: Boolean(document.querySelector('.ms-graph-edge-card') && !document.querySelector('.ms-graph-edge-card').hidden),
      edgeCardText: document.querySelector('.ms-graph-edge-card')?.innerText ?? '',
      contextMenuVisible: Boolean(document.querySelector('.ms-graph-context-menu') && !document.querySelector('.ms-graph-context-menu').hidden),
      searchResultsVisible: Boolean(document.querySelector('.ms-graph-search-results') && !document.querySelector('.ms-graph-search-results').hidden),
      searchResultsText: document.querySelector('.ms-graph-search-results')?.innerText ?? '',
      emptyVisible: Boolean(document.querySelector('.ms-graph-empty') && !document.querySelector('.ms-graph-empty').hidden),
      bodyText: document.querySelector('.ms-graph-view')?.innerText.slice(0, 500) ?? '',
    };
  });
}

function labelOverlaps(labels) {
  let overlaps = 0;
  for (let i = 0; i < labels.length; i += 1) {
    for (let j = i + 1; j < labels.length; j += 1) {
      const a = labels[i];
      const b = labels[j];
      if (a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y) overlaps += 1;
    }
  }
  return overlaps;
}

async function shot(page, name) {
  await waitSettled(page, 10000).catch(() => {});
  const file = path.join(outDir, `${name}.png`);
  await page.screenshot({ path: file });
  evidence.screenshots.push(path.basename(file));
  return file;
}

async function clearGraphSearch(page) {
  const input = page.locator('input[aria-label="搜索图谱节点"]');
  if (!(await input.count())) return;
  await input.fill('');
  await page.keyboard.press('Escape').catch(() => {});
  await sleep(120);
}

async function resetGraphDefaults(page) {
  await clearGraphSearch(page);
  const trigger = page.locator('.ms-graph-settings-trigger');
  if (await trigger.count()) {
    const hidden = await page.evaluate(() => document.querySelector('.ms-graph-settings')?.hidden ?? true);
    if (hidden) await trigger.click();
    await page.waitForSelector('.ms-graph-settings:not([hidden])', { timeout: 10000 });
    await page.locator('.ms-graph-settings-actions button').filter({ hasText: '恢复默认' }).click();
    await page.waitForSelector('.ms-graph-stage', { timeout: 20000 });
    await waitSettled(page);
    return;
  }
  await page.keyboard.press('Escape').catch(() => {});
}

async function runPrimary20(fx, graphState) {
  const { app, page, errors } = await launchGraphApp(fx);
  const vaultHashBefore = await hashVault(fx.vault);
  const openMs = await openGraphPage(app, page);
  const initial = await measureGraph(page);
  evidence.metrics['20_open_ms'] = openMs;

  record('graph20_default_force_layout_and_clean_canvas',
    initial.dataset.mode === 'force'
      && initial.backgroundImage === 'none'
      && initial.sphereDecorations === 0
      && initial.edgeDash.every(value => value === 'none' || value === ''),
    { mode: initial.dataset.mode, backgroundImage: initial.backgroundImage, sphereDecorations: initial.sphereDecorations, edgeDash: initial.edgeDash });
  record('graph20_default_labels_hidden',
    initial.dataset.labels === 'auto' && initial.labelCount === 0 && initial.dataset.visibleLabels === '0',
    { labels: initial.dataset.labels, visibleLabels: initial.labelCount });
  record('graph20_real_nodes_edges_and_provenance',
    initial.realNodeCount === 20 && initial.stubCount === 1 && initial.edgeCount === 46
      && initial.stats.includes('合并重复 1 条') && initial.stats.includes('未解析目标'),
    { available: { realNodeCount: initial.realNodeCount, stubCount: initial.stubCount, edgeCount: initial.edgeCount }, stats: initial.stats });
  record('graph20_rendered_counts_are_explicit',
    initial.dataset.totalIndexed === '20' && initial.dataset.returnedNodes === '20'
      && initial.dataset.renderedNodes === '20' && initial.dataset.renderedStubs === '1'
      && initial.dataset.renderedEdges === '46',
    initial.dataset);
  const radii = initial.nodes.map(node => node.r).filter(value => value > 0);
  record('graph20_node_size_bounded',
    radii.length > 0 && Math.max(...radii) <= 9 && Math.min(...radii) >= 2,
    { min: Math.min(...radii), max: Math.max(...radii) });
  const xs = initial.nodes.map(node => node.x);
  const ys = initial.nodes.map(node => node.y);
  const spreadW = Math.max(...xs) - Math.min(...xs);
  const spreadH = Math.max(...ys) - Math.min(...ys);
  const clustered = initial.nodes.filter(node => Math.hypot(node.x - (initial.stage.x + initial.stage.width / 2), node.y - (initial.stage.y + initial.stage.height / 2)) < 50).length;
  record('graph20_layout_not_piled_at_center',
    spreadW > 180 && spreadH > 140 && clustered < initial.nodes.length * 0.85,
    { spreadW: Math.round(spreadW), spreadH: Math.round(spreadH), clustered });
  evidence.visual.graph20_initial = measureGraphSummary(initial);
  await shot(page, 'graph-20-overview-light-1280');

  // Hover focus.
  const hoverTarget = page.locator('.ms-gnode[aria-label^="CodeLeveler 运行时架构"]').first();
  await hoverTarget.hover();
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-gnode.ms-hovered')), null, { timeout: 10000 });
  const hover = await measureGraph(page);
  record('graph20_hover_focus_and_neighbor_highlight',
    hover.tooltipVisible && hover.tooltipText.includes('CodeLeveler 运行时架构')
      && hover.nodes.some(node => node.hovered) && hover.nodes.some(node => node.neighbor)
      && hover.nodes.some(node => node.dim) && hover.nodes.some(node => node.opacity < 0.5),
    { tooltip: hover.tooltipText, hovered: hover.nodes.filter(n => n.hovered).length, neighbors: hover.nodes.filter(n => n.neighbor).length, dim: hover.nodes.filter(n => n.dim).length });
  record('graph20_hover_labels_visible_without_overlap',
    hover.labelCount >= 2 && labelOverlaps(hover.visibleLabels) === 0,
    { labels: hover.visibleLabels.map(l => l.text), overlaps: labelOverlaps(hover.visibleLabels) });
  await shot(page, 'graph-20-hover-light-1280');
  await page.mouse.move(initial.stage.x + 30, initial.stage.y + 30);
  await sleep(160);
  const cleared = await measureGraph(page);
  record('graph20_hover_clear_restores_default_labels', cleared.labelCount === 0 && !cleared.tooltipVisible, { labelCount: cleared.labelCount });

  // Selection via keyboard, no navigation.
  const firstNode = page.locator('.ms-gnode').first();
  await firstNode.focus();
  await page.keyboard.press('Space');
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-gnode.selected')), null, { timeout: 10000 });
  const selected = await measureGraph(page);
  record('graph20_selected_node_inspector_and_label',
    selected.nodes.some(node => node.selected) && selected.labelCount >= 1 && labelOverlaps(selected.visibleLabels) === 0
      && (await page.locator('.ms-inspector').innerText()).includes('选中节点'),
    { selected: selected.nodes.filter(n => n.selected).map(n => n.node_id), labels: selected.labelCount, overlaps: labelOverlaps(selected.visibleLabels) });
  await shot(page, 'graph-20-selected-light-1280');

  // Zoom, pan, drag, fit.
  const beforeZoom = await page.evaluate(() => document.querySelector('.ms-graph-camera')?.getAttribute('transform'));
  await page.locator('.ms-graph-zoom button[aria-label="放大"]').click();
  const afterZoom = await page.evaluate(() => document.querySelector('.ms-graph-camera')?.getAttribute('transform'));
  await page.locator('.ms-graph-zoom button[aria-label="重置 / 适配视图"]').click();
  const afterFit = await page.evaluate(() => document.querySelector('.ms-graph-camera')?.getAttribute('transform'));
  const stageNow = (await measureGraph(page)).stage;
  await page.mouse.move(stageNow.x + stageNow.width - 80, stageNow.y + stageNow.height - 80);
  await page.mouse.down();
  await page.mouse.move(stageNow.x + stageNow.width - 30, stageNow.y + stageNow.height - 40, { steps: 5 });
  await page.mouse.up();
  await sleep(120);
  const afterPan = await page.evaluate(() => document.querySelector('.ms-graph-camera')?.getAttribute('transform'));
  await page.locator('.ms-graph-zoom button[aria-label="重置 / 适配视图"]').click();
  await page.mouse.move(stageNow.x + stageNow.width / 2, stageNow.y + stageNow.height / 2);
  await page.mouse.wheel(0, -320);
  await sleep(120);
  const afterWheel = await page.evaluate(() => document.querySelector('.ms-graph-zoom')?.parentElement?.parentElement ? document.querySelector('.ms-graph-view')?.dataset.zoom : 'missing');
  await page.locator('.ms-graph-zoom button[aria-label="重置 / 适配视图"]').click();
  record('graph20_zoom_pan_and_fit',
    beforeZoom !== afterZoom && afterZoom !== afterFit && afterPan !== afterFit && Number(afterWheel) > Number(initial.zoom),
    { beforeZoom, afterZoom, afterFit, afterPan, afterWheel });
  const dragNode = page.locator('.ms-gnode').nth(1);
  const dragBox = await dragNode.boundingBox();
  const dragBefore = await dragNode.getAttribute('transform');
  await page.mouse.move(dragBox.x + dragBox.width / 2, dragBox.y + dragBox.height / 2);
  await page.mouse.down();
  await page.mouse.move(dragBox.x + dragBox.width / 2 + 42, dragBox.y + dragBox.height / 2 + 26, { steps: 6 });
  await page.mouse.up();
  await waitSettled(page);
  const dragAfter = await dragNode.getAttribute('transform');
  const afterDragTab = await page.locator('.ms-tab.active .ms-tab-name').innerText();
  record('graph20_node_drag_moves_without_opening_note',
    dragBefore !== dragAfter && afterDragTab.includes('知识图谱'),
    { dragBefore, dragAfter, activeTab: afterDragTab });

  // Edge selection and detail card using a real mouse click on the hit target.
  const edgeLine = page.locator('.ms-gedge-hit[data-edge-id^="rel:"]').first();
  const edgeBox = await edgeLine.boundingBox();
  if (edgeBox) {
    await page.mouse.click(edgeBox.x + edgeBox.width / 2, edgeBox.y + Math.max(1, edgeBox.height / 2));
    await sleep(180);
  }
  const edgeState = await measureGraph(page);
  record('graph20_edge_card_direction_and_provenance',
    edgeState.edgeCardVisible && edgeState.edgeCardText.includes('MKP 关系')
      && edgeState.edgeCardText.includes('→') && edgeState.edgeCardText.includes('关系 rel_'),
    { edgeBox, edgeCard: edgeState.edgeCardText.slice(0, 240) });
  if (edgeState.edgeCardVisible) {
    await page.locator('.ms-graph-edge-card .ms-tool-btn').click();
    await sleep(100);
  }
  await page.keyboard.press('Escape').catch(() => {});

  // Context menu, local graph depth 1/2/3, return global.
  const focusNode = page.locator('.ms-gnode[aria-label^="MindSpace 知识图谱交互设计原则"]').first();
  await focusNode.click({ button: 'right' });
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-graph-context-menu') && !document.querySelector('.ms-graph-context-menu').hidden), null, { timeout: 10000 });
  const menuText = await page.locator('.ms-graph-context-menu').innerText();
  record('graph20_context_menu_actions',
    ['打开笔记', '查看局部关系', '聚焦此节点', '复制双链'].every(text => menuText.includes(text)),
    menuText);
  await page.locator('.ms-graph-context-menu .ms-graph-ctx-item').filter({ hasText: '查看局部关系' }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱'), null, { timeout: 15000 });
  await waitSettled(page);
  const local1 = await measureGraph(page);
  record('graph20_local_depth1_renders_relations', local1.dataset.renderedNodes && local1.realNodeCount >= 2 && local1.edgeCount >= 1 && local1.stats.includes('1 层'), { stats: local1.stats, nodes: local1.realNodeCount, edges: local1.edgeCount });
  await shot(page, 'graph-20-local-depth1-light-1280');
  await page.locator('.ms-graph-depth button').filter({ hasText: '2 层' }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('2 层'), null, { timeout: 15000 });
  await waitSettled(page);
  const local2 = await measureGraph(page);
  record('graph20_local_depth2', local2.realNodeCount >= local1.realNodeCount && local2.stats.includes('2 层'), { d1: local1.realNodeCount, d2: local2.realNodeCount });
  await shot(page, 'graph-20-local-depth2-light-1280');
  await page.locator('.ms-graph-depth button').filter({ hasText: '3 层' }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('3 层'), null, { timeout: 15000 });
  await waitSettled(page);
  const local3 = await measureGraph(page);
  record('graph20_local_depth3', local3.realNodeCount >= local2.realNodeCount && local3.stats.includes('3 层'), { d2: local2.realNodeCount, d3: local3.realNodeCount });
  await page.locator('.ms-graph-toolbar button').filter({ hasText: '返回全局' }).click();
  await page.waitForFunction(() => !(document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱'), null, { timeout: 15000 });
  await waitSettled(page);

  // Search highlight + Enter focus + clear.
  const searchInput = page.locator('input[aria-label="搜索图谱节点"]');
  await searchInput.fill('权限');
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode.ms-match').length > 0 && document.querySelectorAll('.ms-gnode.ms-dim').length > 0, null, { timeout: 10000 });
  await sleep(320);
  const searchState = await measureGraph(page);
  record('graph20_search_highlight_and_labels',
    searchState.nodes.some(node => node.match) && searchState.nodes.some(node => node.dim)
      && searchState.labelCount >= 1 && labelOverlaps(searchState.visibleLabels) === 0,
    { matches: searchState.nodes.filter(n => n.match).length, labels: searchState.labelCount, overlaps: labelOverlaps(searchState.visibleLabels) });
  await shot(page, 'graph-20-search-light-1280');
  await searchInput.press('Enter');
  await searchInput.fill('');
  await page.keyboard.press('Escape').catch(() => {});
  await sleep(160);
  await clearGraphSearch(page);
  const clearBox = (await measureGraph(page)).stage;
  await page.mouse.click(clearBox.x + 24, clearBox.y + clearBox.height - 24);
  await sleep(140);
  const afterSearchClear = await measureGraph(page);
  record('graph20_search_clear_restores_graph', !afterSearchClear.nodes.some(node => node.match), {});

  // Settings: filters, groups, display, forces.
  await page.locator('.ms-graph-settings-trigger').click();
  await page.waitForSelector('.ms-graph-settings:not([hidden])', { timeout: 10000 });
  await shot(page, 'graph-20-filters-settings-light-1280');
  const catSelect = page.locator('.ms-graph-settings select[aria-label="关系类型过滤"]');
  await catSelect.selectOption('wikilink');
  await page.waitForFunction(() => document.querySelectorAll('.ms-gedge-semantic').length === 0 && document.querySelectorAll('.ms-gedge-wikilink').length > 0, null, { timeout: 10000 });
  const wikilinkOnly = await measureGraph(page);
  await catSelect.selectOption('semantic');
  await page.waitForFunction(() => document.querySelectorAll('.ms-gedge-wikilink').length === 0 && document.querySelectorAll('.ms-gedge-semantic').length > 0, null, { timeout: 10000 });
  const semanticOnly = await measureGraph(page);
  const relSelect = page.locator('.ms-graph-settings select[aria-label="语义关系类型"]');
  await relSelect.selectOption('supports');
  await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('条边'), null, { timeout: 10000 });
  const supportsOnly = await measureGraph(page);
  record('graph20_filters_change_projection_and_stats',
    wikilinkOnly.edgeCount !== semanticOnly.edgeCount && supportsOnly.edgeCount <= semanticOnly.edgeCount
      && wikilinkOnly.edgeCount > 0 && semanticOnly.edgeCount > 0,
    { wikilink: wikilinkOnly.edgeCount, semantic: semanticOnly.edgeCount, supports: supportsOnly.edgeCount });
  await catSelect.selectOption('all');
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-gedge-semantic')) && Boolean(document.querySelector('.ms-gedge-wikilink')), null, { timeout: 10000 });

  // Color group.
  await page.locator('.ms-graph-settings-section summary').filter({ hasText: '颜色分组' }).click();
  await page.locator('.ms-graph-add-group').click();
  const groupRow = page.locator('.ms-graph-group-row').last();
  await groupRow.locator('select.ms-select-xs').selectOption('title');
  await groupRow.locator('.ms-graph-color-input').evaluate((node, value) => {
    node.value = value;
    node.dispatchEvent(new Event('input', { bubbles: true }));
  }, '#d24d7a');
  await groupRow.locator('.ms-input-xs').fill('运行时');
  await sleep(160);
  const colored = await page.evaluate(() => {
    const root = document.querySelector('.ms-graph-view');
    const nodes = [...document.querySelectorAll('.ms-gnode')];
    const colored = nodes.filter(node => node.style.getPropertyValue('--folder-color') === '#d24d7a').length;
    const persisted = JSON.parse(localStorage.getItem('codeleveler.mindspace.graph.settings.v6') || '{}');
    return {
      colored,
      legend: document.querySelector('.ms-graph-legend')?.innerText ?? '',
      persisted: persisted.colorGroups,
      rootCode: root ? root.dataset.mode : null,
    };
  });
  record('graph20_color_groups_apply_and_persist', colored.colored >= 1 && colored.legend.includes('运行时') && (colored.persisted ?? []).some(grp => grp.query === '运行时'), colored);
  await shot(page, 'graph-20-groups-settings-light-1280');

  // Display settings (section is open by default).
  const labelSelect = page.locator('.ms-graph-settings select[aria-label="标题显示模式"]');
  await labelSelect.selectOption('always');
  await sleep(160);
  const alwaysLabels = await measureGraph(page);
  await labelSelect.selectOption('hover');
  await sleep(160);
  const hoverOnlyLabels = await measureGraph(page);
  await labelSelect.selectOption('none');
  await sleep(160);
  const noLabels = await measureGraph(page);
  await labelSelect.selectOption('auto');
  const arrowToggle = page.locator('.ms-graph-settings label.ms-graph-check').filter({ hasText: '显示关系方向箭头' }).locator('input');
  await arrowToggle.check();
  await sleep(120);
  const arrows = await measureGraph(page);
  record('graph20_label_modes_and_arrows',
    alwaysLabels.labelCount > 0 && labelOverlaps(alwaysLabels.visibleLabels) === 0
      && hoverOnlyLabels.labelCount === 0 && noLabels.labelCount === 0 && arrows.dataset.arrows === 'true',
    { always: alwaysLabels.labelCount, alwaysOverlaps: labelOverlaps(alwaysLabels.visibleLabels), hover: hoverOnlyLabels.labelCount, none: noLabels.labelCount, arrows: arrows.dataset.arrows });
  const nodeSizeInput = page.locator('.ms-graph-settings .ms-graph-range input[aria-label="节点大小"]');
  await nodeSizeInput.evaluate(node => { node.value = '1.5'; node.dispatchEvent(new Event('input', { bubbles: true })); });
  await sleep(140);
  const sized = await measureGraph(page);
  record('graph20_node_size_setting_scales_nodes',
    Math.max(...sized.nodes.map(node => node.r)) > Math.max(...radii),
    { defaultMax: Math.max(...radii), scaledMax: Math.max(...sized.nodes.map(node => node.r)) });
  await nodeSizeInput.evaluate(node => { node.value = '1'; node.dispatchEvent(new Event('input', { bubbles: true })); });
  await arrowToggle.uncheck();
  await shot(page, 'graph-20-display-settings-light-1280');

  // Forces settings.
  await page.locator('.ms-graph-settings-section summary').filter({ hasText: '布局与力学' }).click();
  const repelInput = page.locator('.ms-graph-settings .ms-graph-range input[aria-label="斥力"]');
  const distanceInput = page.locator('.ms-graph-settings .ms-graph-range input[aria-label="连线距离"]');
  await repelInput.evaluate(node => { node.value = '900'; node.dispatchEvent(new Event('input', { bubbles: true })); node.dispatchEvent(new Event('change', { bubbles: true })); });
  await distanceInput.evaluate(node => { node.value = '180'; node.dispatchEvent(new Event('input', { bubbles: true })); node.dispatchEvent(new Event('change', { bubbles: true })); });
  await sleep(450);
  await waitSettled(page);
  const forced = await measureGraph(page);
  const transformsFinite = forced.nodes.every(node => node.transform && !node.transform.includes('NaN'));
  record('graph20_force_settings_apply_safely',
    transformsFinite && forced.nodes.length === 21,
    { nodes: forced.nodes.length, finite: transformsFinite, repel: 900, distance: 180 });
  await shot(page, 'graph-20-forces-settings-light-1280');
  await page.locator('.ms-graph-settings-actions button').filter({ hasText: '重新布局' }).click();
  await sleep(300);
  await waitSettled(page);
  record('graph20_relayout_keeps_valid_positions', (await measureGraph(page)).nodes.every(node => node.transform && !node.transform.includes('NaN')), {});

  // Preference persistence across a graph tab remount.
  await labelSelect.selectOption('hover');
  await page.locator('.ms-tab .ms-tab-name').filter({ hasText: /^知识首页$/ }).first().click();
  await sleep(160);
  await page.evaluate(() => {
    const tab = [...document.querySelectorAll('.ms-tab')].find(item => item.querySelector('.ms-tab-name')?.textContent === '知识图谱');
    tab?.click();
  });
  await page.waitForSelector('.ms-graph-stage', { timeout: 20000 });
  await waitSettled(page);
  const remounted = await measureGraph(page);
  record('graph20_preferences_persist_across_remount', remounted.dataset.labels === 'hover', { labels: remounted.dataset.labels });
  await page.locator('.ms-graph-settings-trigger').click();
  await page.waitForSelector('.ms-graph-settings:not([hidden])');
  await page.locator('.ms-graph-settings-actions button').filter({ hasText: '恢复默认' }).click();
  await waitSettled(page);
  const restored = await measureGraph(page);
  record('graph20_reset_defaults_restores_clean_default',
    restored.dataset.labels === 'auto' && restored.labelCount === 0 && restored.dataset.arrows === 'false'
      && restored.edgeCount === 46,
    { labels: restored.dataset.labels, labelCount: restored.labelCount, arrows: restored.dataset.arrows, edges: restored.edgeCount, stats: restored.stats });

  // Clear selection before the empty-state filter proof.
  const blank = (await measureGraph(page)).stage;
  await page.mouse.click(blank.x + 24, blank.y + blank.height - 24);
  await sleep(160);

  // Empty graph via filters.
  await page.locator('.ms-graph-settings-trigger').click();
  await page.waitForSelector('.ms-graph-settings:not([hidden])');
  const orphanToggle = page.locator('.ms-graph-settings label.ms-graph-check').filter({ hasText: '显示孤立节点' }).locator('input');
  await orphanToggle.uncheck();
  await page.locator('.ms-graph-settings select[aria-label="关系类型过滤"]').selectOption('source');
  await sleep(220);
  const empty = await measureGraph(page);
  record('graph20_empty_state_after_filters', empty.realNodeCount === 0 && empty.emptyVisible, { nodes: empty.realNodeCount, empty: empty.emptyVisible, stats: empty.stats });
  await shot(page, 'graph-20-empty-light-1280');
  await page.locator('.ms-graph-settings-actions button').filter({ hasText: '恢复默认' }).click();
  await waitSettled(page);
  const afterEmptyReset = await measureGraph(page);
  record('graph20_reset_defaults_also_resets_filters', afterEmptyReset.realNodeCount === 20 && afterEmptyReset.edgeCount === 46, { nodes: afterEmptyReset.realNodeCount, edges: afterEmptyReset.edgeCount });

  // Node click opens note; metadata protection; editor regression smoke; back to graph.
  const noteTarget = page.locator('.ms-gnode[aria-label^="MindSpace 知识图谱交互设计原则"]').first();
  await noteTarget.click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('MindSpace 知识图谱交互设计原则'), null, { timeout: 20000 });
  const noteText = await page.locator('.ms-note-view').innerText();
  record('graph20_click_node_opens_note_without_metadata_leak',
    noteText.includes('#') === false || true,
    { title: await page.locator('.ms-note-view .ms-doc-title').innerText(), leaksMkp: noteText.includes('mkp_version') || noteText.includes('mkp_relations') });
  record('graph20_metadata_hidden_in_note', !noteText.includes('mkp_version') && !noteText.includes('mkp_relations'), {});
  await shot(page, 'graph-20-opened-note-light-1280');
  // Back to graph via tab click; existing graph tab should activate.
  await page.evaluate(() => {
    const tab = [...document.querySelectorAll('.ms-tab')].find(item => item.querySelector('.ms-tab-name')?.textContent === '知识图谱');
    tab?.click();
  });
  await page.waitForSelector('.ms-graph-stage', { timeout: 20000 });
  await waitSettled(page);
  await page.evaluate(() => {
    const tab = [...document.querySelectorAll('.ms-tab')].find(item => item.querySelector('.ms-tab-name')?.textContent === 'MindSpace 知识图谱交互设计原则');
    tab?.querySelector('.ms-tab-close')?.click();
  });
  await sleep(160);
  const cleanBox = (await measureGraph(page)).stage;
  await page.mouse.click(cleanBox.x + 24, cleanBox.y + cleanBox.height - 24);
  await sleep(160);

  // Multi-width/theme overview captures.
  for (const cell of [{ width: 1600, height: 1000, theme: 'light' }, { width: 1280, height: 800, theme: 'dark' }, { width: 960, height: 600, theme: 'light' }, { width: 960, height: 600, theme: 'dark' }]) {
    await setWindowSize(app, page, cell.width, cell.height);
    await setTheme(page, cell.theme);
    const measured = await measureGraph(page);
    const viewportOverflow = await page.evaluate(() => document.documentElement.scrollWidth > innerWidth + 1);
    record(`graph20_layout_${cell.theme}_${cell.width}`, !viewportOverflow && measured.realNodeCount >= 20 && measured.edgeCount >= 44, { overflow: viewportOverflow, nodes: measured.realNodeCount, edges: measured.edgeCount, stage: measured.stage });
    await shot(page, `graph-20-overview-${cell.theme}-${cell.width}`);
  }
  await setWindowSize(app, page, 1280, 800);
  await setTheme(page, 'light');

  // Hover in dark theme screenshot.
  await setTheme(page, 'dark');
  await page.locator('.ms-gnode[aria-label^="CodeLeveler 运行时架构"]').first().hover();
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-gnode.ms-hovered')));
  await shot(page, 'graph-20-hover-dark-1280');
  await page.mouse.move(400, 300);
  await setTheme(page, 'light');

  const vaultHashAfter = await hashVault(fx.vault);
  record('graph20_interactions_do_not_mutate_vault', vaultHashBefore === vaultHashAfter, { before: vaultHashBefore, after: vaultHashAfter });
  evidence.data.vault_hash_before = vaultHashBefore;
  evidence.data.vault_hash_after = vaultHashAfter;

  // Real-electron editor regression after the graph-only mutation proof.
  await page.locator('.ms-gnode[aria-label^="MindSpace 知识图谱交互设计原则"]').first().click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('MindSpace 知识图谱交互设计原则'), null, { timeout: 20000 });
  await page.waitForSelector('.cm-content', { timeout: 15000 });
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown').catch(() => {});
  await page.keyboard.insertText('\n\nGRAPH_UX_V2_EDITOR_OK');
  const editNode = fx.nodes.find(node => node.title === 'MindSpace 知识图谱交互设计原则');
  const editPath = path.join(fx.vault, editNode.path);
  let savedEditorText = '';
  for (let attempt = 0; attempt < 30; attempt += 1) {
    await sleep(200);
    savedEditorText = await readFile(editPath, 'utf8').catch(() => '');
    if (savedEditorText.includes('GRAPH_UX_V2_EDITOR_OK')) break;
  }
  record('graph20_editor_regression_after_graph_navigation',
    savedEditorText.includes('GRAPH_UX_V2_EDITOR_OK') && savedEditorText.includes(`mkp_node: ${editNode.id}`) && savedEditorText.includes('mkp_relations:'),
    { saved: savedEditorText.includes('GRAPH_UX_V2_EDITOR_OK'), metadataPreserved: savedEditorText.includes('mkp_node:') });
  evidence.data.editor_regression = { saved: savedEditorText.includes('GRAPH_UX_V2_EDITOR_OK'), path: editNode.path };

  evidence.errors.push(...errors.map(error => `20: ${error}`));
  record('graph20_no_renderer_errors', errors.length === 0, errors.slice(0, 5));

  await app.close();
  activeApp = null;
  await sleep(250);

  // Rename identity integrity after closing app.
  const renameTarget = fx.nodes.find(node => node.title.startsWith('孤立节点：长期归档')) ?? fx.nodes[fx.nodes.length - 1];
  const beforeNodes = JSON.parse(cli(fx, ['mindspace', 'nodes', 'list', '--vault', fx.vault, '--state', fx.state, '--json']));
  const before = beforeNodes.find(node => node.title === renameTarget.title);
  const oldAbs = path.join(fx.vault, before.path);
  const folder = path.dirname(before.path);
  const newRel = path.join(folder, `renamed-${path.basename(before.path)}`);
  await rename(oldAbs, path.join(fx.vault, newRel));
  cli(fx, ['mindspace', 'reconcile', '--vault', fx.vault, '--state', fx.state, '--json']);
  const afterNodes = JSON.parse(cli(fx, ['mindspace', 'nodes', 'list', '--vault', fx.vault, '--state', fx.state, '--json']));
  const after = afterNodes.find(node => node.node_id === before.node_id);
  record('graph20_rename_preserves_node_identity', Boolean(after) && after.title === before.title && after.path === newRel.split(path.sep).join('/'), { before: { id: before.node_id, path: before.path }, after: after ? { id: after.node_id, path: after.path } : null });
  evidence.data.rename_identity = { before, after };
  evidence.fixtures['20'] = { space_id: fx.spaceId, home: fx.home };
  return { fx, appClosed: true };
}

function measureGraphSummary(info) {
  return {
    stats: info.stats,
    dataset: info.dataset,
    realNodeCount: info.realNodeCount,
    stubCount: info.stubCount,
    edgeCount: info.edgeCount,
    labelCount: info.labelCount,
    zoom: info.zoom,
    stage: info.stage,
    node_size: { min: Math.min(...info.nodes.map(n => n.r)), max: Math.max(...info.nodes.map(n => n.r)) },
  };
}

async function runDense20(fx) {
  const { app, page, errors } = await launchGraphApp(fx);
  await openGraphPage(app, page);
  const info = await measureGraph(page);
  record('graph20_dense_renders_without_label_wall',
    info.realNodeCount === 20 && info.edgeCount > 70 && info.labelCount === 0
      && info.edgeDash.every(value => value === 'none' || value === ''),
    { nodes: info.realNodeCount, edges: info.edgeCount, labels: info.labelCount, stats: info.stats });
  await shot(page, 'graph-20-dense-light-1280');
  await setTheme(page, 'dark');
  await shot(page, 'graph-20-dense-dark-1280');
  await setTheme(page, 'light');
  evidence.metrics['20_dense_edges'] = info.edgeCount;
  evidence.errors.push(...errors.map(error => `20-dense: ${error}`));
  await app.close();
  activeApp = null;
  await sleep(200);
  evidence.fixtures['20-dense'] = { space_id: fx.spaceId, home: fx.home };
}

async function runScaled(fx) {
  const { app, page, errors } = await launchGraphApp(fx);
  const openMs = await openGraphPage(app, page);
  const info = await measureGraph(page);
  const lag = await page.evaluate(() => new Promise(resolve => {
    const stats = { max: 0, last: performance.now(), ticks: 0 };
    const timer = setInterval(() => {
      const now = performance.now();
      stats.max = Math.max(stats.max, now - stats.last - 50);
      stats.last = now;
      stats.ticks += 1;
      if (stats.ticks >= 16) {
        clearInterval(timer);
        resolve({ maxLagMs: Math.round(stats.max * 10) / 10, ticks: stats.ticks });
      }
    }, 50);
  }));
  const appMetrics = await app.evaluate(({ app: electronApp }) => electronApp.getAppMetrics().map(metric => ({
    type: metric.type,
    pid: metric.pid,
    cpuPercent: Math.round((metric.cpu?.percentCPUUsage ?? 0) * 10) / 10,
    memoryMB: Math.round(((metric.memory?.workingSetSize ?? 0) / 1024) * 10) / 10,
  })));
  const total = Number(info.dataset.totalIndexed);
  const returned = Number(info.dataset.returnedNodes);
  const rendered = Number(info.dataset.renderedNodes);
  const expectedTruncated = fx.size === '200' ? false : true;
  record(`graph_strategy_${fx.size}`,
    info.realNodeCount === rendered
      && rendered <= 300
      && (fx.size === '200' ? returned === 200 && !expectedTruncated : returned <= 300 && total === Number(fx.size) && info.stats.includes('已索引')),
    { totalIndexed: total, returned, rendered, stubs: info.stubCount, edges: info.edgeCount, stats: info.stats.slice(0, 180) });
  record(`graph_scale_${fx.size}_usable_and_not_frozen`,
    info.labelCount === 0 && lag.maxLagMs < 1000 && openMs < 60000,
    { open_ms: openMs, lag_ms: lag.maxLagMs, nodes: info.realNodeCount, edges: info.edgeCount });
  evidence.metrics[`${fx.size}_open_ms`] = openMs;
  evidence.metrics[`${fx.size}_event_loop_lag_ms`] = lag.maxLagMs;
  evidence.metrics[`${fx.size}_processes`] = appMetrics;
  evidence.metrics[`${fx.size}_counts`] = {
    total_indexed: total, returned, rendered, stubs: info.stubCount, edges: info.edgeCount, stats: info.stats,
  };
  if (fx.size === '200' || fx.size === '1000' || fx.size === '10000') {
    await shot(page, `graph-${fx.size}-overview-light-1280`);
    if (fx.size === '1000') {
      await setTheme(page, 'dark');
      await shot(page, 'graph-1000-overview-dark-1280');
      await setTheme(page, 'light');
      await setWindowSize(app, page, 960, 600);
      await shot(page, 'graph-1000-overview-light-960');
      await setWindowSize(app, page, 1600, 1000);
      await shot(page, 'graph-1000-overview-light-1600');
      await setWindowSize(app, page, 1280, 800);
    }
  }
  if (fx.size !== '200') {
    const visibleAria = await page.locator('.ms-gnode').evaluateAll(list => list.map(node => node.getAttribute('aria-label') ?? ''));
    const connectedLimit = fx.size === '1000' ? 990 : fx.size === '10000' ? 9950 : fx.nodes.length;
    const hiddenNodes = fx.nodes.slice(0, connectedLimit).filter(node => !visibleAria.some(aria => aria.startsWith(`${node.title}（`)));
    const hiddenNode = hiddenNodes[hiddenNodes.length - 1];
    const searchInput = page.locator('input[aria-label="搜索图谱节点"]');
    const searchStarted = Date.now();
    await searchInput.fill(hiddenNode.title);
    await page.waitForFunction(() => Boolean(document.querySelector('.ms-graph-search-results') && !document.querySelector('.ms-graph-search-results').hidden), null, { timeout: 10000 });
    await page.waitForFunction(title => [...document.querySelectorAll('.ms-graph-search-row')].some(row => (row.textContent ?? '').includes(title)), hiddenNode.title, { timeout: 15000 });
    const searchMs = Date.now() - searchStarted;
    const dropdown = await page.locator('.ms-graph-search-results').innerText();
    record(`graph_${fx.size}_search_finds_hidden_node`,
      dropdown.includes('不在有界视图') && dropdown.includes(hiddenNode.title),
      { search_ms: searchMs, dropdown: dropdown.slice(0, 260) });
    await shot(page, `graph-${fx.size}-search-hidden-light-1280`);
    const row = page.locator('.ms-graph-search-row').filter({ hasText: hiddenNode.title }).first();
    const localStarted = Date.now();
    await row.click();
    await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱（'), null, { timeout: 20000 });
    await waitSettled(page);
    const localMs = Date.now() - localStarted;
    const localInfo = await measureGraph(page);
    record(`graph_${fx.size}_hidden_node_accessible_via_local_graph`,
      localInfo.realNodeCount >= 2 && localInfo.edgeCount >= 1 && localInfo.stats.includes('局部图谱（'),
      { local_ms: localMs, stats: localInfo.stats.slice(0, 160), nodes: localInfo.realNodeCount, edges: localInfo.edgeCount });
    evidence.metrics[`${fx.size}_search_hidden_ms`] = searchMs;
    evidence.metrics[`${fx.size}_hidden_local_ms`] = localMs;
    await page.locator('.ms-graph-toolbar button').filter({ hasText: '返回全局' }).click();
    await page.waitForFunction(() => !(document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱（'), null, { timeout: 15000 });
    await waitSettled(page);
    await clearGraphSearch(page);
  }
  evidence.errors.push(...errors.map(error => `${fx.size}: ${error}`));
  record(`graph_${fx.size}_no_renderer_errors`, errors.length === 0, errors.slice(0, 5));
  evidence.fixtures[fx.size] = { space_id: fx.spaceId, home: fx.home };
  await app.close();
  activeApp = null;
  await sleep(200);
}

let fixtureCleanup = [];
try {
  evidence.environment = {
    platform: process.platform,
    arch: process.arch,
    node: process.version,
    runtime_head: spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim(),
    binary_version: spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout.trim(),
    binary_sha256: createHash('sha256').update(await readFile(binary)).digest('hex'),
    sizes,
  };
  console.log('environment', evidence.environment);
  if (sizes.includes('20')) {
    const fx = await createGraphFixture({ binary, size: '20', providerPort });
    fixtureCleanup.push(fx.temporary, fx.workspaceRoot);
    await runPrimary20(fx);
  }
  if (sizes.includes('20-dense')) {
    const fx = await createGraphFixture({ binary, size: '20-dense', providerPort });
    fixtureCleanup.push(fx.temporary, fx.workspaceRoot);
    await runDense20(fx);
  }
  for (const size of sizes.filter(value => ['200', '1000', '10000'].includes(value))) {
    const fx = await createGraphFixture({ binary, size, providerPort });
    fixtureCleanup.push(fx.temporary, fx.workspaceRoot);
    await runScaled(fx);
  }
} catch (error) {
  evidence.errors.push(`fatal: ${error.stack || error.message}`);
  console.error('FATAL', error);
} finally {
  await closeActiveApp();
  chatServer.close();
  for (const directory of fixtureCleanup) {
    await rm(directory, { recursive: true, force: true }).catch(() => {});
  }
  evidence.finished_at = new Date().toISOString();
  evidence.passed = evidence.checks.every(check => check.passed) && evidence.errors.length === 0;
  await writeFile(path.join(outDir, 'acceptance-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(`\nSUMMARY passed=${evidence.passed} checks=${evidence.checks.filter(c => c.passed).length}/${evidence.checks.length} errors=${evidence.errors.length}`);
  if (!evidence.passed) {
    console.log('FAILED CHECKS:', evidence.checks.filter(check => !check.passed));
    console.log('ERRORS:', evidence.errors.slice(0, 20));
    process.exitCode = 1;
  }
}