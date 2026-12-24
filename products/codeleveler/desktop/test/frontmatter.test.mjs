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
