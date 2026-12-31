import test from 'node:test';
import assert from 'node:assert/strict';
import {
  isHiddenManagedField, updateFrontmatterField, updateFrontmatterList, updateTitle, parseFrontmatter,
  managedFrontmatterLineNumbers, managedMetadataSignature, sameManagedMetadata, sanitizeProposalDiffLines, withoutManagedMetadataLines,
} from '../src/mindspace/frontmatter.mjs';
import {
  describeActionFailure, describeActionResult, describeSaveFailure, describeSetupFailure,
  describeTransportFailure, initializationStateCopy, isUserSafeErrorCode, noteSaveUiState,
} from '../src/mindspace/errors.mjs';
import { sanitizePersisted, createTab, tabKeyFor } from '../src/mindspace/store.mjs';

const NOTE = [
  '---',
  'mkp_version: 1',
  'mkp_space: sp_0123456789abcdefghjkmnpqrs',
  'mkp_node: nd_0123456789abcdefghjkmnpqrs',
  'mkp_type: note',
  'mkp_title: "旧标题"',
  'mkp_status: active',
  'mkp_created: 2026-12-25T00:00:00Z',
  'mkp_updated: 2026-12-25T00:00:00Z',
  'mkp_relations:',
  '- id: rel_0123456789abcdefghjkmnpqrs',
  '  type: supports',
  '  target: nd_0123456789abcdefghjkmnpqrt',
  '  status: active',
  '  sources:',
  '  - src_0123456789abcdefghjkmnpqrs',
  'author: "张三"',
  'tags: [architecture, "中文标签"]',
  'summary: |',
  '  多行摘要',
  '  第二行',
  'nested:',
  '  inner: value',
  '---',
  '# 旧标题',
  '',
  '正文里提到 mkp_title 和 mkp_node 是合法正文，不应被删除。',
].join('\n');

test('all mkp_* system fields are hidden while user fields remain visible', () => {
  for (const key of ['mkp_version', 'mkp_space', 'mkp_node', 'mkp_type', 'mkp_title', 'mkp_status', 'mkp_created', 'mkp_updated', 'mkp_relations', 'mkp_tags']) {
    assert.equal(isHiddenManagedField(key), true, key);
  }
  assert.equal(isHiddenManagedField('author'), false);
  assert.equal(isHiddenManagedField('tags'), false);
  const info = parseFrontmatter(NOTE);
  assert.equal(info.valid, true);
  assert.equal(info.managed.length, 9);
  assert.deepEqual(info.custom.map(field => field.key), ['author', 'tags', 'summary', 'nested']);
  assert.equal(info.managed.every(field => field.editable === false), true);
});

test('ordinary property mutation path refuses every system field', () => {
  for (const key of ['mkp_title', 'mkp_status', 'mkp_node', 'mkp_space', 'mkp_relations']) {
    assert.throws(() => updateFrontmatterField(NOTE, key, 'changed'), /系统元数据只读/, key);
  }
  const edited = updateFrontmatterField(NOTE, 'author', '李四');
  assert.equal(edited.includes('author: "李四"'), true);
  assert.equal(sameManagedMetadata(NOTE, edited), true);
  const nextTitle = updateTitle(NOTE, '新标题');
  assert.equal(nextTitle.includes('mkp_title: "新标题"'), true);
  assert.equal(nextTitle.includes('# 新标题'), true);
  assert.equal(sameManagedMetadata(NOTE, nextTitle, { ignoreValueKeys: ['mkp_title'] }), true);
  assert.equal(sameManagedMetadata(NOTE, nextTitle), false);
});

test('managed metadata signature detects changed, missing or extra system fields and delimiters', () => {
  const base = managedMetadataSignature(NOTE);
  assert.equal(base, managedMetadataSignature(NOTE));
  const changedNode = NOTE.replace('mkp_node: nd_0123456789abcdefghjkmnpqrs', 'mkp_node: nd_99999999999999999999999999');
  assert.notEqual(managedMetadataSignature(NOTE), managedMetadataSignature(changedNode));
  const dropped = NOTE.replace(/^mkp_relations:[\s\S]*?(?=^author:)/m, '');
  assert.notEqual(managedMetadataSignature(NOTE), managedMetadataSignature(dropped));
  const unclosed = NOTE.replace(/^---$/m, '');
  assert.notEqual(managedMetadataSignature(NOTE), managedMetadataSignature(unclosed));
  const removedFrontmatter = NOTE.slice(NOTE.indexOf('---\n', 4) + 4);
  assert.notEqual(managedMetadataSignature(NOTE), managedMetadataSignature(removedFrontmatter));
});

test('body text containing mkp_ tokens is preserved when hiding system lines', () => {
  const safe = withoutManagedMetadataLines(NOTE);
  assert.equal(/^(?:mkp_|---)/m.test(safe), false);
  assert.equal(safe.includes('mkp_title'), true);
  assert.equal(safe.includes('mkp_node'), true);
  assert.equal(safe.includes('正文里提到'), true);
  assert.equal(safe.includes('author: "张三"'), true);
  assert.equal(safe.includes('多行摘要'), true);
  assert.equal(safe.includes('# 旧标题'), true);
});

test('unclosed and invalid frontmatter still identifies managed lines for protection', () => {
  const unclosed = '---\nmkp_node: nd_x\nmkp_title: "t"\nauthor: 张三\nbody\n';
  const info = parseFrontmatter(unclosed);
  assert.equal(info.valid, false);
  assert.equal(info.error, 'unclosed');
  assert.deepEqual(info.managed.map(field => field.key), ['mkp_node', 'mkp_title']);
  assert.deepEqual(info.custom.map(field => field.key), ['author']);
  const invalid = '---\nmkp_status: active\nmkp_title: "unterminated\nauthor: x\n---\n# T\n';
  const broken = parseFrontmatter(invalid);
  assert.equal(broken.valid, false);
  assert.deepEqual(broken.managed.map(field => field.key), ['mkp_status', 'mkp_title']);
});

test('victory-level feedback mapping never leaks raw diagnostics or codes', () => {
  const raw = 'CAS_MISMATCH at /Users/private/vault note.md: Permission denied (os error 13)';
  const permission = describeActionResult('保存笔记', { ok: false, status: 'failed', action: 'update_note', error_code: 'PERMISSION_DENIED', message: raw });
  assert.match(permission.message, /访问权限/);
  assert.match(permission.message, /当前修改仍保留/);
  assert.ok(!permission.message.includes('PERMISSION'));
  assert.ok(!permission.message.includes('CAS_MISMATCH'));
  assert.ok(!permission.message.includes('/Users'));
  assert.ok(permission.detail.includes(raw)); // diagnostic only, never primary UI copy

  const conflict = describeActionResult('保存笔记', { ok: false, status: 'conflicted', action: 'update_note', message: raw });
  assert.match(conflict.message, /未覆盖任何一方/);
  assert.ok(!conflict.message.includes('CAS_MISMATCH'));
  assert.equal(conflict.tone, 'warning');

  const unknown = describeSaveFailure({ kind: 'outcome_unknown', message: raw }, { unknown: true });
  assert.match(unknown.message, /结果尚未确认/);
  assert.ok(!unknown.message.includes('已保存'));
  assert.ok(!unknown.message.includes('成功'));
  assert.ok(!unknown.message.includes('CAS_MISMATCH'));
  assert.equal(unknown.unknown, true);

  const saveDenied = describeSaveFailure({ error_code: 'PERMISSION_DENIED', message: raw });
  assert.match(saveDenied.message, /访问权限/);
  assert.match(saveDenied.message, /当前修改仍保留/);

  const transport = describeTransportFailure('重命名笔记', { kind: 'outcome_unknown', message: raw });
  assert.match(transport.message, /结果未知/);
  assert.ok(!transport.message.includes('CAS_MISMATCH'));
  assert.equal(transport.unknown, true);

  const dialog = describeActionFailure({ action: 'rename_node', status: 'failed', error_code: 'PERMISSION_DENIED', message: raw }, { label: '重命名笔记' });
  assert.match(dialog, /无法重命名/);
  assert.match(dialog, /原文件未修改/);
  assert.ok(!dialog.includes('Permission'));
  assert.equal(isUserSafeErrorCode('PERMISSION_DENIED'), true);
  assert.equal(isUserSafeErrorCode('CAS_MISMATCH'), false);
});

test('save state machine distinguishes saved, dirty, saving, failed, conflict, unknown, recovering and read-only', () => {
  assert.equal(noteSaveUiState({}).state, 'saved');
  assert.equal(noteSaveUiState({ dirty: true }).state, 'dirty');
  assert.equal(noteSaveUiState({ dirty: true, saving: true }).state, 'saving');
  assert.equal(noteSaveUiState({ dirty: true, saveError: 'x' }).state, 'save_failed');
  assert.equal(noteSaveUiState({ dirty: true, saveError: 'x', saveUnknown: true }).state, 'unknown_result');
  assert.equal(noteSaveUiState({ conflict: {} }).state, 'conflict');
  assert.equal(noteSaveUiState({ recovering: true }).state, 'recovering');
  assert.equal(noteSaveUiState({ recovering: 'save' }).label, '正在确认保存状态…');
  assert.equal(noteSaveUiState({ detail: { content_truncated: true } }).state, 'read_only');
  // Precedence must favor conflict/recovery over a transient failed/saving flag.
  assert.equal(noteSaveUiState({ conflict: {}, saveError: 'x', saveUnknown: true, saving: true }).state, 'conflict');
  assert.equal(noteSaveUiState({ recovering: true, saveUnknown: true }).state, 'recovering');
});

test('draft persistence keeps bounded conflict state and drops oversized server copies', () => {
  const tab = createTab('note', 'n1', '笔记');
  const base = { spaceId: 'sp_test', tabs: [tab], activeKey: tabKeyFor('note', 'n1') };
  const serverContent = 'server body';
  const clean = sanitizePersisted({
    ...base,
    drafts: [{
      nodeId: 'n1', draft: 'local draft', savedContent: 'old', baseHash: 'a'.repeat(64), baseRevision: 'rev_1',
      conflict: { message: '文件在其他位置被修改', expectedHash: 'a'.repeat(64), actualHash: 'b'.repeat(64), actualRevisionId: 'rev_2', serverContent },
    }],
  });
  assert.equal(clean.drafts.length, 1);
  assert.equal(clean.drafts[0].conflict.serverContent, serverContent);
  assert.equal(clean.drafts[0].conflict.actualRevisionId, 'rev_2');
  const huge = sanitizePersisted({
    ...base,
    drafts: [{ nodeId: 'n1', draft: 'd'.repeat(200000), conflict: { message: 'conflict', serverContent: 's'.repeat(200000) } }],
  });
  assert.equal(huge.drafts[0].conflict.serverContent, null);
  const bad = sanitizePersisted({ ...base, drafts: [{ nodeId: 'n1', draft: 'x', conflict: { message: 'bad\u0001', expectedHash: 42 } }] });
  assert.equal(bad.drafts[0].conflict.message, '');
  assert.equal(bad.drafts[0].conflict.expectedHash, null);
});

test('proposal diff and previews hide system metadata while preserving user content diffs', () => {
  const base = '---\nmkp_node: nd_1\nmkp_status: active\nauthor: 张三\n---\n# 标题\n\n旧正文\n';
  const candidate = '---\nmkp_node: nd_1\nmkp_status: active\nauthor: 张三\n---\n# 标题\n\n新正文\n';
  const hidden = managedFrontmatterLineNumbers(base);
  assert.equal(hidden.has(1), true);
  assert.equal(hidden.has(2), true);
  assert.equal(hidden.has(3), true);
  assert.equal(hidden.has(4), false);
  assert.equal(hidden.has(5), true);
  const diff = [
    { kind: 'add', text: '---', old_line: null, new_line: 1 },
    { kind: 'add', text: 'mkp_node: nd_1', old_line: null, new_line: 2 },
    { kind: 'add', text: 'mkp_status: active', old_line: null, new_line: 3 },
    { kind: 'context', text: 'author: 张三', old_line: 4, new_line: 4 },
    { kind: 'remove', text: '旧正文', old_line: 6, new_line: null },
    { kind: 'add', text: '新正文', old_line: null, new_line: 6 },
    { kind: 'truncated', text: 'diff truncated', old_line: null, new_line: null },
  ];
  const shown = sanitizeProposalDiffLines(diff, { baseContent: base, candidateContent: candidate });
  assert.deepEqual(shown.map(line => line.text), ['author: 张三', '旧正文', '新正文', 'diff truncated']);
  assert.ok(!shown.some(line => line.text.includes('mkp_')));
  const fallback = sanitizeProposalDiffLines([
    { kind: 'add', text: 'mkp_title: x', old_line: null, new_line: 2 },
    { kind: 'add', text: '正文 mkp_title 字面量', old_line: null, new_line: 3 },
  ], {});
  assert.deepEqual(fallback.map(line => line.text), ['正文 mkp_title 字面量']);
});


test('V1.3.1 initialization states and setup failures map structured codes to Chinese copy', () => {
  const raw = 'IO error at /Users/example/private/path: Permission denied (os error 13)';
  assert.equal(initializationStateCopy({ initialization_state: 'initialized_disabled' }).title, '已找到知识空间');
  assert.equal(initializationStateCopy({ initialization_state: 'initialization_incomplete' }).title, '知识空间初始化未完成');
  const invalid = initializationStateCopy({ initialization_state: 'invalid_or_inaccessible', error_code: 'STATE_UNAVAILABLE' });
  assert.equal(invalid.title, '无法打开知识空间');
  assert.match(invalid.desc, /无法访问知识空间状态目录/);
  assert.ok(!invalid.desc.includes('/Users/'));
  const conflict = describeSetupFailure({ ok: false, status: 'failed', error_code: 'DIRECTORY_NOT_EMPTY', message: raw }, { create: true });
  assert.match(conflict.message, /目标文件夹包含其他内容/);
  assert.ok(!conflict.message.includes('DIRECTORY_NOT_EMPTY'));
  assert.ok(!conflict.message.includes('/Users/'));
  const permission = describeSetupFailure({ ok: false, status: 'failed', error_code: 'PERMISSION_DENIED', message: raw });
  assert.match(permission.message, /无法写入所选目录/);
  const fallback = describeSetupFailure({ ok: false, status: 'failed', message: 'panic at src/main.rs:1' });
  assert.ok(!fallback.message.includes('panic'));
  assert.equal(fallback.detail, 'panic at src/main.rs:1');
  const unknown = describeSetupFailure({ ok: false, status: 'failed', error_code: 'STATE_INCOMPLETE', message: raw });
  assert.match(unknown.message, /上次创建未完成/);
  assert.match(unknown.message, /不会被删除/);
});

test('updateFrontmatterList edits both block and flow tag arrays while preserving system metadata', () => {
  const blockNote = [
    '---',
    'mkp_node: nd_0123456789abcdefghjkmnpqrs',
    'tags:',
    '  - 产品调研',
    '  - AI工具',
    'status: 进行中',
    '---',
    '# 标题',
  ].join('\n');
  const updated = updateFrontmatterList(blockNote, 'tags', ['产品调研', '知识空间', 'UX']);
  const parsed = parseFrontmatter(updated);
  assert.equal(parsed.valid, true);
  assert.deepEqual(parsed.custom.find(f => f.key === 'tags')?.value, ['产品调研', '知识空间', 'UX']);
  assert.equal(sameManagedMetadata(blockNote, updated), true);
  const flowUpdated = updateFrontmatterList(NOTE, 'tags', ['架构', '本地优先']);
  assert.equal(sameManagedMetadata(NOTE, flowUpdated), true);
  assert.deepEqual(parseFrontmatter(flowUpdated).custom.find(f => f.key === 'tags')?.value, ['架构', '本地优先']);
  assert.throws(() => updateFrontmatterList(NOTE, 'mkp_tags', ['x']), /系统元数据只读|不存在/);
});
