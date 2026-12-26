// Persistent isolated MindSpace fixtures for Graph UX V2.1 baseline/after
// comparisons. Fixtures are created once under a caller-owned directory and
// reused across V2 and V2.1 runs so both versions see identical graph data.
// Never touches the user's real Vault, State, Session or profile.
import { spawnSync } from 'node:child_process';
import { cp, mkdir, mkdtemp, readFile, rm, writeFile, realpath } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

const CROCKFORD = '0123456789abcdefghjkmnpqrstvwxyz';
const ID_EPOCH = '01j9v2k8m3';
const NOW = '2026-12-25T12:00:00Z';
const RELATION_CYCLE = ['supports', 'depends_on', 'related_to', 'contradicts', 'supersedes', 'derived_from', 'belongs_to', 'applies_to'];
const FOLDERS = ['00-Inbox', '01-Projects', '02-Areas', '03-Knowledge', '04-Resources'];

export const BENCH_SIZES = ['20', '20-dense', '200', '300', '1000', '10000', 'hub-heavy', 'sparse', 'multi-cluster', 'mixed', 'real'];

function base32(value) {
  let n = Number(value);
  let out = '';
  do {
    out = CROCKFORD[n % 32] + out;
    n = Math.floor(n / 32);
  } while (n > 0);
  return out.padStart(16, '0');
}
function makeIdFactory() {
  const counters = new Map();
  return prefix => {
    const next = counters.get(prefix) ?? 0;
    counters.set(prefix, next + 1);
    return `${prefix}_${ID_EPOCH}${base32(next)}`;
  };
}
function relYaml(relations) {
  if (!relations.length) return '';
  let out = 'mkp_relations:\n';
  for (const rel of relations) {
    out += `- id: ${rel.id}\n  type: ${rel.type}\n  target: ${rel.target}\n  status: active\n`;
    if (rel.sources?.length) {
      out += '  sources:\n';
      for (const source of rel.sources) out += `  - ${source}\n`;
    }
  }
  return out;
}
function noteContent({ spaceId, nodeId, title, relations = [], body = '', tags = [] }) {
  let fm = '---\n';
  fm += 'mkp_version: 1\n';
  fm += `mkp_space: ${spaceId}\n`;
  fm += `mkp_node: ${nodeId}\n`;
  fm += 'mkp_type: note\n';
  fm += `mkp_title: ${JSON.stringify(title)}\n`;
  fm += 'mkp_status: active\n';
  fm += `mkp_created: ${NOW}\n`;
  fm += `mkp_updated: ${NOW}\n`;
  if (tags.length) {
    fm += 'mkp_tags:\n';
    for (const tag of tags) fm += `- ${JSON.stringify(tag)}\n`;
  }
  fm += relYaml(relations);
  fm += '---\n';
  return `${fm}# ${title}\n\n${body}\n`;
}
function titleFor(sizeKey, index, total) {
  if (sizeKey === '20' || sizeKey === '20-dense') {
    const titles = [
      'CodeLeveler 运行时架构与执行链路全景说明',
      'Agent Loop Reliability: idempotent tool execution and recovery boundaries',
      'MindSpace 知识图谱交互设计原则',
      '向量检索与 RRF 融合排序的工程边界',
      '权限准入、审批完整性与资源边界',
      'Secret Broker 凭据交接与脱敏显示策略',
      'Sandbox 执行隔离与系统级写入约束',
      '审计日志、证据等级与可验证关闭标准',
      'Graphite Design System 浅深主题语义规范',
      '知识空间编辑器与多标签草稿一致性体验',
      '文件树导航、搜索空状态与窄窗口适配',
      '会话、任务、上下文与记忆连续性设计',
      '孤立节点：长期归档的个人读书记录',
      '孤立节点：周末徒步路线与装备清单',
      '孤立节点：Isolated Note — archival research memo with a very long English title',
      '孤立节点：临时想法收集箱',
      '数据迁移、备份恢复与回滚预检',
      '定时任务与无人值守授权的边界说明',
      '多模态图片输入的持久化与重放契约',
      'Computer Use 权限模型与用户直接执行',
    ];
    return titles[index] ?? `测试节点 ${index + 1}`;
  }
  if (sizeKey === '200' || sizeKey === '300') {
    if (index % 5 === 0) return `Knowledge Node ${String(index + 1).padStart(4, '0')} — long cross-language title with execution evidence`;
    if (index % 7 === 0) return `知识节点 ${String(index + 1).padStart(4, '0')} · 跨簇关系与证据链的长标题说明`;
    return `知识节点 ${String(index + 1).padStart(4, '0')} · 第 ${Math.floor(index / 20) + 1} 簇`;
  }
  if (sizeKey === 'real') return `真实节点 ${String(index + 1).padStart(4, '0')}`;
  if (index % 10 === 0) return `知识节点 ${String(index + 1).padStart(4, '0')} · 第 ${Math.floor(index / 50) + 1} 簇的中文长标题与关系网络`;
  if (index % 10 === 1) return `Knowledge Node ${String(index + 1).padStart(4, '0')} · cluster ${Math.floor(index / 50) + 1} long mixed-language label`;
  return `知识节点 ${String(index + 1).padStart(4, '0')}`;
}
function linkBody(node) {
  const lines = [];
  if (node.links?.length) lines.push(`关联：${node.links.map(title => `[[${title}]]`).join('、')}。`);
  if (node.body) lines.push(node.body.trim());
  if (!lines.length) lines.push('独立测试笔记，用于验证知识图谱布局、筛选与性能。');
  return lines.join('\n\n');
}

function buildTwenty(spaceId, nextId, dense) {
  const count = 20;
  const nodes = [];
  for (let i = 0; i < count; i += 1) {
    const cluster = i < 16 ? Math.floor(i / 4) : 4;
    const folder = i < 16 ? `${FOLDERS[cluster % FOLDERS.length]}/Cluster-0${cluster + 1}` : '04-Resources';
    nodes.push({ id: nextId('nd'), title: titleFor('20', i, count), path: `${folder}/node-${String(i + 1).padStart(2, '0')}.md`, relations: [], links: [], body: '' });
  }
  const addLink = (from, to) => { if (nodes[from] && nodes[to] && from !== to) nodes[from].links.push(nodes[to].title); };
  const addRelation = (from, to, type, { sources = [], duplicate = false } = {}) => {
    if (from === to) return;
    const rel = { id: nextId('rel'), type, target: nodes[to].id, sources };
    if (duplicate) nodes[from].relations.push(rel, { id: nextId('rel'), type, target: nodes[to].id, sources: sources.length ? [nextId('src')] : [] });
    else nodes[from].relations.push(rel);
  };
  for (const start of [0, 4, 8, 12]) {
    addLink(start, start + 1); addLink(start + 1, start + 2); addLink(start + 2, start + 3);
    addRelation(start, start + 1, RELATION_CYCLE[start % RELATION_CYCLE.length], { sources: [nextId('src')], duplicate: start === 0 });
    addRelation(start + 1, start, 'depends_on');
    addRelation(start + 2, start + 1, 'derived_from');
    addRelation(start + 3, start + 2, RELATION_CYCLE[(start + 3) % RELATION_CYCLE.length]);
  }
  for (const [from, to, type] of [[3, 4, 'related_to'], [7, 8, 'supports'], [11, 12, 'applies_to'], [15, 0, 'supports'], [2, 9, 'contradicts'], [6, 13, 'related_to'], [10, 1, 'depends_on']]) {
    addLink(from, to); addRelation(from, to, type);
  }
  addRelation(0, 2, 'supports'); nodes[0].links.push(nodes[2].title);
  nodes[0].relations.push({ id: nextId('rel'), type: 'supports', target: nodes[0].id, sources: [] });
  const missingId = nextId('nd');
  nodes[1].relations.push({ id: nextId('rel'), type: 'contradicts', target: missingId, sources: [] });
  nodes[2].body += `\n参见 [[不存在的目标笔记]] 与 [[${nodes[0].title}]]。`;
  if (dense) {
    for (let i = 0; i < 16; i += 1) {
      for (const delta of [2, 3, 5, 7, 9]) {
        const target = (i + delta) % 16;
        if (target === i) continue;
        addRelation(i, target, RELATION_CYCLE[(i + delta) % RELATION_CYCLE.length]);
        if (delta === 5 || delta === 9) addLink(i, target);
      }
    }
  }
  return { nodes, missingId };
}

function buildChainClusters(nextId, total, { clusterSize, isolates, prepare = null }) {
  const clusterCount = Math.max(1, Math.ceil(total / clusterSize));
  const connected = total - isolates;
  const nodes = [];
  for (let i = 0; i < total; i += 1) {
    const cluster = Math.floor(i / clusterSize);
    const folder = i >= connected ? '04-Resources' : `${FOLDERS[cluster % FOLDERS.length]}/Cluster-${String(cluster + 1).padStart(3, '0')}`;
    nodes.push({ id: nextId('nd'), title: titleFor('1000', i, total), path: `${folder}/node-${String(i + 1).padStart(5, '0')}.md`, relations: [], links: [], body: '' });
  }
  const link = (from, to) => { if (from >= 0 && to >= 0 && from < connected && to < connected && from !== to) nodes[from].links.push(nodes[to].title); };
  const rel = (from, to, type, opts = {}) => {
    if (from < 0 || to < 0 || from >= connected || to >= connected || from === to) return;
    const relation = { id: nextId('rel'), type, target: nodes[to].id, sources: opts.sources ?? [] };
    nodes[from].relations.push(relation);
    if (opts.duplicate) nodes[from].relations.push({ id: nextId('rel'), type, target: nodes[to].id, sources: opts.sources ?? [] });
  };
  for (let i = 0; i < connected; i += 1) {
    const clusterStart = Math.floor(i / clusterSize) * clusterSize;
    const clusterEnd = Math.min(connected - 1, clusterStart + clusterSize - 1);
    if (i < clusterEnd) { link(i, i + 1); rel(i, i + 1, RELATION_CYCLE[i % RELATION_CYCLE.length], i % 53 === 0 ? { duplicate: i === 0 } : {}); }
    if (i + 3 <= clusterEnd && i % 2 === 0) link(i, i + 3);
    if (i === clusterStart + 10 && clusterEnd >= clusterStart + 12) rel(i, i + 2, 'contradicts');
  }
  for (let cluster = 0; cluster + 1 < clusterCount; cluster += 1) {
    const end = Math.min(connected - 1, (cluster + 1) * clusterSize - 1);
    const nextStart = (cluster + 1) * clusterSize;
    link(end, nextStart); rel(end, nextStart, 'related_to');
  }
  if (prepare) prepare({ nodes, connected, link, rel, clusterSize, clusterCount });
  else if (clustersBig(total)) {
    nodes[1].relations.push({ id: nextId('rel'), type: 'contradicts', target: nextId('nd'), sources: [] });
    nodes[0].body += '\n关联 [[不存在的目标笔记]]。';
  }
  return { nodes };
}
function clustersBig(total) { return total >= 1000; }

function buildLarge(nextId, sizeKey, total) {
  if (sizeKey === 'mixed') {
    // Unequal stars, shared leaves, loose pairs and isolated notes. No layout hints.
    const nodes = Array.from({ length: 280 }, (_, i) => ({
      id: nextId('nd'), title: i === 0 ? '音标学习' : `学习笔记 ${i}`,
      path: `03-Knowledge/practice-${i}.md`, relations: [], links: [], body: '',
    }));
    const link = (from, to) => nodes[from].links.push(nodes[to].title);
    let start = 0;
    const centers = [];
    for (const leaves of [49, 21, 17, 14, 12, 10, 10, 9, 7, 6, 6, 5]) {
      centers.push(start);
      for (let i = 1; i <= leaves; i += 1) {
        link(start + i, start);
        if (i > 2 && i % 3 === 0) link(start + i, start + 1);
        if (i > 2 && leaves < 20 && i % 2 === 0) link(start + i, start + 2);
      }
      start += leaves + 1;
    }
    for (const [a, b] of [[0, 1], [1, 2], [1, 3], [3, 4], [4, 5], [6, 7], [9, 8]]) {
      link(centers[a], centers[b]);
      link(centers[b] + 1, centers[a] + 1);
    }
    for (let i = 0; i < 12; i += 1) link(start + i * 2, start + i * 2 + 1);
    return { nodes };
  }
  if (sizeKey === 'sparse') {
    // 10 small 5-node chains among 950 isolated notes.
    const nodes = [];
    for (let i = 0; i < total; i += 1) {
      const group = i < 50 ? Math.floor(i / 5) : -1;
      nodes.push({
        id: nextId('nd'),
        title: `稀疏节点 ${String(i + 1).padStart(5, '0')}`,
        path: group >= 0 ? `${FOLDERS[group % FOLDERS.length]}/Sparse-${String(group + 1).padStart(2, '0')}/node-${String(i + 1).padStart(5, '0')}.md` : `04-Resources/Isolated/node-${String(i + 1).padStart(5, '0')}.md`,
        relations: [], links: [], body: '',
      });
    }
    for (let i = 0; i < 50; i += 1) {
      if (i % 5 < 4) {
        nodes[i].links.push(nodes[i + 1].title);
        nodes[i].relations.push({ id: nextId('rel'), type: RELATION_CYCLE[i % RELATION_CYCLE.length], target: nodes[i + 1].id, sources: [] });
      }
    }
    return { nodes };
  }
  if (sizeKey === 'hub-heavy') {
    // Four super hubs each joined to 150 leaves; leaves form local chains.
    const nodes = [];
    const hubs = 4;
    const leavesPerHub = 150;
    const totalLeaves = hubs * leavesPerHub;
    for (let i = 0; i < total; i += 1) {
      nodes.push({
        id: nextId('nd'),
        title: i < hubs ? `超级中心 Hub ${i + 1} · 核心知识索引` : `中心外围节点 ${String(i - hubs + 1).padStart(4, '0')}`,
        path: i < hubs ? `05-Navigation/Hub-${i + 1}.md` : `${FOLDERS[(i + Math.floor((i - hubs) / leavesPerHub)) % FOLDERS.length]}/Hub-${Math.floor((i - hubs) / leavesPerHub) + 1}/leaf-${String(i).padStart(4, '0')}.md`,
        relations: [], links: [], body: '',
      });
    }
    for (let h = 0; h < hubs; h += 1) {
      for (let k = 0; k < leavesPerHub; k += 1) {
        const leaf = hubs + h * leavesPerHub + k;
        if (leaf >= total) break;
        nodes[h].links.push(nodes[leaf].title);
        nodes[h].relations.push({ id: nextId('rel'), type: k % 7 === 0 ? 'supports' : 'related_to', target: nodes[leaf].id, sources: [] });
        if (k > 0 && k % 10 !== 0) nodes[leaf].links.push(nodes[leaf - 1].title);
      }
    }
    // A dense web among the four hubs keeps hub-heavy topology connected.
    for (let h = 0; h < hubs; h += 1) for (let k = 0; k < hubs; k += 1) if (h !== k) nodes[h].relations.push({ id: nextId('rel'), type: 'depends_on', target: nodes[k].id, sources: [] });
    return { nodes };
  }
  if (sizeKey === 'multi-cluster') {
    // Twelve 83-node clusters with internal lattices and sparse bridges.
    const clusterCount = 12;
    const clusterSize = 83;
    const isolates = 4;
    const connected = total - isolates;
    const nodes = [];
    for (let i = 0; i < total; i += 1) {
      const cluster = Math.min(clusterCount - 1, Math.floor(i / clusterSize));
      nodes.push({
        id: nextId('nd'),
        title: i >= connected ? `孤立节点 ${String(i + 1).padStart(4, '0')}` : `群落 ${String(cluster + 1).padStart(2, '0')} · 节点 ${String((i % clusterSize) + 1).padStart(3, '0')}`,
        path: i >= connected ? `04-Resources/Isolated/iso-${String(i + 1).padStart(4, '0')}.md` : `${FOLDERS[cluster % FOLDERS.length]}/Community-${String(cluster + 1).padStart(2, '0')}/node-${String(i + 1).padStart(4, '0')}.md`,
        relations: [], links: [], body: '',
      });
    }
    const link = (a, b) => { if (a < 0 || b < 0 || a >= connected || b >= connected || a === b) return; nodes[a].links.push(nodes[b].title); };
    const rel = (a, b, t) => { if (a < 0 || b < 0 || a >= connected || b >= connected || a === b) return; nodes[a].relations.push({ id: nextId('rel'), type: t, target: nodes[b].id, sources: [] }); };
    for (let c = 0; c < clusterCount; c += 1) {
      const start = c * clusterSize;
      const end = Math.min(connected - 1, start + clusterSize - 1);
      for (let i = start; i < end; i += 1) {
        link(i, i + 1); rel(i, i + 1, RELATION_CYCLE[i % RELATION_CYCLE.length]);
        if (i + 4 <= end && i % 3 === 0) link(i, i + 4);
        if (i + 9 <= end && i % 5 === 0) rel(i, i + 9, 'supports');
      }
    }
    for (let c = 0; c + 1 < clusterCount; c += 1) {
      const a = c * clusterSize + 5;
      const b = (c + 1) * clusterSize + 7;
      if (a < connected && b < connected) { link(a, b); rel(a, b, 'related_to'); }
    }
    return { nodes };
  }
  const clusterSize = (sizeKey === '200' || sizeKey === '300') ? 20 : sizeKey === '1000' ? 50 : 100;
  const isolates = sizeKey === '200' ? 5 : sizeKey === '1000' ? 10 : 50;
  return buildChainClusters(nextId, total, { clusterSize, isolates });
}

async function waitConfig(home, overrides) {
  let config = await readFile(path.join(home, 'config.toml'), 'utf8');
  if (overrides?.providerPort) {
    config = config.replace(/base_url = "http:\/\/127\.0\.0\.1:\d+"/, `base_url = "http://127.0.0.1:${overrides.providerPort}"`);
  }
  if (overrides?.vault) config = config.replace(/^vault_path = .*$/m, `vault_path = ${JSON.stringify(overrides.vault)}`);
  if (overrides?.state) config = config.replace(/^state_path = .*$/m, `state_path = ${JSON.stringify(overrides.state)}`);
  if (overrides?.spaceId) config = config.replace(/^space_id = .*$/m, `space_id = "${overrides.spaceId}"`);
  await writeFile(path.join(home, 'config.toml'), config, { mode: 0o600 });
}

function baseConfig(providerPort, vault, state, spaceId) {
  return `lang = "zh"
default_model = "fixture/fixture-vision"

[providers.fixture]
protocol = "openai_chat"
base_url = "http://127.0.0.1:${providerPort}"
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
vault_path = ${JSON.stringify(vault)}
state_path = ${JSON.stringify(state)}
space_id = "${spaceId}"
auto_capture = false
auto_dream = false
dream_min_pending = 1
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
`;
}

function cli(binary, args, env = {}) {
  const out = spawnSync(binary, args, { env: { ...process.env, ...env }, encoding: 'utf8', timeout: 300000, maxBuffer: 128 * 1024 * 1024 });
  if (out.status !== 0) throw new Error(`leveler ${args.join(' ')} failed (${out.status}): ${out.stderr}`);
  return out.stdout;
}
async function initGitWorkspace(workspace) {
  await mkdir(workspace, { recursive: true });
  await writeFile(path.join(workspace, 'README.md'), '# Graph UX V2.1 fixture workspace\n');
  spawnSync('git', ['init', '-q'], { cwd: workspace });
  spawnSync('git', ['add', '.'], { cwd: workspace });
  spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });
}

/** Create or reopen a fixture directory that stays byte-identical across runs. */
export async function ensureFixture({ binary, rootDir, size, providerPort = 9, realHome = process.env.LEVELER_REAL_VAULT_HOME || '/tmp/mindspace-v21-real/home', force = false }) {
  if (!BENCH_SIZES.includes(size)) throw new Error(`unsupported fixture size: ${size}`);
  const dir = path.join(rootDir, size);
  const manifestPath = path.join(dir, 'manifest.json');
  try {
    if (!force) {
      const manifest = JSON.parse(await readFile(manifestPath, 'utf8'));
      if (manifest.version === 1 && manifest.size === size) {
        await waitConfig(manifest.home, { providerPort });
        await rm(manifest.profile, { recursive: true, force: true });
        await mkdir(manifest.profile, { recursive: true });
        const vault = manifest.vault;
        return { ...manifest, env: { ...process.env, LEVELER_HOME: manifest.home, LEVELER_BINARY: binary }, vault, state: manifest.state, workspace: manifest.workspace, profile: manifest.profile, home: manifest.home, providerPort };
      }
    }
  } catch { /* create below */ }
  await rm(dir, { recursive: true, force: true });
  await mkdir(dir, { recursive: true });
  const realDir = await realpath(dir);
  const home = path.join(realDir, 'home');
  const workspace = path.join(realDir, 'workspace');
  const profile = path.join(realDir, 'profile');
  const env = { ...process.env, LEVELER_HOME: home };
  await mkdir(home, { recursive: true });
  await mkdir(profile, { recursive: true });
  await initGitWorkspace(workspace);
  let vault; let state; let spaceId; let nodes; let missingId = null; let source = null;
  if (size === 'real') {
    source = realHome;
    vault = path.join(home, 'vault');
    state = path.join(home, 'state');
    await mkdir(state, { recursive: true });
    await cp(path.join(source, 'mindspace', 'vault'), vault, { recursive: true });
    // The copied vault carries the source Space binding marker; the isolated
    // config binds this copy's own path, so drop the stale marker in the copy.
    await rm(path.join(vault, '.mindspace'), { recursive: true, force: true });
    for (const item of ['state.sqlite', 'index.sqlite', 'capture']) {
      await cp(path.join(source, 'mindspace', item), path.join(state, item), { recursive: true }).catch(() => {});
    }
    const configSrc = await readFile(path.join(source, 'config.toml'), 'utf8');
    spaceId = /^space_id = "([^"]+)"/m.exec(configSrc)?.[1] ?? '';
    if (!spaceId) throw new Error('real vault config has no space_id');
    // Rebind the copied state DB to the isolated vault path so the original
    // binding (still present on disk) cannot be conflicted or touched.
    const quote = text => `'${String(text).replaceAll("'", "''")}'`;
    const updated = spawnSync('sqlite3', [path.join(state, 'state.sqlite'),
      `UPDATE spaces SET vault_path=${quote(vault)} WHERE space_id=${quote(spaceId)};`], { encoding: 'utf8' });
    if (updated.status !== 0) throw new Error(`rebind isolated space failed: ${updated.stderr}`);
  } else {
    vault = path.join(home, 'mindspace', 'vault');
    state = path.join(home, 'mindspace', 'state');
    const init = cli(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', `Graph UX V2.1 ${size}`, '--json'], env);
    spaceId = JSON.parse(init).space_id;
    await rm(path.join(vault, 'Home.md'), { force: true });
    const nextId = makeIdFactory();
    const total = Number.isFinite(Number(size)) ? Number(size) : 1000;
    let built;
    if (size === '20' || size === '20-dense') built = buildTwenty(spaceId, nextId, size === '20-dense');
    else built = buildLarge(nextId, size, total);
    nodes = built.nodes;
    missingId = built.missingId ?? null;
    const dirs = new Set(nodes.map(node => path.dirname(node.path)));
    for (const d of dirs) await mkdir(path.join(vault, d), { recursive: true });
    for (const node of nodes) {
      await writeFile(path.join(vault, node.path), noteContent({ spaceId, nodeId: node.id, title: node.title, relations: node.relations, body: linkBody(node) }));
    }
    cli(binary, ['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json'], env);
  }
  await writeFile(path.join(home, 'config.toml'), baseConfig(providerPort, vault, state, spaceId), { mode: 0o600 });
  if (!nodes) {
    const listed = JSON.parse(cli(binary, ['mindspace', 'nodes', 'list', '--vault', vault, '--state', state, '--json'], env));
    const arr = Array.isArray(listed) ? listed : (listed.items ?? listed.nodes ?? []);
    nodes = arr.map(node => ({ id: node.node_id, title: node.title, path: node.path }));
  }
  const manifest = {
    version: 1, size, created_at: new Date().toISOString(), spaceId, home, workspace, vault, state, profile,
    realSource: size === 'real' ? source : null, missingId,
    nodes: nodes.map(node => ({ id: node.id ?? node.node_id, title: node.title, path: node.path })),
  };
  await writeFile(manifestPath, JSON.stringify(manifest));
  return { ...manifest, env: { ...env, LEVELER_BINARY: binary }, providerPort };
}

/** Re-point a reused fixture at a fresh provider port and profile. */
export async function prepareFixture(fixture, { binary, providerPort }) {
  await waitConfig(fixture.home, { providerPort });
  await rm(fixture.profile, { recursive: true, force: true });
  await mkdir(fixture.profile, { recursive: true });
  return { ...fixture, providerPort, env: { ...process.env, LEVELER_HOME: fixture.home, LEVELER_BINARY: binary }, nodes: fixture.nodes };
}

export function fixtureCli(binary, fixture, args) {
  return cli(binary, args, fixture.env);
}