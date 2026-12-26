// MindSpace Graph UX V2.1 real-Electron acceptance.
// Uses isolated persistent fixtures under a caller-owned directory and never
// touches the user's real Vault, State, Session or profile.
import { _electron as electron } from 'playwright';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { mkdir, readdir, readFile, rename, writeFile, rm } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { ensureFixture, prepareFixture, fixtureCli } from './mindspace-graph-ux-v2-1-fixtures.mjs';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(scriptDir, '../../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, 'target/debug/leveler');
const fixturesRoot = process.env.LEVELER_ACCEPT_FIXTURES || '/tmp/mindspace-v21-accept';
const outDir = process.env.LEVELER_ACCEPT_OUT || path.join(repoRoot, 'docs/dev/mindspace-graph-ux-v2-1/evidence/electron');
await mkdir(outDir, { recursive: true });
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const chatServer = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  const body = (() => { try { return JSON.parse(raw); } catch { return {}; } })();
  if (body?.stream === false) {
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'accept', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message: { role: 'assistant', content: 'GRAPH_UX_V21_OK' }, finish_reason: 'stop' }] }));
    return;
  }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'accept', object: 'chat.completion.chunk', created: 1, model: 'fixture-vision', choices: [{ index: 0, delta: { content: 'GRAPH_UX_V21_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'accept', object: 'chat.completion.chunk', created: 1, model: 'fixture-vision', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => chatServer.listen(0, '127.0.0.1', resolve));
const providerPort = chatServer.address().port;

const evidence = {
  scope: 'real Electron + real Rust Runtime + isolated fixtures',
  started_at: new Date().toISOString(),
  checks: [], errors: [], screenshots: [], metrics: {}, data: {}, environment: {},
};
const record = (name, passed, detail = null) => {
  evidence.checks.push({ name, passed: Boolean(passed), detail });
  console.log(`[${passed ? 'PASS' : 'FAIL'}] ${name}${passed || detail == null ? '' : ` :: ${JSON.stringify(detail)}`}`);
  return Boolean(passed);
};

async function walk(directory) {
  const out = [];
  for (const entry of await readdir(directory, { withFileTypes: true }).catch(() => [])) {
    const full = path.join(directory, entry.name);
    if (entry.isDirectory()) out.push(...await walk(full));
    else if (entry.isFile()) out.push(full);
  }
  return out.sort();
}
async function hashVault(vault) {
  const hash = createHash('sha256');
  for (const file of await walk(vault)) {
    hash.update(path.relative(vault, file).split(path.sep).join('/')); hash.update('\0');
    hash.update(await readFile(file)); hash.update('\0');
  }
  return hash.digest('hex');
}
let activeApp = null;
async function closeActiveApp() {
  if (!activeApp) return;
  const app = activeApp; activeApp = null;
  await Promise.race([app.close().catch(() => {}), new Promise(resolve => setTimeout(resolve, 8000))]);
}
async function launchApp(fx, { width = 1280, height = 800 } = {}) {
  const env = { ...fx.env, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '300' };
  delete env.LEVELER_DESKTOP_EXE;
  const app = await electron.launch({ args: [root, `--user-data-dir=${fx.profile}`], env, timeout: 60000 });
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
  await chat.locator('#message').fill('Graph UX V2.1 acceptance probe');
  await chat.locator('#send').click();
  await chat.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('GRAPH_UX_V21_OK'), null, { timeout: 30000 });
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
  return { app, chat, page, errors };
}
async function openGraph(page, timeout = 60000) {
  const started = Date.now();
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').first().click();
  await page.waitForSelector('.ms-graph-stage', { timeout });
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length > 0, null, { timeout });
  const firstNodesMs = Date.now() - started;
  await page.waitForFunction(() => document.querySelector('.ms-graph-view')?.dataset.settled === 'true', null, { timeout: 60000 });
  await sleep(150);
  return { openMs: Date.now() - started, firstNodesMs };
}
async function waitSettled(page, timeout = 30000) {
  await page.waitForFunction(() => document.querySelector('.ms-graph-view')?.dataset.settled === 'true', null, { timeout });
  await sleep(120);
}
function overlaps(labels) {
  let count = 0;
  for (let i = 0; i < labels.length; i += 1) for (let j = i + 1; j < labels.length; j += 1) {
    const a = labels[i]; const b = labels[j];
    if (a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y) count += 1;
  }
  return count;
}
async function measure(page) {
  return page.evaluate(() => {
    const rootEl = document.querySelector('.ms-graph-view');
    const stage = document.querySelector('.ms-graph-stage');
    const rect = stage?.getBoundingClientRect();
    const nodeEls = [...document.querySelectorAll('.ms-gnode')];
    const nodes = nodeEls.map(group => {
      const box = group.getBoundingClientRect();
      const shape = group.querySelector('.ms-gnode-shape');
      return {
        color: getComputedStyle(shape).fill, id: group.dataset.nodeId, aria: group.getAttribute('aria-label') ?? '', stub: group.classList.contains('ms-gnode-stub'),
        selected: group.classList.contains('selected'), hovered: group.classList.contains('ms-hovered'),
        dim: group.classList.contains('ms-dim'), neighbor: group.classList.contains('ms-neighbor'), match: group.classList.contains('ms-match'),
        x: box.x + box.width / 2, y: box.y + box.height / 2, r: Number(shape?.getAttribute('r') ?? 0),
        opacity: Number(getComputedStyle(group).opacity), transform: group.getAttribute('transform'),
      };
    });
    const labels = [...document.querySelectorAll('.ms-glabel')].filter(l => l.style.display !== 'none').map(l => {
      const box = l.getBoundingClientRect();
      return { text: l.textContent, x: box.x, y: box.y, w: box.width, h: box.height, opacity: Number(l.style.opacity || 1) };
    });
    return {
      stats: document.querySelector('.ms-graph-stats')?.innerText ?? '',
      statsTitle: document.querySelector('.ms-graph-stats')?.title ?? '',
      dataset: { ...(rootEl?.dataset ?? {}) },
      nodes, labels, labelCount: labels.length,
      sections: [...document.querySelectorAll('.ms-graph-settings > .ms-graph-settings-section:not([open]) > summary')].filter(n => n.getBoundingClientRect().height).map(n => n.textContent),
      activeColors: [...document.querySelectorAll('.ms-gedge.active')].map(n => getComputedStyle(n).stroke),
      realNodeCount: nodes.filter(n => !n.stub).length, stubCount: nodes.filter(n => n.stub).length,
      edgeCount: document.querySelectorAll('.ms-gedge').length,
      camera: document.querySelector('.ms-graph-camera')?.getAttribute('transform') || '',
      zoom: Number(rootEl?.dataset.zoom ?? 0),
      stage: rect ? { x: rect.x, y: rect.y, width: rect.width, height: rect.height } : null,
      tooltipVisible: Boolean(document.querySelector('.ms-graph-tooltip') && !document.querySelector('.ms-graph-tooltip').hidden),
      tooltipText: document.querySelector('.ms-graph-tooltip')?.innerText ?? '',
      edgeCardVisible: Boolean(document.querySelector('.ms-graph-edge-card') && !document.querySelector('.ms-graph-edge-card').hidden),
      edgeCardText: document.querySelector('.ms-graph-edge-card')?.innerText ?? '',
      contextVisible: Boolean(document.querySelector('.ms-graph-context-menu') && !document.querySelector('.ms-graph-context-menu').hidden),
      emptyVisible: Boolean(document.querySelector('.ms-graph-empty') && !document.querySelector('.ms-graph-empty').hidden),
      diagnosticsText: document.querySelector('.ms-graph-diagnostics')?.innerText ?? '',
    };
  });
}
async function shot(page, name) {
  const file = path.join(outDir, `${name}.png`);
  await page.screenshot({ path: file });
  evidence.screenshots.push(path.basename(file));
}
async function clearSearch(page) {
  const input = page.locator('input[aria-label="搜索图谱节点"]');
  if (await input.count()) await input.fill('');
  await page.keyboard.press('Escape').catch(() => {});
  await sleep(140);
}

async function runPrimary20() {
  const fx = await prepareFixture(await ensureFixture({ binary, rootDir: fixturesRoot, size: '20', providerPort, force: true }), { binary, providerPort });
  const vaultBefore = await hashVault(fx.vault);
  const { app, page, errors } = await launchApp(fx);
  const open = await openGraph(page);
  evidence.metrics['20_open_ms'] = open.openMs;
  const base = await measure(page);
  const xs = base.nodes.map(n => n.x); const ys = base.nodes.map(n => n.y);
  const spreadW = Math.max(...xs) - Math.min(...xs); const spreadH = Math.max(...ys) - Math.min(...ys);
  const radii = base.nodes.map(n => n.r);
  record('graph20_default_overview_uses_worker_and_shows_compact_scope',
    base.dataset.layoutRunner === 'worker' && base.dataset.settled === 'true'
      && base.realNodeCount === 20 && base.stubCount === 1 && base.edgeCount === 46
      && base.dataset.renderedNodes === '20' && base.dataset.renderedEdges === '46'
      && base.dataset.sampled === 'false' && base.stats.includes('显示 20 / 20 个节点') && !base.stats.includes('已索引'),
    { dataset: base.dataset, stats: base.stats, counts: { real: base.realNodeCount, stubs: base.stubCount, edges: base.edgeCount } });
  record('graph20_quiet_overview_and_collapsed_controls',
    base.labelCount === 0 && base.dataset.visibleLabels === '0'
      && base.nodes.every(n => n.stub || n.color === 'rgb(92, 92, 92)')
      && base.sections.join('/') === '筛选/颜色组/外观/力度',
    { labels: base.labelCount, overlaps: overlaps(base.labels), sections: base.sections, colors: [...new Set(base.nodes.map(n => n.color))] });
  record('graph20_layout_not_piled_and_radii_bounded',
    spreadW > 180 && spreadH > 140 && Math.max(...radii) <= 9 && Math.min(...radii) >= 2,
    { spreadW: Math.round(spreadW), spreadH: Math.round(spreadH), min: Math.min(...radii), max: Math.max(...radii) });
  record('graph20_diagnostics_lists_sampling_and_layout',
    base.diagnosticsText.includes('索引节点') && base.diagnosticsText.includes('抽样策略') && base.diagnosticsText.includes('布局耗时'),
    base.diagnosticsText.slice(0, 200));
  await shot(page, 'graph-20-overview-light');

  const cancelled = await page.evaluate(() => {
    const n = document.querySelector('.ms-gnode:not(.ms-gnode-stub)');
    const before = n.getAttribute('transform');
    const send = (type, x) => n.dispatchEvent(new window.PointerEvent(type, { bubbles: true, pointerId: 501, clientX: x, clientY: 160, button: 0 }));
    send('pointerdown', 150);
    send('pointermove', 180);
    const moved = n.getAttribute('transform') !== before;
    send('pointercancel', 180);
    send('pointerdown', 150);
    send('pointercancel', 150);
    return moved && n.isConnected && n.getAttribute('transform') === before && !document.querySelector('.ms-graph-stage.ms-dragging');
  });
  record('graph20_cancel_restores_geometry_and_does_not_open', cancelled && await page.locator('.ms-graph-view').isVisible());

  // Hover focus.
  await page.locator('.ms-gnode[aria-label^="CodeLeveler 运行时架构"]').first().hover();
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-gnode.ms-hovered')), null, { timeout: 10000 });
  const hover = await measure(page);
  record('graph20_hover_focus_and_labels',
    !hover.tooltipVisible && hover.labels[0]?.text.includes('CodeLeveler')
      && hover.nodes.filter(n => n.color === 'rgb(139, 108, 239)').length === 1
      && hover.nodes.every(n => !n.neighbor || n.stub || (n.color === 'rgb(92, 92, 92)' && n.opacity === 1))
      && hover.activeColors.length > 0 && hover.activeColors.every(c => c === 'rgb(139, 108, 239)')
      && hover.nodes.some(n => n.hovered) && hover.nodes.some(n => n.neighbor)
      && hover.nodes.some(n => n.dim && n.opacity < 0.5)
      && hover.labelCount === 1 && overlaps(hover.labels) === 0,
    { tooltip: hover.tooltipText, hovered: hover.nodes.filter(n => n.hovered).length, neighbors: hover.nodes.filter(n => n.neighbor).length, labels: hover.labelCount, overlaps: overlaps(hover.labels) });
  await shot(page, 'graph-20-hover-light');
  await page.mouse.move(10, 10); await sleep(160);
  const cleared = await measure(page);
  record('graph20_hover_clear_restores_overview_labels', cleared.labelCount === 0 && !cleared.tooltipVisible, { labels: cleared.labelCount });

  // Selection keyboard and edge card.
  await page.locator('.ms-gnode').first().focus();
  await page.keyboard.press('Space');
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-gnode.selected')), null, { timeout: 10000 });
  const selected = await measure(page);
  record('graph20_selected_node_and_label',
    selected.nodes.some(n => n.selected && n.color === 'rgb(139, 108, 239)') && selected.labelCount === 1
      && selected.nodes.every(n => n.selected || n.neighbor || (n.dim && n.opacity < 0.25))
      && selected.activeColors.length > 0 && selected.activeColors.every(c => c === 'rgb(139, 108, 239)') && overlaps(selected.labels) === 0
      && (await page.locator('.ms-inspector').innerText()).includes('选中节点'),
    { labels: selected.labelCount, overlaps: overlaps(selected.labels) });
  await shot(page, 'graph-20-selected-light');
  const toggle = page.getByRole('button', { name: '切换关联上下文面板' });
  const inspector = page.locator('.ms-inspector');
  await toggle.click();
  await inspector.waitFor({ state: 'visible' });
  record('graph20_selected_node_inspector_is_visible', (await inspector.innerText()).includes('选中节点'));
  await toggle.click();
  await inspector.waitFor({ state: 'hidden' });
  await waitSettled(page);
  // Pick a real MKP segment that is underneath a parallel Wikilink hit strip.
  const pair = await page.evaluate(() => {
    for (const line of document.querySelectorAll('.ms-gedge[data-edge-id^="rel:"]')) {
      const len = line.getTotalLength();
      if (!len) continue;
      const m = line.getScreenCTM();
      for (const ratio of [0.5, 0.35, 0.65]) {
        const point = line.getPointAtLength(len * ratio).matrixTransform(m);
        const top = document.elementFromPoint(point.x, point.y);
        if (top?.matches('.ms-gedge-hit[data-edge-id^="wl:"]')) {
          const x = Math.round(point.x);
          const y = Math.round(point.y);
          const local = new window.DOMPoint(x, y).matrixTransform(m.inverse());
          if (line.isPointInStroke(local)) return { x, y, id: line.dataset.edgeId };
        }
      }
    }
    return null;
  });
  if (pair) await page.mouse.click(pair.x, pair.y);
  const activeId = await page.locator('.ms-gedge.selected').first().getAttribute('data-edge-id', { timeout: 2000 }).catch(() => null);
  record('graph20_parallel_edge_clicked_by_distance', Boolean(pair) && activeId === pair.id, { pair, activeId });
  const next = page.getByRole('button', { name: '查看同一对节点的下一条关系' });
  const types = [];
  for (let i = 0; i < 4 && await next.isVisible(); i += 1) {
    types.push(await page.locator('.ms-edge-card-badge').innerText());
    await next.click();
  }
  record('graph20_parallel_provenance_accessible', types.some(t => t.includes('Wikilink')) && types.some(t => t.includes('MKP')), { types });
  await page.keyboard.press('Escape');
  const edgePoint = await page.evaluate(() => {
    const toPoint = (el, fraction) => {
      const len = el.getTotalLength();
      const p = el.getPointAtLength(len * fraction);
      const m = el.getScreenCTM();
      return { x: p.x * m.a + p.y * m.c + m.e, y: p.x * m.b + p.y * m.d + m.f };
    };
    const relationHits = [...document.querySelectorAll('.ms-gedge-hit[data-edge-id^="rel:"]')];
    const wikilinkHits = [...document.querySelectorAll('.ms-gedge-hit[data-edge-id^="wl:"]')];
    const segmentKey = el => {
      const a = toPoint(el, 0); const b = toPoint(el, 1);
      return { x1: a.x, y1: a.y, x2: b.x, y2: b.y };
    };
    const wlSegments = wikilinkHits.map(segmentKey);
    const parallel = seg => wlSegments.some(other => {
      const same = Math.hypot(seg.x1 - other.x1, seg.y1 - other.y1) < 14 && Math.hypot(seg.x2 - other.x2, seg.y2 - other.y2) < 14;
      const reverse = Math.hypot(seg.x1 - other.x2, seg.y1 - other.y2) < 14 && Math.hypot(seg.x2 - other.x1, seg.y2 - other.y1) < 14;
      return same || reverse;
    });
    for (const el of relationHits) {
      if (parallel(segmentKey(el))) continue;
      const mid = toPoint(el, 0.5);
      if (mid.x > 5 && mid.y > 5 && mid.x < innerWidth - 5 && mid.y < innerHeight - 5) return mid;
    }
    return null;
  });
  if (edgePoint) await page.mouse.click(edgePoint.x, edgePoint.y);
  await sleep(160);
  const edgeState = await measure(page);
  record('graph20_edge_card_direction_and_provenance',
    edgeState.edgeCardVisible && edgeState.edgeCardText.includes('MKP 关系') && edgeState.edgeCardText.includes('→'),
    edgeState.edgeCardText.slice(0, 200));
  if (edgeState.edgeCardVisible) await page.keyboard.press('Escape');
  await sleep(120);

  // Pan / zoom / fit / node drag.
  const beforeCam = base.camera;
  const stage = base.stage;
  await page.mouse.move(stage.x + stage.width - 70, stage.y + stage.height - 70);
  await page.mouse.down();
  await page.mouse.move(stage.x + stage.width - 120, stage.y + stage.height - 90, { steps: 6 });
  await page.mouse.up();
  await sleep(140);
  const afterPan = await measure(page);
  await page.locator('.ms-graph-zoom button[aria-label="重置 / 适配视图"]').click();
  await sleep(140);
  const afterFit = await measure(page);
  await page.mouse.move(afterFit.stage.x + afterFit.stage.width / 2, afterFit.stage.y + afterFit.stage.height / 2);
  await page.mouse.wheel(0, -300);
  await sleep(160);
  const afterZoom = await measure(page);
  record('graph20_pan_zoom_and_fit',
    afterPan.camera !== beforeCam && afterFit.camera !== afterPan.camera && afterZoom.zoom > afterFit.zoom,
    { beforeCam, afterPan: afterPan.camera, afterFit: afterFit.camera, zoom: [afterFit.zoom, afterZoom.zoom] });
  await page.locator('.ms-graph-zoom button[aria-label="重置 / 适配视图"]').click();
  await sleep(140);
  const dragNode = page.locator('.ms-gnode').nth(1);
  const dragBox = await dragNode.boundingBox();
  const dragBefore = await dragNode.getAttribute('transform');
  await page.mouse.move(dragBox.x + dragBox.width / 2, dragBox.y + dragBox.height / 2);
  await page.mouse.down();
  await page.mouse.move(dragBox.x + dragBox.width / 2 + 36, dragBox.y + dragBox.height / 2 + 22, { steps: 5 });
  await page.mouse.up();
  await waitSettled(page);
  const dragAfter = await dragNode.getAttribute('transform');
  record('graph20_node_drag_moves_without_opening_note', dragBefore !== dragAfter && (await page.locator('.ms-tab.active .ms-tab-name').innerText()).includes('知识图谱'), { dragBefore, dragAfter });

  // Search + clear.
  const searchInput = page.locator('input[aria-label="搜索图谱节点"]');
  await searchInput.fill('权限');
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode.ms-match').length > 0, null, { timeout: 10000 });
  await sleep(200);
  const searched = await measure(page);
  record('graph20_search_highlight_and_labels',
    searched.nodes.some(n => n.match) && searched.nodes.some(n => n.dim) && searched.labelCount >= 1 && overlaps(searched.labels) === 0,
    { matches: searched.nodes.filter(n => n.match).length, labels: searched.labelCount, overlaps: overlaps(searched.labels) });
  await clearSearch(page);
  await page.mouse.click(10, 10); await sleep(120);

  // Context menu + local depth 1/2/3.
  await page.locator('.ms-gnode[aria-label^="MindSpace 知识图谱交互设计原则"]').first().click({ button: 'right' });
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-graph-context-menu') && !document.querySelector('.ms-graph-context-menu').hidden), null, { timeout: 10000 });
  const menuText = await page.locator('.ms-graph-context-menu').innerText();
  record('graph20_context_menu_actions', ['打开笔记', '查看局部关系', '聚焦此节点', '复制双链'].every(t => menuText.includes(t)), menuText);
  await page.locator('.ms-graph-context-menu .ms-graph-ctx-item').filter({ hasText: '查看局部关系' }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱'), null, { timeout: 20000 });
  await waitSettled(page);
  const local1 = await measure(page);
  await page.locator('.ms-graph-depth button').filter({ hasText: '2 层' }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('2 层'), null, { timeout: 20000 });
  await waitSettled(page);
  const local2 = await measure(page);
  await page.locator('.ms-graph-depth button').filter({ hasText: '3 层' }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('3 层'), null, { timeout: 20000 });
  await waitSettled(page);
  const local3 = await measure(page);
  record('graph20_local_depth1_2_3_render_relations',
    local1.realNodeCount >= 2 && local1.edgeCount >= 1 && local1.stats.includes('1 层')
      && local2.realNodeCount >= local1.realNodeCount && local3.realNodeCount >= local2.realNodeCount
      && local1.dataset.layoutRunner !== 'pending',
    { d1: [local1.realNodeCount, local1.edgeCount], d2: local2.realNodeCount, d3: local3.realNodeCount });
  await page.locator('.ms-graph-toolbar button').filter({ hasText: '返回全局' }).click();
  await page.waitForFunction(() => !(document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱'), null, { timeout: 20000 });
  await waitSettled(page);

  // Switch the local center via the scope control, not the context-menu shortcut.
  const second = fx.nodes.find(item => item.title.startsWith('权限准入'));
  const secondNode = page.locator('.ms-gnode[data-node-id="' + second.id + '"]');
  await secondNode.click({ button: 'right' });
  await page.getByRole('button', { name: '聚焦此节点' }).click();
  await page.getByRole('tab', { name: '局部', exact: true }).click();
  await waitSettled(page);
  const actualFocus = await page.locator('.ms-gnode.ms-focus').getAttribute('data-node-id');
  record('graph20_local_scope_follows_current_selection', actualFocus === second.id, { actualFocus, expected: second.id });
  await page.getByRole('button', { name: '返回全局' }).click();
  await waitSettled(page);

  // A real graph -> note -> graph round trip must retain the user's camera and query.
  await searchInput.fill('权限准入');
  await page.locator('.ms-graph-search-row').filter({ hasText: second.title }).first().click();
  await page.locator('.ms-graph-zoom button[aria-label="放大"]').click();
  const beforeVisit = await measure(page);
  await secondNode.click();
  await page.locator('.ms-note-view[data-node-id="' + second.id + '"] .ms-doc-body').waitFor();
  await page.locator('.ms-tab[data-key="graph"]').click();
  await waitSettled(page);
  const waitForCameraSize = () => page.waitForFunction(size => {
    const stage = document.querySelector('.ms-graph-stage')?.getBoundingClientRect();
    const box = document.querySelector('.ms-graph-svg')?.viewBox.baseVal;
    return stage?.width === size.width && stage.height === size.height
      && box?.width === Math.round(size.width) && box.height === Math.round(size.height);
  }, beforeVisit.stage);
  await waitForCameraSize();
  const afterVisit = await measure(page);
  const restoredQuery = await searchInput.inputValue();
  record('graph20_note_roundtrip_restores_camera_and_search',
    beforeVisit.camera !== base.camera && beforeVisit.camera === afterVisit.camera && restoredQuery === '权限准入',
    { before: beforeVisit.camera, after: afterVisit.camera, restoredQuery });
  await toggle.click();
  await inspector.waitFor({ state: 'visible' });
  await toggle.click();
  await inspector.waitFor({ state: 'hidden' });
  await waitSettled(page);
  await waitForCameraSize();
  const afterToggle = await measure(page);
  record('graph20_inspector_toggle_retains_manually_adjusted_camera',
    beforeVisit.camera === afterToggle.camera, { before: beforeVisit.camera, after: afterToggle.camera });
  await clearSearch(page);
  await page.locator('.ms-graph-zoom button[aria-label="重置 / 适配视图"]').click();
  await page.mouse.click(base.stage.x + 24, base.stage.y + base.stage.height - 24);
  await waitSettled(page);

  // Settings: filters, groups, labels, arrows, node size, forces, relayout, remount, reset.
  await page.locator('.ms-graph-settings-trigger').click();
  await page.waitForSelector('.ms-graph-settings:not([hidden])', { timeout: 10000 });
  const catSelect = page.locator('.ms-graph-settings select[aria-label="关系类型过滤"]');
  await catSelect.selectOption('wikilink');
  await waitSettled(page);
  const wiki = await measure(page);
  await catSelect.selectOption('semantic');
  await waitSettled(page);
  const semantic = await measure(page);
  record('graph20_filters_change_projection_and_resample_layout',
    wiki.edgeCount !== semantic.edgeCount && wiki.edgeCount > 0 && semantic.edgeCount > 0 && semantic.dataset.layoutRunner === 'worker',
    { wikilink: wiki.edgeCount, semantic: semantic.edgeCount });
  await catSelect.selectOption('all');
  await waitSettled(page);

  await page.locator('.ms-graph-settings-section summary').filter({ hasText: '颜色组' }).click();
  await page.locator('.ms-graph-add-group').click();
  const groupRow = page.locator('.ms-graph-group-row').last();
  await groupRow.locator('select.ms-select-xs').selectOption('title');
  await groupRow.locator('.ms-graph-color-input').evaluate((node, value) => { node.value = value; node.dispatchEvent(new Event('input', { bubbles: true })); }, '#d24d7a');
  await groupRow.locator('.ms-input-xs').fill('运行时');
  await sleep(160);
  const colorState = await page.evaluate(() => ({
    colored: [...document.querySelectorAll('.ms-gnode')].filter(node => node.style.getPropertyValue('--folder-color') === '#d24d7a').length,
    legend: document.querySelector('.ms-graph-legend')?.innerText ?? '',
    persisted: JSON.parse(localStorage.getItem('codeleveler.mindspace.graph.settings.v6') || '{}').colorGroups,
  }));
  record('graph20_color_groups_apply_and_persist', colorState.colored >= 1 && colorState.legend.includes('运行时') && (colorState.persisted ?? []).some(g => g.query === '运行时'), colorState);
  // Clear any lingering selection so hover-only labels can be asserted alone.
  const colorStage = (await measure(page)).stage;
  await page.mouse.click(colorStage.x + 22, colorStage.y + colorStage.height - 22);
  await sleep(140);

  const labelSelect = page.locator('.ms-graph-settings select[aria-label="标题显示模式"]');
  await labelSelect.selectOption('always');
  await sleep(160);
  const always = await measure(page);
  await labelSelect.selectOption('hover');
  await sleep(160);
  const hoverOnly = await measure(page);
  await labelSelect.selectOption('none');
  await sleep(160);
  const noneLabels = await measure(page);
  await labelSelect.selectOption('auto');
  const arrowToggle = page.locator('.ms-graph-settings label.ms-graph-check').filter({ hasText: '显示关系方向箭头' }).locator('input');
  await arrowToggle.check();
  await sleep(140);
  const arrows = await measure(page);
  record('graph20_label_modes_and_arrows',
    always.labelCount > 0 && overlaps(always.labels) === 0 && hoverOnly.labelCount === 0 && noneLabels.labelCount === 0 && arrows.dataset.arrows === 'true',
    { always: always.labelCount, overlaps: overlaps(always.labels), hover: hoverOnly.labelCount, none: noneLabels.labelCount });
  const nodeSizeInput = page.locator('.ms-graph-settings .ms-graph-range input[aria-label="节点大小"]');
  await nodeSizeInput.evaluate(node => { node.value = '1.5'; node.dispatchEvent(new Event('input', { bubbles: true })); });
  await sleep(140);
  const sized = await measure(page);
  record('graph20_node_size_setting_scales_nodes', Math.max(...sized.nodes.map(n => n.r)) > Math.max(...radii), { defaultMax: Math.max(...radii), scaledMax: Math.max(...sized.nodes.map(n => n.r)) });
  await nodeSizeInput.evaluate(node => { node.value = '1'; node.dispatchEvent(new Event('input', { bubbles: true })); });
  await arrowToggle.uncheck();

  await page.locator('.ms-graph-settings-section summary').filter({ hasText: '力度' }).click();
  const repelInput = page.locator('.ms-graph-settings .ms-graph-range input[aria-label="斥力"]');
  await repelInput.evaluate(node => { node.value = '820'; node.dispatchEvent(new Event('input', { bubbles: true })); node.dispatchEvent(new Event('change', { bubbles: true })); });
  await sleep(450);
  await waitSettled(page);
  const forced = await measure(page);
  record('graph20_force_settings_relayout_through_worker',
    forced.dataset.layoutRunner === 'worker' && forced.nodes.every(n => n.transform && !n.transform.includes('NaN')),
    { runner: forced.dataset.layoutRunner, nodes: forced.nodes.length, layoutMs: forced.dataset.layoutMs });
  const beforeRelayoutMs = forced.dataset.layoutMs;
  await page.locator('.ms-graph-settings-actions button').filter({ hasText: '重新布局' }).click();
  await sleep(120);
  await waitSettled(page, 30000);
  const relaid = await measure(page);
  record('graph20_relayout_button_recomputes_valid_layout',
    relaid.nodes.every(n => n.transform && !n.transform.includes('NaN')) && relaid.dataset.layoutRunner === 'worker' && relaid.dataset.settled === 'true',
    { runner: relaid.dataset.layoutRunner, layoutMsBefore: beforeRelayoutMs, layoutMsAfter: relaid.dataset.layoutMs });

  // Remount preferences + deterministic positions.
  const positions = graph => JSON.stringify(graph.nodes.map(n => [n.id, n.transform]));
  await labelSelect.selectOption('hover');
  await page.locator('.ms-tab .ms-tab-name').filter({ hasText: /^知识首页$/ }).first().click();
  await sleep(160);
  await page.evaluate(() => {
    const tab = [...document.querySelectorAll('.ms-tab')].find(item => item.querySelector('.ms-tab-name')?.textContent === '知识图谱');
    tab?.click();
  });
  await page.waitForSelector('.ms-graph-stage', { timeout: 20000 });
  await waitSettled(page);
  const remounted = await measure(page);
  record('graph20_preferences_and_positions_stable_across_remount',
    remounted.dataset.labels === 'hover' && remounted.dataset.layoutRunner === 'cache'
      && positions(remounted) === positions(relaid),
    { labels: remounted.dataset.labels, runner: remounted.dataset.layoutRunner });
  await page.locator('.ms-graph-settings-trigger').click();
  await page.waitForSelector('.ms-graph-settings:not([hidden])');
  await page.locator('.ms-graph-settings-actions button').filter({ hasText: '恢复默认' }).click();
  await waitSettled(page);
  const restored = await measure(page);
  record('graph20_reset_defaults_restores_clean_overview',
    restored.dataset.labels === 'auto' && restored.labelCount === 0 && restored.dataset.arrows === 'false' && restored.edgeCount === 46,
    { labels: restored.dataset.labels, labelCount: restored.labelCount, edges: restored.edgeCount, stats: restored.stats });
  await shot(page, 'graph-20-overview-restored-light');

  record('graph20_interactions_do_not_mutate_vault', await hashVault(fx.vault) === vaultBefore);

  // Empty state via filters then reset. Clear any pending selection first.
  const blankStage = restored.stage;
  await page.mouse.click(blankStage.x + 24, blankStage.y + blankStage.height - 24);
  await sleep(140);
  await page.locator('.ms-graph-settings-trigger').click();
  await page.waitForSelector('.ms-graph-settings:not([hidden])');
  const orphanToggle = page.locator('.ms-graph-settings label.ms-graph-check').filter({ hasText: '显示孤立节点' }).locator('input');
  await orphanToggle.uncheck();
  await page.locator('.ms-graph-settings select[aria-label="关系类型过滤"]').selectOption('source');
  await sleep(220);
  await waitSettled(page);
  const empty = await measure(page);
  record('graph20_empty_state_after_filters', empty.realNodeCount === 0 && empty.emptyVisible, { nodes: empty.realNodeCount, empty: empty.emptyVisible });
  await page.locator('.ms-graph-settings-actions button').filter({ hasText: '恢复默认' }).click();
  await waitSettled(page);

  // Open note, metadata hidden, editor regression, vault integrity.
  await page.locator('.ms-gnode[aria-label^="MindSpace 知识图谱交互设计原则"]').first().click();
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('MindSpace 知识图谱交互设计原则'), null, { timeout: 20000 });
  const noteText = await page.locator('.ms-note-view').innerText();
  record('graph20_metadata_hidden_in_note', !noteText.includes('mkp_version') && !noteText.includes('mkp_relations'), {});
  await page.locator('[data-note-mode="edit"]').click();
  await page.waitForSelector('.cm-content', { timeout: 15000 });
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown').catch(() => {});
  await page.keyboard.insertText('\n\nGRAPH_UX_V21_EDITOR_OK');
  const editNode = fx.nodes.find(n => n.title === 'MindSpace 知识图谱交互设计原则');
  const editPath = path.join(fx.vault, editNode.path);
  let saved = '';
  for (let attempt = 0; attempt < 30; attempt += 1) {
    await sleep(200);
    saved = await readFile(editPath, 'utf8').catch(() => '');
    if (saved.includes('GRAPH_UX_V21_EDITOR_OK')) break;
  }
  record('graph20_editor_regression_after_graph_navigation',
    saved.includes('GRAPH_UX_V21_EDITOR_OK') && saved.includes(`mkp_node: ${editNode.id}`) && saved.includes('mkp_relations:'),
    { saved: saved.includes('GRAPH_UX_V21_EDITOR_OK'), metadata: saved.includes('mkp_node:') });
  // Vault changed by the explicit editor action above only after the graph
  // interaction hash was captured; verify rename identity after closing.
  evidence.errors.push(...errors.map(e => `20: ${e}`));
  record('graph20_no_renderer_errors', errors.length === 0, errors.slice(0, 5));
  await app.close(); activeApp = null; await sleep(250);

  const beforeNodes = JSON.parse(fixtureCli(binary, fx, ['mindspace', 'nodes', 'list', '--vault', fx.vault, '--state', fx.state, '--json']));
  const renameTarget = beforeNodes.find(n => n.title.startsWith('孤立节点：长期归档')) ?? beforeNodes[beforeNodes.length - 1];
  const before = beforeNodes.find(n => n.title === renameTarget.title);
  const oldAbs = path.join(fx.vault, before.path);
  const newRel = path.join(path.dirname(before.path), `renamed-${path.basename(before.path)}`);
  await rename(oldAbs, path.join(fx.vault, newRel));
  fixtureCli(binary, fx, ['mindspace', 'reconcile', '--vault', fx.vault, '--state', fx.state, '--json']);
  const afterNodes = JSON.parse(fixtureCli(binary, fx, ['mindspace', 'nodes', 'list', '--vault', fx.vault, '--state', fx.state, '--json']));
  const after = afterNodes.find(n => n.node_id === before.node_id);
  record('graph20_rename_preserves_node_identity', Boolean(after) && after.title === before.title && after.path === newRel.split(path.sep).join('/'), { before, after });
  evidence.data.vault_hash_before = vaultBefore;
}

async function runIndexedLinks() {
  const fx = await ensureFixture({ binary, rootDir: path.join(fixturesRoot, 'links'), size: '200', providerPort, force: true });
  // The last five notes are isolated in this fixture. Give two the same
  // title, and let a third reference one explicitly and one ambiguously.
  const [left, right, focus] = fx.nodes.slice(-3);
  const title = '同名周报';
  const hub = '项目导航';
  const changeTitle = async (node, name, body) => {
    const filename = path.join(fx.vault, node.path);
    const text = await readFile(filename, 'utf8');
    await writeFile(filename, text.replace(/^mkp_title: .*$/m, 'mkp_title: ' + JSON.stringify(name))
      .replace(/^# .*$/m, '# ' + name) + '\n' + body + '\n');
  };
  await changeTitle(left, title, '第一份周报');
  await changeTitle(right, title, '第二份周报');
  const pathTarget = right.path.replace(/\.md$/, '');
  await changeTitle(focus, hub, '[[同名周报]] 与 [[' + pathTarget + '|指定周报]]');
  for (const item of fx.nodes.slice(0, 101)) {
    const filename = path.join(fx.vault, item.path);
    await writeFile(filename, await readFile(filename, 'utf8') + '\n[[项目导航]]\n');
  }
  fixtureCli(binary, fx, ['mindspace', 'reconcile', '--vault', fx.vault, '--state', fx.state, '--json']);
  const before = await hashVault(fx.vault);
  const { app, page, errors } = await launchApp(fx);
  await openGraph(page);
  const hubNode = page.locator('.ms-gnode[data-node-id="' + focus.id + '"]');
  await hubNode.focus();
  await page.keyboard.press('Space');
  const toggle = page.getByRole('button', { name: '切换关联上下文面板' });
  await toggle.click();
  const inspector = page.locator('.ms-inspector');
  const graphMore = inspector.getByRole('button', { name: '加载更多关联' });
  await graphMore.waitFor();
  const graphPaths = async () => {
    const paths = new Set(await inspector.locator('button .ms-item-desc').allTextContents());
    return fx.nodes.slice(0, 101).filter(node => paths.has(node.path)).length;
  };
  const firstGraphPage = await graphPaths();
  await graphMore.click();
  await graphMore.waitFor({ state: 'detached' });
  const secondGraphPage = await graphPaths();
  record('graph_inspector_backlinks_show_paths_across_pages', firstGraphPage === 100 && secondGraphPage === 101,
    { firstGraphPage, secondGraphPage });
  await toggle.click();
  await inspector.waitFor({ state: 'hidden' });
  await hubNode.focus();
  await page.keyboard.press('Enter');
  await page.locator('.ms-note-view[data-node-id="' + focus.id + '"] .ms-doc-body').waitFor();
  const backlinks = page.locator('.ms-related-rel-wikilink.ms-related-rel-incoming');
  const more = page.getByRole('button', { name: '加载更多关联' });
  await more.waitFor();
  const firstPage = await backlinks.count();
  await more.click();
  await more.waitFor({ state: 'detached' });
  const secondPage = await backlinks.count();
  record('indexed_backlinks_load_second_page_without_replacing_note', firstPage === 100 && secondPage === 101
    && (await page.locator('.ms-doc-body').innerText()).includes('指定周报'), { firstPage, secondPage });
  const ambiguous = page.locator('.markdown-wikilink[data-wikilink="同名周报"]');
  record('indexed_ambiguous_target_not_auto_linked', await ambiguous.getAttribute('data-missing') === 'true'
    && await page.locator('.ms-related-entity[data-entity-id="' + left.id + '"]').count() === 0);
  await ambiguous.click();
  const picker = page.getByRole('dialog', { name: '选择要打开的笔记' });
  await picker.waitFor();
  const options = await picker.locator('option').allTextContents();
  await picker.locator('select').selectOption({ label: left.path });
  await picker.getByRole('button', { name: '打开笔记' }).click();
  await page.locator('.ms-note-view[data-node-id="' + left.id + '"] .ms-doc-body').waitFor();
  record('ambiguous_link_picks_requested_path', options.includes(left.path) && options.includes(right.path)
    && (await page.locator('.ms-doc-body').innerText()).includes('第一份周报'));
  await page.locator('.ms-tab[data-key="note:' + focus.id + '"]').click();
  await page.getByRole('button', { name: '指定周报' }).first().click();
  await page.locator('.ms-note-view[data-node-id="' + right.id + '"] .ms-doc-body').waitFor();
  record('explicit_link_visits_correct_duplicate', (await page.locator('.ms-doc-body').innerText()).includes('第二份周报'));
  record('indexed_navigation_read_only', before === await hashVault(fx.vault));
  evidence.errors.push(...errors.map(e => 'links: ' + e));
  await app.close(); activeApp = null;
}

async function runScaled(size, expectations = {}) {
  const fx = await prepareFixture(await ensureFixture({ binary, rootDir: fixturesRoot, size, providerPort }), { binary, providerPort });
  const vaultBefore = await hashVault(fx.vault);
  const { app, page, errors } = await launchApp(fx);
  const open = await openGraph(page, 90000);
  const info = await measure(page);
  const pop = Number(info.dataset.layoutCommunities ?? 0);
  record(`graph_${size}_counts_and_sampling_explicit`,
    info.realNodeCount === expectations.rendered
      && Number(info.dataset.totalIndexed) === expectations.total
      && info.dataset.sampled === expectations.sampled
      && info.edgeCount === expectations.edges
      && info.stats.includes(expectations.statsIncludes)
      && info.statsTitle.includes('已索引'),
    { dataset: { total: info.dataset.totalIndexed, returned: info.dataset.returnedNodes, rendered: info.realNodeCount, edges: info.edgeCount, sampled: info.dataset.sampled, components: info.dataset.totalComponents, strategy: info.dataset.layoutStrategy }, stats: info.stats, expected: expectations });
  record(`graph_${size}_default_labels_and_worker_layout`,
    info.dataset.layoutRunner === 'worker' && info.dataset.settled === 'true'
      && info.labelCount === 0 && info.nodes.every(n => n.stub || n.color === 'rgb(92, 92, 92)')
      && Number.isFinite(Number(info.dataset.layoutMs)) && pop >= 0,
    { runner: info.dataset.layoutRunner, layoutMs: info.dataset.layoutMs, communities: pop, components: info.dataset.layoutComponents, labels: info.labelCount, overlaps: overlaps(info.labels), resultWindow: open.openMs });
  evidence.metrics[`${size}_open_ms`] = open.openMs;
  evidence.metrics[`${size}_layout_ms`] = Number(info.dataset.layoutMs);
  evidence.metrics[`${size}_counts`] = { total: info.dataset.totalIndexed, returned: info.dataset.returnedNodes, rendered: info.realNodeCount, edges: info.edgeCount, sampled: info.dataset.sampled };
  await shot(page, `graph-${size}-overview-light`);
  const point = await page.evaluate(() => {
    const nodes = [...document.querySelectorAll('.ms-gnode:not(.ms-gnode-stub)')];
    nodes.sort((a, b) => b.querySelector('.ms-gnode-shape').r.baseVal.value - a.querySelector('.ms-gnode-shape').r.baseVal.value);
    for (const n of nodes) {
      const r = n.querySelector('.ms-gnode-shape').getBoundingClientRect();
      const x = Math.round(r.x + r.width / 2);
      const y = Math.round(r.y + r.height / 2);
      if (document.elementFromPoint(x, y)?.closest('.ms-gnode') === n) return { x, y, id: n.dataset.nodeId };
    }
    throw Error('No clickable node');
  });
  await page.mouse.move(point.x, point.y);
  await page.waitForFunction(id => document.querySelector('.ms-gnode.ms-hovered')?.dataset.nodeId === id, point.id);
  const focus = await measure(page);
  record(`graph_${size}_focus_is_local_and_stable`,
    focus.labelCount === 1 && focus.nodes.every((n, i) => n.transform === info.nodes[i].transform)
      && focus.nodes.some(n => n.hovered && n.color === 'rgb(139, 108, 239)')
      && focus.activeColors.length > 0 && focus.activeColors.every(c => c === 'rgb(139, 108, 239)'),
    { id: point.id, labels: focus.labelCount, activeEdges: focus.activeColors.length });
  await shot(page, `graph-${size}-focus-light`);
  await page.mouse.move(10, 10);
  if (expectations.hiddenSearch) {
    const visibleAria = await page.locator('.ms-gnode').evaluateAll(list => list.map(n => n.getAttribute('aria-label') ?? ''));
    const hidden = fx.nodes.filter(n => !visibleAria.some(aria => aria.startsWith(`${n.title}（`)));
    const target = hidden[hidden.length - 1];
    const input = page.locator('input[aria-label="搜索图谱节点"]');
    await input.fill('Knowledge');
    const caption = page.locator('.ms-graph-search-caption');
    await caption.waitFor();
    const captionText = await caption.innerText();
    const rows = await page.locator('.ms-graph-search-row').count();
    record('graph_search_page_shows_limit_and_all_returned_rows', rows === 30 && captionText.includes('前 30 条'), { rows, captionText });
    await input.fill('节点');
    await page.mouse.click(340, 280);
    await sleep(500);
    record('graph_dismissed_search_stays_closed', !await page.locator('.ms-graph-search-results').isVisible());
    const started = Date.now();
    await input.fill(target.title);
    await page.waitForFunction(title => [...document.querySelectorAll('.ms-graph-search-row')].some(row => (row.textContent ?? '').includes(title)), target.title, { timeout: 15000 });
    await sleep(160);
    const dropdown = await page.locator('.ms-graph-search-results').innerText();
    const searchMs = Date.now() - started;
    record(`graph_${size}_search_finds_hidden_node`, dropdown.includes('不在有界视图') && dropdown.includes(target.title), { searchMs, snippet: dropdown.slice(0, 160) });
    const row = page.locator('.ms-graph-search-row').filter({ hasText: target.title }).first();
    const localStarted = Date.now();
    await row.click();
    await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱（'), null, { timeout: 20000 });
    await waitSettled(page, 30000);
    const localInfo = await measure(page);
    const localMs = Date.now() - localStarted;
    record(`graph_${size}_hidden_node_accessible_via_local_graph`,
      localInfo.realNodeCount >= 2 && localInfo.edgeCount >= 1 && localInfo.stats.includes('局部图谱（')
        && ['worker', 'cache'].includes(localInfo.dataset.layoutRunner),
      { localMs, nodes: localInfo.realNodeCount, stubs: localInfo.stubCount, edges: localInfo.edgeCount, runner: localInfo.dataset.layoutRunner, settled: localInfo.dataset.settled, stats: localInfo.stats.slice(0, 120) });
    evidence.metrics[`${size}_search_ms`] = searchMs;
    evidence.metrics[`${size}_local_ms`] = localMs;
    await page.locator('.ms-graph-toolbar button').filter({ hasText: '返回全局' }).click();
    await page.waitForFunction(() => !(document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱（'), null, { timeout: 20000 });
    await waitSettled(page);
    await clearSearch(page);
  }
  if (expectations.real) {
    await page.mouse.move(10, 10);
    await page.locator('.ms-graph-settings-trigger').click();
    await page.waitForSelector('.ms-graph-settings:not([hidden])');
    const diag = await page.locator('.ms-graph-diagnostics').textContent();
    record('graph_real_diagnostics_reports_components_and_full_strategy',
      diag.includes('full') && diag.includes('7 / 7') && diag.includes('社区'),
      diag.slice(0, 220));
    await page.locator('.ms-graph-diagnostic-details summary').click();
    await page.locator('.ms-graph-diagnostics').scrollIntoViewIfNeeded();
    await shot(page, 'graph-real-diagnostics');
    await page.keyboard.press('Escape');
  }
  evidence.errors.push(...errors.map(e => `${size}: ${e}`));
  record(`graph_${size}_no_renderer_errors`, errors.length === 0, errors.slice(0, 5));
  const vaultAfter = await hashVault(fx.vault);
  record(`graph_${size}_interactions_do_not_mutate_vault`, vaultBefore === vaultAfter, {});
  await app.close(); activeApp = null; await sleep(200);
}

try {
  evidence.environment = {
    platform: process.platform, arch: process.arch, node: process.version, electron: '44.5.1',
    runtime_head: spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim(),
    binary_version: spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout.trim(),
    binary_sha256: createHash('sha256').update(await readFile(binary)).digest('hex'),
    fixtures_root: fixturesRoot, binary,
  };
  console.log('environment', evidence.environment);
  await runPrimary20();
  await runIndexedLinks();
  await runScaled('200', { rendered: 200, total: 200, edges: 485, sampled: 'false', statsIncludes: '显示 200 / 200 个节点' });
  await runScaled('1000', { rendered: 1000, total: 1000, edges: 2474, sampled: 'false', statsIncludes: '显示 1,000 / 1,000 个节点' });
  await runScaled('10000', { rendered: 2000, total: 10000, edges: 4460, sampled: 'true', statsIncludes: '显示 2,000 / 10,000 个节点', hiddenSearch: true });
  await runScaled('real', { rendered: 1006, total: 1006, edges: 1400, sampled: 'false', statsIncludes: '显示 1,006 / 1,006 个节点', real: true });
} catch (error) {
  if (activeApp) {
    const page = activeApp.windows().find(item => item.url().includes('mindspace.html'));
    if (page) await shot(page, 'graph-failure').catch(() => {});
  }
  evidence.errors.push(`fatal: ${error.stack || error.message}`);
  console.error('FATAL', error);
} finally {
  await closeActiveApp();
  chatServer.close();
  evidence.finished_at = new Date().toISOString();
  evidence.passed = evidence.checks.every(c => c.passed) && evidence.errors.length === 0;
  await writeFile(path.join(outDir, 'acceptance-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(`\nSUMMARY passed=${evidence.passed} checks=${evidence.checks.filter(c => c.passed).length}/${evidence.checks.length} errors=${evidence.errors.length}`);
  if (!evidence.passed) {
    console.log('FAILED:', evidence.checks.filter(c => !c.passed));
    console.log('ERRORS:', evidence.errors.slice(0, 10));
    process.exitCode = 1;
  }
}