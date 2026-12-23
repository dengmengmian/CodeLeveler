// Exact 10,000-node MindSpace graph acceptance on real Electron + shared
// bridge + real Runtime (debug build) + isolated test HOME/profile/workspace.
// The dataset is prepared ahead of time by the R5 scale benchmark
// (capabilities/leveler-mindspace/tests/r5_scale.rs, R5_SCALE_ROOT) so this
// run measures typed-protocol queries and UI rendering, not Reconcile.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { mkdtemp, mkdir, writeFile, readFile, readdir, realpath, rm, stat } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { desktopLaunchOptions } from './desktop-launch.mjs';
import os from 'node:os';
import path from 'node:path';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(scriptDir, '..');
const repoRoot = path.resolve(root, '../../..');
const binary = process.env.LEVELER_BINARY || path.join(repoRoot, `target/debug/leveler${process.platform === 'win32' ? '.exe' : ''}`);
const preparedRoot = process.env.LEVELER_GRAPH10K_FIXTURE || '/tmp/leveler-ui-v1-10k-fixture/home/mindspace';
const scaleReportPath = process.env.LEVELER_GRAPH10K_REPORT || '/tmp/leveler-ui-v1-10k-fixture/scale-10000.json';
const outDir = process.env.LEVELER_GRAPH10K_OUTPUT || path.join(repoRoot, 'docs/dev/mindspace-ui-v1/evidence/final-integration/graph10k');
await mkdir(outDir, { recursive: true });
const preparedVault = path.join(preparedRoot, 'vault');
const preparedState = path.join(preparedRoot, 'state');
assert.ok(await exists(preparedVault), `10k prepared vault missing: ${preparedVault}`);
assert.ok(await exists(preparedState), `10k prepared state missing: ${preparedState}`);
const scaleReport = JSON.parse(await readFile(scaleReportPath, 'utf8'));
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
async function exists(file) { try { await stat(file); return true; } catch { return false; } }

const evidence = {
  scope: 'prepared exact 10,000-node dataset (R5 scale benchmark) + real Electron + shared bridge + real Runtime + typed protocol + isolated test HOME/profile/workspace',
  passed: false, checks: [], errors: [], timings_ms: {}, memory: {}, dataset: {}, graph: {},
};
const checks = evidence.checks;
const record = (name, passed, detail = null) => {
  checks.push({ name, passed, detail });
  assert.ok(passed, `${name} failed${detail != null ? `: ${typeof detail === 'string' ? detail : JSON.stringify(detail)}` : ''}`);
};

let chatRequests = 0;
const server = createServer(async (request, response) => {
  let raw = '';
  for await (const chunk of request) raw += chunk;
  let body = {};
  try { body = JSON.parse(raw); } catch { /* empty */ }
  const tools = (body.tools ?? []).map(tool => tool.function?.name ?? tool.name ?? '');
  const jsonReply = message => {
    if (response.writableEnded) return;
    response.writeHead(200, { 'content-type': 'application/json' });
    response.end(JSON.stringify({ id: 'graph10k-fixture', object: 'chat.completion', created: 1, model: 'fixture-vision', choices: [{ index: 0, message, finish_reason: 'tool_calls' }] }));
  };
  if (tools.includes('record_memory_observations')) {
    jsonReply({ role: 'assistant', content: null, tool_calls: [{ id: 'call_capture', type: 'function', function: { name: 'record_memory_observations', arguments: JSON.stringify({ outcome: 'noop', observations: [] }) } }] });
    return;
  }
  chatRequests += 1;
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'graph10k-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: 'GRAPH10K_OK' }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'graph10k-chat', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));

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
  return found;
}

function cli(fixture, args) {
  const out = spawnSync(binary, args, { env: fixture.env, encoding: 'utf8', timeout: 60000 });
  if (out.status !== 0) throw new Error(`leveler ${args.join(' ')} failed: ${out.stderr}`);
  return out.stdout;
}

async function typedGraphQuery(fixture, maxNodes, maxEdges) {
  return fixture.page.evaluate(async ({ spaceId, maxNodes: nodes, maxEdges: edges }) => {
    const session = await window.desktop.getSession();
    const sid = session.session_id;
    const queryId = crypto.randomUUID();
    const started = performance.now();
    const frames = [];
    const off = window.desktop.onEvent(frame => {
      if (frame?.event === 'runtime' && frame.data?.query_id === queryId) frames.push(frame.data);
    });
    try {
      const ack = await window.desktop.deliver({
        command_id: crypto.randomUUID(), session_id: sid, expected_version: null, issued_at: new Date().toISOString(),
        command: { type: 'query_mind_space_graph', session_id: sid, query_id: queryId, space_id: spaceId, max_nodes: nodes, max_edges: edges },
      });
      const deadline = performance.now() + 30000;
      let event = null;
      while (performance.now() < deadline) {
        event = frames.find(item => item.type === 'mind_space_graph_loaded');
        if (event) break;
        await new Promise(resolve => setTimeout(resolve, 10));
      }
      const elapsedMs = Math.round((performance.now() - started) * 10) / 10;
      const graph = event?.graph ?? null;
      const response = {
        ack, elapsed_ms: elapsedMs, error: event?.error ?? null, received: Boolean(event),
        meta: graph ? {
          space_id: graph.space_id, node_limit: graph.node_limit, edge_limit: graph.edge_limit,
          total_nodes: graph.total_nodes, total_edges: graph.total_edges, truncated: graph.truncated,
          nodes: graph.nodes.length, edges: graph.edges.length,
        } : null,
        nodes: graph?.nodes ?? [],
        edges: graph?.edges ?? [],
      };
      return response;
    } finally {
      off?.();
    }
  }, { spaceId: fixture.spaceId, maxNodes, maxEdges });
}

let fixture = null;
let app = null;
try {
  evidence.runtime_head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repoRoot, encoding: 'utf8' }).stdout.trim();
  evidence.binary_version = spawnSync(binary, ['--version'], { encoding: 'utf8' }).stdout.trim();
  evidence.dataset = {
    seed: scaleReport.seed,
    space_id: scaleReport.space_id,
    prepared_root: preparedRoot,
    scale_report: scaleReportPath,
    state_counts: scaleReport.state_counts,
    dataset: scaleReport.dataset,
    index_db: scaleReport.paths?.index_db ?? path.join(preparedState, 'index.sqlite'),
    index_sha256: createHash('sha256').update(await readFile(scaleReport.paths?.index_db ?? path.join(preparedState, 'index.sqlite'))).digest('hex'),
    vault_files: (await walkFiles(preparedVault)).length,
    index_status: null,
    cli_status: null,
  };

  const temporary = await mkdtemp(path.join(os.homedir(), '.leveler-graph10k-'));
  const workspaceRoot = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-graph10k-work-')));
  const home = path.join(temporary, 'home');
  const workspace = path.join(workspaceRoot, 'workspace');
  const profile = path.join(temporary, 'profile');
  await mkdir(home, { recursive: true });
  await mkdir(workspace, { recursive: true });
  await writeFile(path.join(workspace, 'README.md'), '# Graph 10k acceptance workspace\n');
  spawnSync('git', ['init', '-q'], { cwd: workspace });
  spawnSync('git', ['add', '.']);
  spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });
  const env = { ...process.env, LEVELER_HOME: home };
  const config = `lang = "zh"
default_model = "fixture/fixture-vision"

[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:${server.address().port}"
api_key = "test-only"

[models.fixture-vision]
provider = "fixture"
model_id = "fixture-vision"
protocol = "openai_chat"
context_window = 131072
vision = true
pricing = { input_usd_per_mtok = 1.0, output_usd_per_mtok = 2.0 }

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "${preparedVault}"
state_path = "${preparedState}"
space_id = "${scaleReport.space_id}"
auto_capture = false
auto_dream = false
dream_min_pending = 1
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
`;
  await writeFile(path.join(home, 'config.toml'), config, { mode: 0o600 });
  fixture = { temporary, workspaceRoot, home, workspace, profile, spaceId: scaleReport.space_id, env: { ...env, LEVELER_BINARY: binary } };

  // Stage 1: verify the prepared dataset is durable, indexed and consistent.
  const statusBefore = JSON.parse(cli(fixture, ['mindspace', 'status', '--vault', preparedVault, '--state', preparedState, '--json']));
  evidence.dataset.cli_status = {
    initialized: statusBefore.initialized, index_status: statusBefore.index_status,
    spaces: statusBefore.spaces?.map(space => ({ space_id: space.space_id, node_count: space.node_count, index_status: space.index_status })),
  };
  evidence.dataset.index_status = statusBefore.index_status;
  record('graph10k_dataset_exact_10000_nodes',
    statusBefore.initialized === true
      && statusBefore.index_status === 'ready'
      && statusBefore.spaces?.some(space => space.space_id === scaleReport.space_id && space.node_count === 10000 && space.index_status === 'ready')
      && scaleReport.state_counts?.nodes === 10000
      && scaleReport.state_counts?.sources === 1221
      && scaleReport.state_counts?.relations >= 9997
      && evidence.dataset.vault_files === 10011,
    { status: evidence.dataset.cli_status, state_counts: scaleReport.state_counts, vault_files: evidence.dataset.vault_files });

  // Stage 2: launch real Electron + Runtime against the prepared dataset.
  const launchStarted = Date.now();
  const launchEnv = { ...fixture.env, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '120' };
  delete launchEnv.LEVELER_DESKTOP_EXE;
  app = await electron.launch(desktopLaunchOptions({ root, profile, env: launchEnv }));
  const chat = await app.firstWindow();
  chat.setDefaultTimeout(60000);
  chat.on('pageerror', error => evidence.errors.push(`chat pageerror: ${error.message}`));
  chat.on('console', msg => { if (msg.type() === 'error' && !/DevTools|Autofill|Electron Security Warning/.test(msg.text())) evidence.errors.push(`chat console: ${msg.text()}`); });
  await chat.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'), null, { timeout: 60000 });
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await chat.locator('#add-workspace').click();
  const group = chat.locator(`.workspace-group[data-workspace-path="${workspace}"]`);
  await group.waitFor({ timeout: 20000 });
  await group.locator('.group-new').click();
  await chat.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status')?.textContent !== '连接 Runtime…', null, { timeout: 60000 });
  await chat.locator('#message').fill('graph10k probe');
  await chat.locator('#send').click();
  await chat.waitForFunction(() => document.querySelector('.message.assistant .markdown')?.textContent.includes('GRAPH10K_OK'), null, { timeout: 60000 });
  evidence.timings_ms.launch_to_first_assistant_reply = Date.now() - launchStarted;

  const windowPromise = app.waitForEvent('window');
  const openStarted = Date.now();
  await chat.locator('#nav-knowledge').click();
  const page = await Promise.race([windowPromise, new Promise((_, reject) => setTimeout(() => reject(new Error('MindSpace window did not open')), 30000))]);
  page.setDefaultTimeout(60000);
  page.on('pageerror', error => evidence.errors.push(`mindspace pageerror: ${error.message}`));
  page.on('console', msg => { if (msg.type() === 'error' && !/DevTools|Autofill|Electron Security Warning/.test(msg.text())) evidence.errors.push(`mindspace console: ${msg.text()}`); });
  await page.waitForFunction(() => document.querySelector('.ms-shell'), null, { timeout: 30000 });
  evidence.timings_ms.open_mindspace_window = Date.now() - openStarted;
  await app.evaluate(({ BrowserWindow }) => {
    const win = BrowserWindow.getAllWindows().find(item => item.webContents.getURL().includes('/mindspace.html'));
    win?.setSize(1280, 800);
  });
  await page.waitForFunction(() => innerWidth === 1280 && innerHeight === 800, null, { timeout: 10000 });
  fixture.page = page;

  // Measure real typed-protocol graph queries (3 samples; no injected nodes).
  const memoryBefore = await app.evaluate(({ app }) => app.getAppMetrics().map(m => ({
    type: m.type, pid: m.pid, memoryKB: m.memory?.workingSetSize, cpuPercent: m.cpu?.percentCPUUsage,
  })));
  const queries = [];
  for (let index = 0; index < 3; index += 1) {
    const result = await typedGraphQuery(fixture, 240, 480);
    assert.ok(result.received, `typed graph query ${index} received no event`);
    assert.equal(result.error, null, `typed graph query ${index} error: ${result.error}`);
    assert.equal(result.ack?.ok, true);
    queries.push(result);
  }
  evidence.timings_ms.typed_graph_query = queries.map(item => item.elapsed_ms);
  const sample = queries[0];
  evidence.graph = { meta: sample.meta, query_samples: queries.map(item => ({ elapsed_ms: item.elapsed_ms, meta: item.meta })) };
  record('graph10k_typed_protocol_query_bounded',
    sample.meta?.node_limit === 240 && sample.meta?.edge_limit === 480
      && sample.meta?.total_nodes === 10000 && sample.meta?.nodes === 240 && sample.meta?.nodes <= 240
      && sample.meta?.edges <= 480 && sample.meta?.truncated === true
      && queries.every(item => item.meta.total_nodes === 10000 && item.meta.nodes <= 240 && item.meta.edges <= 480),
    { meta: sample.meta, samples: queries.map(item => item.elapsed_ms) });

  // Node/edge source correctness against the Vault and node graph.
  const nodeIds = new Set(sample.nodes.map(node => node.node_id));
  let pathsExist = 0;
  let titlesMatch = 0;
  for (const [index, node] of sample.nodes.entries()) {
    const vaultFile = path.join(preparedVault, node.path);
    if (await exists(vaultFile)) {
      pathsExist += 1;
      if (index < 24) {
        const head = (await readFile(vaultFile, 'utf8')).split('\n').slice(0, 12).join('\n');
        if (head.includes(`# ${node.title}`)) titlesMatch += 1;
      }
    }
  }
  const edgeKinds = {};
  for (const edge of sample.edges) edgeKinds[edge.kind] = (edgeKinds[edge.kind] ?? 0) + 1;
  const relationEdges = sample.edges.filter(edge => edge.kind === 'relation');
  const wikilinkEdges = sample.edges.filter(edge => edge.kind === 'wikilink');
  const edgesValid = sample.edges.every(edge =>
    (nodeIds.has(edge.from_node_id) || edge.dangling)
    && (nodeIds.has(edge.to_node_id) || edge.dangling)
    && (edge.kind !== 'relation' || Boolean(edge.relation_id)));
  record('graph10k_nodes_match_vault_and_edges_are_typed',
    pathsExist === sample.nodes.length && titlesMatch === Math.min(24, sample.nodes.length)
      && relationEdges.length > 0 && edgesValid
      && relationEdges.every(edge => edge.relation_type === 'related_to'),
    { nodes: sample.nodes.length, pathsExist, titlesMatch, edgeKinds, relationEdges: relationEdges.length, wikilinkEdges: wikilinkEdges.length, sampleNode: { path: sample.nodes[0]?.path, title: sample.nodes[0]?.title }, sampleEdges: sample.edges.slice(0, 3) });

  // Stage 3: open the real UI graph and measure first render / freezes / DOM.
  await page.evaluate(() => {
    window.__graphLag = { last: performance.now(), max: 0, ticks: 0 };
    window.__graphLagTimer = setInterval(() => {
      const now = performance.now();
      window.__graphLag.max = Math.max(window.__graphLag.max, now - window.__graphLag.last - 50);
      window.__graphLag.last = now;
      window.__graphLag.ticks += 1;
    }, 50);
  });
  const graphStarted = Date.now();
  await page.locator('.ms-rail-items .ms-rail-btn[aria-label^="知识图谱"]').click();
  await page.waitForSelector('.ms-graph-stage', { timeout: 60000 });
  await page.waitForFunction(() => {
    const stats = document.querySelector('.ms-graph-stats')?.innerText ?? '';
    return stats.includes('大图已简化') && stats.includes('共 10000 个节点') && document.querySelectorAll('.ms-gnode').length > 0;
  }, null, { timeout: 60000 });
  evidence.timings_ms.graph_first_render = Date.now() - graphStarted;
  const lag = await page.evaluate(() => {
    clearInterval(window.__graphLagTimer);
    return { maxLag_ms: Math.round(window.__graphLag.max * 10) / 10, ticks: window.__graphLag.ticks };
  });
  const graphUi = await page.evaluate(() => ({
    stats: document.querySelector('.ms-graph-stats')?.innerText ?? '',
    nodes: document.querySelectorAll('.ms-gnode').length,
    edges: document.querySelectorAll('.ms-gedge').length,
    degrade: Boolean(document.querySelector('.ms-graph-degrade')),
    degradeText: document.querySelector('.ms-graph-degrade')?.innerText ?? '',
    domTotal: document.querySelectorAll('*').length,
    toolbarRect: (() => { const r = document.querySelector('.ms-graph-toolbar')?.getBoundingClientRect(); return r ? { top: r.top, bottom: r.bottom, width: r.width } : null; })(),
    stageRect: (() => { const r = document.querySelector('.ms-graph-stage')?.getBoundingClientRect(); return r ? { top: r.top, bottom: r.bottom, width: r.width, height: r.height } : null; })(),
  }));
  evidence.graph.ui = graphUi;
  evidence.timings_ms.renderer_max_event_loop_lag = lag.maxLag_ms;
  record('graph10k_ui_bounded_and_degraded',
    graphUi.nodes === 240 && graphUi.edges <= 480 && graphUi.degrade
      && graphUi.stats.includes('大图已简化') && graphUi.stats.includes('共 10000 个节点')
      && lag.maxLag_ms < 5000,
    { ...graphUi, lag });
  await page.screenshot({ path: path.join(outDir, 'graph-10k-light-1280.png') });
  evidence.screenshots = ['graph-10k-light-1280.png'];

  // Filtering timing.
  const relationSelect = page.locator('select[aria-label="关系类型过滤"]');
  const filterStart = Date.now();
  await relationSelect.selectOption('wikilink');
  await page.waitForFunction(previous => {
    const stats = document.querySelector('.ms-graph-stats')?.innerText ?? '';
    return stats !== previous && stats !== '' && !document.querySelector('.ms-graph-stage')?.classList.contains('ms-loading');
  }, graphUi.stats, { timeout: 10000 });
  const wikilinkInfo = await page.evaluate(() => ({
    stats: document.querySelector('.ms-graph-stats')?.innerText ?? '',
    nodes: document.querySelectorAll('.ms-gnode').length,
    edges: document.querySelectorAll('.ms-gedge').length,
  }));
  evidence.timings_ms.filter_wikilink = Date.now() - filterStart;
  const backStart = Date.now();
  await relationSelect.selectOption('all');
  await page.waitForFunction(previous => {
    const stats = document.querySelector('.ms-graph-stats')?.innerText ?? '';
    return stats !== previous && stats !== '';
  }, wikilinkInfo.stats, { timeout: 10000 });
  const allAgainInfo = await page.evaluate(() => ({
    stats: document.querySelector('.ms-graph-stats')?.innerText ?? '',
    nodes: document.querySelectorAll('.ms-gnode').length,
    edges: document.querySelectorAll('.ms-gedge').length,
  }));
  evidence.timings_ms.filter_all = Date.now() - backStart;
  record('graph10k_filter_usable',
    wikilinkInfo.nodes <= 240 && wikilinkInfo.edges <= 480 && wikilinkInfo.edges < allAgainInfo.edges
      && allAgainInfo.nodes === 240 && allAgainInfo.edges === graphUi.edges,
    { wikilink: wikilinkInfo, all: allAgainInfo });

  // Search + node selection + node jump timing.
  const searchInput = page.locator('input[aria-label="搜索图谱节点"]');
  const searchStart = Date.now();
  await searchInput.fill('知识节点 0');
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode.ms-match').length > 0 && document.querySelectorAll('.ms-gnode.ms-dim').length > 0, null, { timeout: 10000 });
  const searchInfo = await page.evaluate(() => ({
    match: document.querySelectorAll('.ms-gnode.ms-match').length,
    dim: document.querySelectorAll('.ms-gnode.ms-dim').length,
  }));
  evidence.timings_ms.graph_search = Date.now() - searchStart;
  record('graph10k_search_filters_nodes', searchInfo.match > 0 && searchInfo.dim > 0, searchInfo);
  await searchInput.fill('');

  const node = page.locator('.ms-gnode').first();
  await node.focus();
  const selectStart = Date.now();
  await page.keyboard.press('Space');
  await page.waitForFunction(() => Boolean(document.querySelector('.ms-gnode.selected')) && (document.querySelector('.ms-inspector')?.innerText ?? '').includes('选中节点'), null, { timeout: 20000 });
  evidence.timings_ms.node_select = Date.now() - selectStart;
  const selectedInfo = await page.evaluate(() => ({
    selected: document.querySelector('.ms-gnode.selected .ms-gnode-name')?.textContent ?? '',
    inspector: (document.querySelector('.ms-inspector')?.innerText ?? '').slice(0, 200),
  }));
  record('graph10k_node_select_updates_inspector', selectedInfo.selected.length > 0 && selectedInfo.inspector.includes('选中节点'), selectedInfo);

  const jumpStart = Date.now();
  await node.focus();
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => document.querySelector('.ms-note-view .ms-doc-title')?.textContent.includes('知识节点'), null, { timeout: 30000 });
  evidence.timings_ms.node_jump = Date.now() - jumpStart;
  const jumpedTitle = await page.locator('.ms-note-view .ms-doc-title').innerText();
  record('graph10k_node_jump_opens_note', jumpedTitle.includes('知识节点'), { jumpedTitle });

  // Local graph bounded interaction.
  await page.locator('.ms-tab').filter({ hasText: '知识图谱' }).click();
  await page.waitForSelector('.ms-graph-stage', { timeout: 20000 });
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length === 240, null, { timeout: 30000 });
  const localStart = Date.now();
  await page.locator('.ms-graph-toolbar .ms-segmented button').filter({ hasText: '局部' }).click();
  await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱'), null, { timeout: 30000 });
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length > 0, null, { timeout: 20000 });
  evidence.timings_ms.local_graph = Date.now() - localStart;
  const localInfo = await page.evaluate(() => ({
    stats: document.querySelector('.ms-graph-stats')?.innerText ?? '',
    nodes: document.querySelectorAll('.ms-gnode').length,
    edges: document.querySelectorAll('.ms-gedge').length,
  }));
  record('graph10k_local_graph_bounded', localInfo.nodes > 0 && localInfo.nodes <= 240 && localInfo.edges <= 480 && localInfo.stats.includes('局部图谱'), localInfo);

  // Repeated toggles must not grow DOM unboundedly.
  const domSamples = [];
  for (let index = 0; index < 3; index += 1) {
    await page.locator('.ms-graph-toolbar .ms-segmented button').filter({ hasText: '全局' }).click();
    await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length === 240, null, { timeout: 20000 });
    domSamples.push(await page.evaluate(() => document.querySelectorAll('*').length));
    await page.locator('.ms-graph-toolbar .ms-segmented button').filter({ hasText: '局部' }).click();
    await page.waitForFunction(() => (document.querySelector('.ms-graph-stats')?.innerText ?? '').includes('局部图谱'), null, { timeout: 20000 });
    domSamples.push(await page.evaluate(() => document.querySelectorAll('*').length));
  }
  const globalSamples = [domSamples[0], domSamples[2], domSamples[4]];
  const localSamples = [domSamples[1], domSamples[3], domSamples[5]];
  record('graph10k_dom_bounded_across_toggles',
    domSamples.every(count => count < 6000)
      && new Set(globalSamples).size === 1 && new Set(localSamples).size === 1,
    { domSamples, globalSamples, localSamples });
  await page.locator('.ms-graph-toolbar .ms-segmented button').filter({ hasText: '全局' }).click();
  await page.waitForFunction(() => document.querySelectorAll('.ms-gnode').length === 240, null, { timeout: 20000 });

  // Memory / CPU / responsiveness after large-graph interaction.
  const memoryAfter = await app.evaluate(({ app }) => app.getAppMetrics().map(m => ({
    type: m.type, pid: m.pid, memoryKB: m.memory?.workingSetSize, cpuPercent: m.cpu?.percentCPUUsage,
    idleWakeupsPerSecond: m.cpu?.idleWakeupsPerSecond,
  })));
  const jsHeap = await page.evaluate(() => performance.memory ? ({
    usedJSHeapSize: performance.memory.usedJSHeapSize,
    totalJSHeapSize: performance.memory.totalJSHeapSize,
    jsHeapSizeLimit: performance.memory.jsHeapSizeLimit,
  }) : null);
  evidence.memory = { before_graph: memoryBefore, after_graph: memoryAfter, renderer_js_heap: jsHeap };
  const respStart = Date.now();
  await page.evaluate(() => document.title);
  await chat.evaluate(() => document.querySelector('#new-session')?.textContent || 'ok');
  evidence.timings_ms.ui_responsiveness_after_graph = Date.now() - respStart;
  record('graph10k_desktop_responsive_after_graph', evidence.timings_ms.ui_responsiveness_after_graph < 1500 && evidence.errors.length === 0, {
    responsiveness_ms: evidence.timings_ms.ui_responsiveness_after_graph, errors: evidence.errors,
  });

  // Dataset remains unchanged and indexed after UI reads.
  const statusAfter = JSON.parse(cli(fixture, ['mindspace', 'status', '--vault', preparedVault, '--state', preparedState, '--json']));
  const vaultFilesAfter = (await walkFiles(preparedVault)).length;
  record('graph10k_dataset_unchanged_after_ui',
    statusAfter.index_status === 'ready'
      && statusAfter.spaces?.some(space => space.space_id === scaleReport.space_id && space.node_count === 10000 && space.index_status === 'ready')
      && vaultFilesAfter === evidence.dataset.vault_files,
    { index_status: statusAfter.index_status, spaces: statusAfter.spaces, vaultFilesAfter });

  record('no_renderer_errors', evidence.errors.length === 0, evidence.errors);
  evidence.passed = evidence.checks.every(item => item.passed);
  console.error('[graph-10k] PASS');
} catch (error) {
  evidence.passed = false;
  evidence.failure = { message: error?.message || String(error), stack: error?.stack || '' };
  console.error(`[graph-10k] FAIL: ${error?.message || error}`);
  process.exitCode = 1;
} finally {
  await writeFile(path.join(outDir, 'graph-10k-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  if (app) await app.evaluate(({ app: electronApp }) => electronApp.exit(0)).catch(() => {});
  if (fixture) {
    await sleep(1000);
    for (let attempt = 0; attempt < 8; attempt += 1) {
      await rm(fixture.temporary, { recursive: true, force: true, maxRetries: 3, retryDelay: 200 }).catch(() => {});
      await rm(fixture.workspaceRoot, { recursive: true, force: true, maxRetries: 3, retryDelay: 300 }).catch(() => {});
      if (!(await exists(fixture.temporary)) && !(await exists(fixture.workspaceRoot))) break;
      await sleep(400);
    }
  }
  server.closeAllConnections?.();
  await new Promise(resolve => server.close(resolve));
}