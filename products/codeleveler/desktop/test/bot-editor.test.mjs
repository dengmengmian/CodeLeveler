import test from 'node:test';
import assert from 'node:assert/strict';
import {
  createBotInput, createBotDialog, suggestedBotName, settingsFor, configUpdate, editorHtml,
} from '../src/bot-editor.mjs';

const zh = (text, _en) => text;
const en = (_zh, text) => text;

test('Bot creation sends only the responsibility, editable name and explicitly selected project', () => {
  assert.deepEqual(createBotInput({}, '/selected', 'zh'), { default_workspace: '/selected', name: '通用助手', description: '' });
  assert.deepEqual(createBotInput({}, '', 'zh'), { default_workspace: null, name: '通用助手', description: '' });
  const description = '帮我审查代码，重点关注测试遗漏和可能的回归。';
  assert.deepEqual(createBotInput({ newDescription: description }, '/project', 'zh'), { default_workspace: '/project', name: '帮我审查代码', description });
  const manual = createBotInput({ newName: 'My Bot', newDescription: 'Review' }, '/work', 'en');
  assert.equal(manual.name, 'My Bot');
  assert.equal(suggestedBotName('\t\n', 'en'), 'General assistant');
  assert.equal(suggestedBotName('Please review code.\nThen check the tests.'), 'Please review code');
  assert.equal(suggestedBotName('中文名称不需要语言特定截断'.repeat(8)), [...('中文名称不需要语言特定截断'.repeat(8))].slice(0, 32).join(''));
  assert.equal(suggestedBotName('Review documentation and track deliverables'), 'Review documentation and track');
  assert.equal(suggestedBotName('Review code changes for missing tests and regressions.', 'en'), 'Review code changes for missing');
  assert.equal(suggestedBotName('a'.repeat(60), 'en'), 'a'.repeat(32));
  assert.ok([...suggestedBotName('𠮷'.repeat(128))].length <= 32);
  assert.doesNotMatch(suggestedBotName('Review\tfiles\nTest'), /[\t\n]/);
  assert.doesNotMatch(createBotDialog({}, zh), /data-bot-act="create-bot" disabled/);
  assert.match(createBotDialog({}, zh), /No project|无项目/);
  const dialog = createBotDialog({ workspace: '/P', draft: { newDescription: '<img onerror=test>' } }, en);
  assert.match(dialog, /Create and chat/);
  assert.doesNotMatch(dialog, /<img|SOUL|newPermission|newTools|newWorkspace|data-bot-field="model"/);
});

test('Editing keeps only model, permission and default project, with no capability allowlists', () => {
  const config = {
    model: { provider: 'a', model: 'b/c' }, permission_mode: 'request_approval', default_workspace: '/work',
  };
  const bot = { id: '1', config, config_version: 3, name: 'Original', description: 'Task', soul: 'Kept', soul_sha256: 'hash' };
  const draft = settingsFor(bot);
  draft.name = 'Changed';
  assert.deepEqual(configUpdate(draft), {
    name: 'Changed', description: 'Task',
    config: { default_workspace: '/work', model: { provider: 'a', model: 'b/c' }, permission_mode: 'request_approval' },
    default_workspace_change: { kind: 'keep' },
  });
  draft.workspace = '';
  assert.deepEqual(configUpdate(draft).default_workspace_change, { kind: 'clear' });
  assert.equal(configUpdate(draft).config.default_workspace, null);
  draft.workspace = '/other';
  assert.deepEqual(configUpdate(draft).default_workspace_change, { kind: 'set', path: '/other' });
  assert.equal(draft.soulBaseVersion, 3);
  assert.equal(draft.soulSha, 'hash');
  assert.equal(draft.soul, 'Kept');
  draft.permission = 'full_access';
  assert.equal(configUpdate(draft).config.permission_mode, 'full_access');
  for (const key of ['allowed_tools', 'allowed_skills', 'allowed_mcp', 'knowledge_read', 'knowledge_write']) {
    assert.equal(Object.hasOwn(configUpdate(draft).config, key), false, key);
  }
});

test('Bot editor renders only identity, project, model, permission, SOUL and lifecycle fields', () => {
  const bot = {
    id: '1', config_version: 3, name: 'Original', description: 'Task', soul: 'Kept', soul_sha256: 'hash',
    config: { model: null, permission_mode: 'request_approval', default_workspace: null },
    lifecycle: 'active', accessible_here: true,
  };
  const html = editorHtml(bot, { settings: settingsFor(bot), configDirty: false, soulDirty: false }, zh);
  assert.match(html, /data-bot-field="name"/);
  assert.match(html, /data-bot-field="description"/);
  assert.match(html, /data-bot-field="soul"/);
  assert.doesNotMatch(html, /allowed_tools|allowed_skills|allowed_mcp|knowledge_read|knowledge_write|data-bot-act="capability|Capabilities & Shared Knowledge|能力与共享知识/);
});