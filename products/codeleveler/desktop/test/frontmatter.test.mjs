import test from 'node:test';
import assert from 'node:assert/strict';
import {
  FRONTMATTER_VIEW_BODY, FRONTMATTER_VIEW_SOURCE, locateFrontmatter, parseFrontmatter, summarizeFrontmatter,
} from '../src/mindspace/frontmatter.mjs';

const RICH = [
  '---',
  '# 用户注释：保留顺序与引号',
  'mkp_version: 1',
  'mkp_space: sp_01mak2p849z96mg5m1zfcnjbt0',
  'mkp_node: nd_01mak2p88khd58fznr5y018qmp',
  'mkp_type: note',
  'mkp_title: "架构设计"',
  'mkp_status: active',
  'mkp_tags: [architecture, "中文标签"]',
  'author: "张三"',
  "custom-quote: 'single quoted value'",
  'summary: |',
  '  多行摘要第一行',
  '  第二行',
  'unknown_flag: true',
  '---',
  '# 架构设计',
  '',
  '正文。',
].join('\n');

test('frontmatter exports explicit view modes', () => {
  assert.equal(FRONTMATTER_VIEW_BODY, 'body');
  assert.equal(FRONTMATTER_VIEW_SOURCE, 'source');
});

test('parses rich frontmatter without rewriting bytes and separates managed/custom fields', () => {
  const info = parseFrontmatter(RICH);
  assert.equal(info.hasFrontmatter, true);
  assert.equal(info.valid, true);
  assert.equal(info.error, null);
  assert.equal(info.raw + RICH.slice(info.bodyStart), RICH);
  assert.equal(RICH.slice(info.bodyStart), '# 架构设计\n\n正文。');
  assert.equal(info.managed.length, 7);
  assert.equal(info.custom.length, 4);
  assert.deepEqual(info.custom.map(field => field.key), ['author', 'custom-quote', 'summary', 'unknown_flag']);
  assert.equal(info.custom.find(field => field.key === 'author').valuePreview, '张三');
  assert.equal(info.custom.find(field => field.key === 'custom-quote').valuePreview, 'single quoted value');
  assert.equal(info.custom.find(field => field.key === 'summary').kind, 'multiline');
  const summary = summarizeFrontmatter(info);
  assert.equal(summary.valid, true);
  assert.equal(summary.text, 'MindSpace 元数据 7 · 自定义属性 4');
  assert.ok(summary.chips.some(chip => chip.managed && chip.label === '类型' && chip.value === 'note'));
  assert.ok(summary.chips.some(chip => !chip.managed && chip.key === 'author' && chip.value === '张三'));
  assert.ok(summary.chips.some(chip => chip.managed && chip.key === 'mkp_tags' && chip.value.includes('architecture')));
});

test('handles no frontmatter, empty frontmatter and user-only frontmatter', () => {
  const plain = parseFrontmatter('# 标题\n\n正文');
  assert.equal(plain.hasFrontmatter, false);
  assert.equal(plain.bodyStart, 0);
  assert.equal(plain.fields.length, 0);

  const empty = parseFrontmatter('---\n---\n# 标题');
  assert.equal(empty.hasFrontmatter, true);
  assert.equal(empty.valid, true);
  assert.equal(empty.fields.length, 0);
  assert.equal(empty.bodyStart, 8);
  assert.equal('-'.repeat(3) + '\n---\n' + '# 标题', '---\n---\n# 标题');
  assert.equal(empty.raw, '---\n---\n');

  const user = parseFrontmatter('---\ntags: [one, two]\ncustom: value\n---\n正文');
  assert.equal(user.valid, true);
  assert.equal(user.managed.length, 0);
  assert.equal(user.custom.length, 2);
  assert.equal(user.custom[0].valuePreview, 'one、two');
});

test('preserves CRLF offsets exactly for folding and lossless body edits', () => {
  const crlf = '---\r\nmkp_version: 1\r\nmkp_node: nd_x\r\n---\r\n# 标题\r\n\r\n正文\r\n';
  const info = parseFrontmatter(crlf);
  assert.equal(info.hasFrontmatter, true);
  assert.equal(info.valid, true);
  assert.equal(info.raw, '---\r\nmkp_version: 1\r\nmkp_node: nd_x\r\n---\r\n');
  assert.equal(crlf.slice(info.bodyStart), '# 标题\r\n\r\n正文\r\n');
  const located = locateFrontmatter(crlf);
  assert.equal(located.kind, 'present');
  assert.equal(crlf.slice(located.closeLineStart, located.end), '---\r');
});

test('reports unclosed, invalid and non-mapping frontmatter without altering content', () => {
  for (const text of [
    '---\nmkp_version: 1',
    '---',
  ]) {
    const info = parseFrontmatter(text);
    assert.equal(info.valid, false, text);
    assert.equal(info.error, 'unclosed', text);
    assert.ok(info.errorMessage.includes('---'));
    assert.equal(info.bodyStart, text.length);
  }
  const cases = [
    ['---\ntitle: "unterminated\n---\nbody', 'unclosed_quote'],
    ['---\ntags: [a, b\n---\nbody', 'unclosed_flow'],
    ['---\ntitle: [a, b}\n---\nbody', 'bracket_mismatch'],
    ['---\n\tmkp_type: note\n---\nbody', 'tab_indent'],
    ['---\njust text\n---\nbody', 'invalid_line'],
    ['---\nkey: one\nkey: two\n---\nbody', 'duplicate_key'],
  ];
  for (const [text, error] of cases) {
    const info = parseFrontmatter(text);
    assert.equal(info.valid, false, text);
    assert.equal(info.error, error, text);
    assert.equal(info.raw, text.slice(0, info.bodyStart), text);
    const summary = summarizeFrontmatter(info);
    assert.equal(summary.valid, false);
    assert.equal(summary.text, 'Frontmatter 无法解析');
  }
});

test('parses block sequences and mappings without mutating raw YAML', () => {
  const text = '---\nmkp_relations:\n  - id: rel_1\n    type: supports\n    target: nd_2\n    status: active\ncustom:\n  nested: value\n---\nbody';
  const info = parseFrontmatter(text);
  assert.equal(info.valid, true);
  assert.equal(info.managed[0].kind, 'sequence');
  assert.equal(info.managed[0].count, 1);
  assert.equal(info.custom[0].kind, 'mapping');
  assert.equal(info.raw + text.slice(info.bodyStart), text);
});

import { updateFrontmatterField, updateTitle, getTitle, readingParts, displayValue } from '../src/mindspace/frontmatter.mjs';

test('accepts serde_yaml zero-indent block sequences with nested sources', () => {
  const text = [
    '---',
    'mkp_version: 1',
    'mkp_space: sp_x',
    'mkp_node: nd_x',
    'mkp_type: note',
    'mkp_title: 关系笔记',
    'mkp_status: active',
    'mkp_relations:',
    '- id: rel_01',
    '  type: supports',
    '  target: nd_target',
    '  status: active',
    '  sources:',
    '  - src_01',
    '- id: rel_02',
    '  type: depends_on',
    '  target: nd_other',
    '  status: active',
    'author: 张三',
    '# trailing comment',
    'custom_list:',
    '- one',
    '- two',
    '---',
    '# 关系笔记',
    '',
    '正文',
  ].join('\n');
  const info = parseFrontmatter(text);
  assert.equal(info.valid, true);
  assert.equal(info.error, null);
  assert.deepEqual(info.managed.map(field => field.key), ['mkp_version', 'mkp_space', 'mkp_node', 'mkp_type', 'mkp_title', 'mkp_status', 'mkp_relations']);
  const relations = info.fields.find(field => field.key === 'mkp_relations');
  assert.equal(relations.kind, 'sequence');
  assert.equal(relations.count, 2);
  assert.equal(relations.nested, true);
  assert.deepEqual(info.yamlFields.mkp_relations[0].sources, ['src_01']);
  assert.equal(info.custom.map(field => field.key).join(','), 'author,custom_list');
  assert.equal(info.fields.find(field => field.key === 'author').valuePreview, '张三');
  assert.equal(summarizeFrontmatter(info).valid, true);
  assert.equal(getTitle(text), '关系笔记');
  const parts = readingParts(text);
  assert.equal(parts.body, '\n正文');
});

test('custom scalar and flow-array edits replace only the target span and preserve CRLF/comments', () => {
  const text = '---\r\n# comment\r\nmkp_version: 1\r\nmkp_node: nd_x\r\nauthor: "old" # keep\r\ntags: [a, b]\r\nnested:\r\n- x\r\n---\r\n# Title\r\n\r\nBody\r\n';
  const next = updateFrontmatterField(text, 'author', '新作者');
  const expected = text.replace('author: "old" # keep', 'author: "新作者" # keep');
  assert.equal(next, expected);
  assert.equal(next.includes('\r\n'), true);
  const tags = updateFrontmatterField(next, 'tags', ['c', '中文']);
  assert.equal(tags.includes('tags: [c, 中文]\r\n'), true);
  assert.equal(parseFrontmatter(tags).fields.find(field => field.key === 'tags').valuePreview, 'c、中文');
  assert.throws(() => updateFrontmatterField('---\nmkp_title: Old\n---\n# Old\n', 'mkp_title', 'x'), /只读/);
  assert.throws(() => updateFrontmatterField(text, 'nested', 'x'), /完整源码/);
  assert.throws(() => updateFrontmatterField(text, 'missing', 'x'), /不存在/);
});

test('title editing keeps H1 and managed mkp_title in sync without touching other bytes', () => {
  const text = '---\r\nmkp_version: 1\r\nmkp_title: "旧标题" # managed\r\nauthor: 张三\r\n---\r\n# 旧标题\r\n\r\n正文\r\n';
  const next = updateTitle(text, '新标题');
  assert.equal(next, '---\r\nmkp_version: 1\r\nmkp_title: "新标题" # managed\r\nauthor: 张三\r\n---\r\n# 新标题\r\n\r\n正文\r\n');
  assert.equal(getTitle(next), '新标题');
  assert.throws(() => updateTitle(text, '   '), /不能为空/);
  const noH1 = updateTitle('# missing?', 'x');
  assert.equal(noH1, '# x');
  const plain = updateTitle('正文只有一段', '新增标题');
  assert.equal(plain, '# 新增标题\n\n正文只有一段');
});

test('invalid YAML never leaks parsed fields and fails closed', () => {
  const bad = '---\nmkp_title: "unterminated\nauthor: x\n---\n# T\n';
  const info = parseFrontmatter(bad);
  assert.equal(info.valid, false);
  assert.equal(info.fields.every(field => field.editable === false), true);
  assert.equal(summarizeFrontmatter(info).text, 'Frontmatter 无法解析');
  assert.throws(() => updateTitle(bad, 'New'), /无法解析/);
});
