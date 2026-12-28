import test from 'node:test';
import assert from 'node:assert/strict';
import {
  createBotInput, createBotDialog, suggestedBotName, settingsFor, configUpdate, capabilityFields,
  discoverEditor,
} from '../src/bot-editor.mjs';

const zh = (text, _en) => text;
const en = (_zh, text) => text;

test('Bot creation sends only the responsibility, editable name and explicitly selected project', () => {
  assert.deepEqual(createBotInput({}, '/selected', 'zh'), { default_workspace: '/selected', name: '通用助手', description: '' });
  assert.deepEqual(createBotInput({}, '', 'zh'), { default_workspace: null, name: '通用助手', description: '' });
  const description = '帮我审查代码，重点关注测试遗漏和可能的回归。';
  assert.deepEqual(createBotInput({ newDescription: description }, '/project', 'zh'), { default_workspace: '/project', name: '审查代码', description });
  const manual = createBotInput({ newName: 'My Bot', newDescription: 'Review' }, '/work', 'en');
  assert.equal(manual.name, 'My Bot');
  assert.equal(suggestedBotName('\t\n', 'en'), 'General assistant');
  assert.equal(suggestedBotName('Please review code.\nThen check the tests.'), 'review code');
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

test('Editing a name preserves unlisted scopes, model identity and delimiter-bearing grants', () => {
  const config = {
    model: { provider: 'a', model: 'b/c' }, permission_mode: 'request_approval', default_workspace: '/work',
    allowed_tools: ['read', 'update_plan', 'external'], allowed_skills: ['absent'], allowed_mcp: ['a,b'],
    knowledge_read: ['Teams, User/'], knowledge_write: ['Teams, User/Docs/'],
  };
  const bot = { id: '1', config, config_version: 3, name: 'Original', description: 'Task', soul: 'Kept', soul_sha256: 'hash' };
  const draft = settingsFor(bot);
  draft.name = 'Changed';
  assert.deepEqual(configUpdate(draft), { name: 'Changed', description: 'Task', config, default_workspace_change: { kind: 'keep' } });
  draft.workspace = '';
  assert.deepEqual(configUpdate(draft).default_workspace_change, { kind: 'clear' });
  assert.equal(configUpdate(draft).config.default_workspace, null);
  draft.workspace = '/other';
  assert.deepEqual(configUpdate(draft).default_workspace_change, { kind: 'set', path: '/other' });
  assert.equal(draft.soulBaseVersion, 3);
  assert.equal(draft.soulSha, 'hash');
  assert.equal(draft.soul, 'Kept');
  const html = capabilityFields('skills', 'Skills', [], ['test" onclick="x'], en);
  assert.match(html, /Unavailable, kept/);
  assert.match(html, /checked/);
  assert.doesNotMatch(html, /" onclick="/);
});

test('Editor discovery never queries the selected session on behalf of a different project', async () => {
  const delivered = [];
  const ctx = {
    session: () => ({ id: 'other', repository: '/other' }),
    folder: () => ({ id: 'project' }),
    api: {
      listModels: async () => ({ models: [], bot_tools: ['read'] }),
      skillCatalog: async id => ({ skills: [{ name: id }] }),
      deliver: value => delivered.push(value),
    },
  };
  const list = await discoverEditor(ctx, '/project', new AbortController().signal);
  assert.equal(list.needsSession, true);
  assert.deepEqual(delivered, []);
  assert.deepEqual(list.skills, [{ name: 'project' }]);
});

test('Catalog requests match session and query and release listeners on close', async () => {
  const listeners = new Set();
  const deliveries = [];
  const signal = new AbortController();
  const ctx = {
    session: () => ({ id: 's', repository: '/project' }),
    folder: () => ({ id: 'project' }),
    api: {
      listModels: async () => ({ models: [], bot_tools: ['read'] }),
      skillCatalog: async () => ({ skills: [] }),
      onEvent(fn) { listeners.add(fn); return () => listeners.delete(fn); },
      deliver: async envelope => { deliveries.push(envelope.command); return { ok: true }; },
    },
  };
  const response = discoverEditor(ctx, '/project', signal.signal);
  const mcp = deliveries.find(command => command.type === 'manage_mcp');
  const reply = sid => {
    for (const fn of listeners) fn({ event: 'runtime', data: { query_id: mcp.query_id, type: 'mcp_managed',
      requester_session_id: sid, response: { status: 'snapshot', servers: [{ name: sid }] } } });
  };
  reply('other');
  reply('s');
  signal.abort();
  assert.deepEqual((await response).mcp, [{ name: 's' }]);
  assert.equal(listeners.size, 0);
});
