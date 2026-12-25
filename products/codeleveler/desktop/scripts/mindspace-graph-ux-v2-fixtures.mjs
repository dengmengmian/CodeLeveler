// Deterministic isolated MindSpace fixtures for MindSpace Graph UX V2.
// Never touches the user's real Vault, State, Session or profile.
import { spawnSync } from 'node:child_process';
import { mkdtemp, mkdir, writeFile, rm, realpath } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

const CROCKFORD = '0123456789abcdefghjkmnpqrstvwxyz';
const ID_EPOCH = '01j9v2k8m3';
const NOW = '2026-12-25T12:00:00Z';

export const FIXTURE_SIZES = ['20', '20-dense', '200', '1000', '10000'];

const TITLES_20 = [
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

const RELATION_CYCLE = ['supports', 'depends_on', 'related_to', 'contradicts', 'supersedes', 'derived_from', 'belongs_to', 'applies_to'];
const FOLDERS = ['00-Inbox', '01-Projects', '02-Areas', '03-Knowledge', '04-Resources'];
const ALPHABET = CROCKFORD;

function base32(value) {
  let n = Number(value);
  let out = '';
  do {
    out = ALPHABET[n % 32] + out;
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
  if (sizeKey === '20' || sizeKey === '20-dense') return TITLES_20[index] ?? `测试节点 ${index + 1}`;
  if (sizeKey === '200') {
    if (index % 5 === 0) return `Knowledge Node ${String(index + 1).padStart(4, '0')} — long cross-language title with execution evidence`;
    if (index % 7 === 0) return `知识节点 ${String(index + 1).padStart(4, '0')} · 跨簇关系与证据链的长标题说明`;
    return `知识节点 ${String(index + 1).padStart(4, '0')} · 第 ${Math.floor(index / 20) + 1} 簇`;
  }
  if (sizeKey === '1000') {
    if (index % 10 === 0) return `知识节点 ${String(index + 1).padStart(4, '0')} · 第 ${Math.floor(index / 50) + 1} 簇的中文长标题与关系网络`;
    if (index % 10 === 1) return `Knowledge Node ${String(index + 1).padStart(4, '0')} · cluster ${Math.floor(index / 50) + 1} long mixed-language label`;
    return `知识节点 ${String(index + 1).padStart(4, '0')}`;
  }
  return index % 25 === 0 ? `知识节点 ${String(index + 1).padStart(5, '0')} · 第 ${Math.floor(index / 100) + 1} 簇` : `知识节点 ${String(index + 1).padStart(5, '0')}`;
}

function buildTwenty(spaceId, nextId, dense) {
  const count = 20;
  const nodes = [];
  for (let i = 0; i < count; i += 1) {
    const cluster = i < 16 ? Math.floor(i / 4) : 4;
    const folder = i < 16 ? `${FOLDERS[cluster % FOLDERS.length]}/Cluster-0${cluster + 1}` : '04-Resources';
    nodes.push({
      id: nextId('nd'),
      title: TITLES_20[i],
      path: `${folder}/node-${String(i + 1).padStart(2, '0')}.md`,
      relations: [],
      links: [],
      body: '',
    });
  }

  const addLink = (from, to) => {
    if (nodes[from] && nodes[to] && from !== to) nodes[from].links.push(nodes[to].title);
  };
  const addRelation = (from, to, type, { sources = [], duplicate = false } = {}) => {
    if (from === to) return;
    const rel = { id: nextId('rel'), type, target: nodes[to].id, sources };
    if (duplicate) {
      const second = { id: nextId('rel'), type, target: nodes[to].id, sources: sources.length ? [nextId('src')] : [] };
      nodes[from].relations.push(rel, second);
    } else {
      nodes[from].relations.push(rel);
    }
  };
  const relationTypes = ['supports', 'depends_on', 'related_to', 'contradicts', 'supersedes', 'derived_from', 'belongs_to', 'applies_to'];
  for (const start of [0, 4, 8, 12]) {
    addLink(start, start + 1);
    addLink(start + 1, start + 2);
    addLink(start + 2, start + 3);
    addRelation(start, start + 1, relationTypes[start % relationTypes.length], {
      sources: [nextId('src')],
      duplicate: start === 0,
    });
    addRelation(start + 1, start, 'depends_on');
    addRelation(start + 2, start + 1, 'derived_from');
    addRelation(start + 3, start + 2, relationTypes[(start + 3) % relationTypes.length]);
  }
  // Cross-cluster bridges and a few extra semantic relations.
  for (const [from, to, type] of [[3, 4, 'related_to'], [7, 8, 'supports'], [11, 12, 'applies_to'], [15, 0, 'supports'], [2, 9, 'contradicts'], [6, 13, 'related_to'], [10, 1, 'depends_on']]) {
    addLink(from, to);
    addRelation(from, to, type);
  }
  // Same-pair wikilink + MKP relation provenance remains distinguishable.
  addRelation(0, 2, 'supports');
  nodes[0].links.push(nodes[2].title);
  // Self-loop is rejected by projection, dangling relation must show an explicit stub.
  nodes[0].relations.push({ id: nextId('rel'), type: 'supports', target: nodes[0].id, sources: [] });
  const missingId = nextId('nd');
  nodes[1].relations.push({ id: nextId('rel'), type: 'contradicts', target: missingId, sources: [] });
  nodes[2].body += '\n参见 [[不存在的目标笔记]] 与 [[' + nodes[0].title + ']]。';

  if (dense) {
    for (let i = 0; i < 16; i += 1) {
      for (const delta of [2, 3, 5, 7, 9]) {
        const target = (i + delta) % 16;
        if (target === i) continue;
        addRelation(i, target, relationTypes[(i + delta) % relationTypes.length]);
        if (delta === 5 || delta === 9) addLink(i, target);
      }
    }
  }
  return { nodes, missingId };
}

function buildLarge(spaceId, nextId, sizeKey, total) {
  const clusterSize = sizeKey === '200' ? 20 : sizeKey === '1000' ? 50 : 100;
  const clusterCount = ifZero(Math.ceil(total / clusterSize));
  const isolates = sizeKey === '200' ? 5 : sizeKey === '1000' ? 10 : 50;
  const connected = total - isolates;
  const nodes = [];
  for (let i = 0; i < total; i += 1) {
    const cluster = Math.floor(i / clusterSize);
    const folder = i >= connected
      ? '04-Resources'
      : `${FOLDERS[cluster % FOLDERS.length]}/Cluster-${String(cluster + 1).padStart(3, '0')}`;
    nodes.push({
      id: nextId('nd'),
      title: titleFor(sizeKey, i, total),
      path: `${folder}/node-${String(i + 1).padStart(5, '0')}.md`,
      relations: [],
      links: [],
      body: '',
    });
  }
  const link = (from, to) => {
    if (from < 0 || to < 0 || from >= connected || to >= connected || from === to) return;
    nodes[from].links.push(nodes[to].title);
  };
  const rel = (from, to, type, opts = {}) => {
    if (from < 0 || to < 0 || from >= connected || to >= connected || from === to) return;
    const relation = { id: nextId('rel'), type, target: nodes[to].id, sources: opts.sources ?? [] };
    nodes[from].relations.push(relation);
    if (opts.duplicate) {
      nodes[from].relations.push({ id: nextId('rel'), type, target: nodes[to].id, sources: opts.sources ?? [] });
    }
  };
  for (let i = 0; i < connected; i += 1) {
    const clusterStart = Math.floor(i / clusterSize) * clusterSize;
    const clusterEnd = Math.min(connected - 1, clusterStart + clusterSize - 1);
    if (i < clusterEnd) {
      link(i, i + 1);
      rel(i, i + 1, RELATION_CYCLE[i % RELATION_CYCLE.length], i % 53 === 0 ? { duplicate: i === 0 } : {});
    }
    if (i + 3 <= clusterEnd && i % 2 === 0) link(i, i + 3);
    if (i === clusterStart + 10 && clusterEnd >= clusterStart + 12) rel(i, i + 2, 'contradicts');
  }
  for (let cluster = 0; cluster + 1 < clusterCount; cluster += 1) {
    const end = Math.min(connected - 1, (cluster + 1) * clusterSize - 1);
    const nextStart = (cluster + 1) * clusterSize;
    link(end, nextStart);
    rel(end, nextStart, 'related_to');
  }
  if (sizeKey !== '10000') {
    nodes[1].relations.push({ id: nextId('rel'), type: 'contradicts', target: nextId('nd'), sources: [] });
    nodes[0].body += '\n关联 [[不存在的目标笔记]]。'; // unresolved ref helper (folder-local resolution may leave other links unresolved if duplicate titles)
  }
  return { nodes };
}

function ifZero(value) {
  return value > 0 ? value : 1;
}

// Avoid duplicate titles breaking wikilink resolution: titles are unique in
// all generated sets, so every body link below resolves to one node.
function linkBody(node) {
  const lines = [];
  if (node.links?.length) lines.push(`关联：${node.links.map(title => `[[${title}]]`).join('、')}。`);
  if (node.body) lines.push(node.body.trim());
  if (!lines.length) lines.push('独立测试笔记，用于验证知识图谱布局、筛选与性能。');
  return lines.join('\n\n');
}

export async function createGraphFixture({ binary, rootDir = null, size = '20', providerPort = 9, spaceName = null }) {
  if (!FIXTURE_SIZES.includes(size)) throw new Error(`unsupported fixture size: ${size}`);
  const temporary = await mkdtemp(rootDir ? path.join(rootDir, 'fixture-home-') : path.join(os.homedir(), '.leveler-graph-ux-v2-'));
  const workspaceRoot = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-graph-ux-v2-work-')));
  const home = path.join(temporary, 'home');
  const workspace = path.join(workspaceRoot, 'workspace');
  const vault = path.join(home, 'mindspace', 'vault');
  const state = path.join(home, 'mindspace', 'state');
  const profile = path.join(temporary, 'profile');
  await mkdir(home, { recursive: true });
  await mkdir(workspace, { recursive: true });
  await writeFile(path.join(workspace, 'README.md'), '# Graph UX V2 fixture workspace\n');
  spawnSync('git', ['init', '-q'], { cwd: workspace });
  spawnSync('git', ['add', '.']);
  spawnSync('git', ['-c', 'user.email=fixture@example.test', '-c', 'user.name=Fixture', 'commit', '-qm', 'seed'], { cwd: workspace });

  const env = { ...process.env, LEVELER_HOME: home };
  const init = spawnSync(binary, ['mindspace', 'init', '--vault', vault, '--state', state, '--name', spaceName || `Graph UX V2 ${size}`, '--json'], { env, encoding: 'utf8', timeout: 60000 });
  if (init.status !== 0) throw new Error(`mindspace init failed: ${init.stdout}\n${init.stderr}`);
  const spaceId = JSON.parse(init.stdout).space_id;
  await rm(path.join(vault, 'Home.md'), { force: true });

  const nextId = makeIdFactory();
  const totalNodes = size === '20' || size === '20-dense' ? 20 : Number(size);
  const built = size === '20' || size === '20-dense'
    ? buildTwenty(spaceId, nextId, size === '20-dense')
    : buildLarge(spaceId, nextId, size, totalNodes);
  const nodes = built.nodes;
  const dirs = new Set();
  for (const node of nodes) dirs.add(path.dirname(node.path));
  for (const dir of dirs) await mkdir(path.join(vault, dir), { recursive: true });
  for (const node of nodes) {
    const content = noteContent({
      spaceId,
      nodeId: node.id,
      title: node.title,
      relations: node.relations,
      body: linkBody(node),
    });
    await writeFile(path.join(vault, node.path), content);
  }
  const reconcile = spawnSync(binary, ['mindspace', 'reconcile', '--vault', vault, '--state', state, '--json'], { env, encoding: 'utf8', timeout: 300000, maxBuffer: 64 * 1024 * 1024 });
  if (reconcile.status !== 0) throw new Error(`reconcile failed (${reconcile.status}): ${reconcile.stderr}`);

  const config = `lang = "zh"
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
  await writeFile(path.join(home, 'config.toml'), config, { mode: 0o600 });
  return {
    size, spaceId, temporary, workspaceRoot, home, workspace, vault, state, profile, env: { ...env, LEVELER_BINARY: binary },
    nodes, missingId: built.missingId ?? null,
  };
}