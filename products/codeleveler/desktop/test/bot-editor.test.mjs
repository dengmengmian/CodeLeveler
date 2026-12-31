import test from 'node:test';
import assert from 'node:assert/strict';
import * as nodeModule from 'node:module';

// The Desktop bundle resolves the shared conversation package; in an isolated
// unit sandbox only that missing module is stubbed so pure editor logic runs.
if (typeof nodeModule.registerHooks === 'function') {
  nodeModule.registerHooks({
    resolve(specifier, context, nextResolve) {
      try { return nextResolve(specifier, context); }
      catch (error) {
        if (error?.code !== 'ERR_MODULE_NOT_FOUND' || !specifier.endsWith('conversation-presentation/conversation.mjs')) throw error;
        return { url: 'data:text/javascript,' + encodeURIComponent('export const explorationEntries = () => []; export default {};'), shortCircuit: true };
      }
    },
  });
}

const {
  createBotInput, createBotDialog, suggestedBotName, settingsFor, configUpdate, editorHtml, managerEditorHtml,
} = await import('../src/bot-editor.mjs');
const { normalizeModelCatalog, createModelCatalog } = await import('../src/bot-display.mjs');

const zh = (text, _en) => text;
const en = (_zh, text) => text;
const models = [
  { provider: 'fixture', model: 'Fixture Pro' },
  { provider: 'fixture', model: 'Fixture Flash' },
  { provider: 'alt', model: 'Fixture Pro' },
];
const catalog = normalizeModelCatalog({
  models,
  default_model: { provider: 'fixture', model: 'Fixture Pro' },
  thinking: [
    { model: models[0], state: { access: 'adjustable', choices: ['auto', 'off', 'low', 'high', 'max'], configured: 'high' } },
    { model: models[1], state: { access: 'adjustable', choices: ['auto', 'off', 'max'], configured: 'max' } },
    { model: models[2], state: { access: 'unsupported', choices: [] } },
  ],
});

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
    config: { default_workspace: '/work', model: { provider: 'a', model: 'b/c' }, thinking: null, permission_mode: 'request_approval' },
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

test('Bot thinking inherits as None and keeps Auto, Off and explicit strengths distinct', () => {
  const bot = {
    id: '1', config_version: 3, name: 'Original', description: 'Task', soul: 'Kept', soul_sha256: 'hash',
    config: { model: null, thinking: 'high', permission_mode: 'request_approval', default_workspace: '/work' },
    lifecycle: 'active',
  };
  const draft = settingsFor(bot);
  assert.equal(draft.thinking, 'high');
  assert.equal(configUpdate(draft).config.thinking, 'high');
  for (const thinking of ['auto', 'off', 'low', 'max']) {
    draft.thinking = thinking;
    assert.equal(configUpdate(draft).config.thinking, thinking);
  }
  draft.thinking = null;
  assert.equal(configUpdate(draft).config.thinking, null);
  assert.equal(Object.hasOwn(configUpdate(draft).config, 'allowed_tools'), false);
  // Clearing a saved override is an explicit channel; an old client update
  // that omits thinking (or sends it null without clear_thinking) keeps it.
  const keep = configUpdate(draft);
  assert.equal(keep.clear_thinking, true);
  assert.equal(keep.config.thinking, null);
  draft.thinking = 'off';
  assert.equal(Object.hasOwn(configUpdate(draft), 'clear_thinking'), false);
  assert.equal(configUpdate(draft).config.thinking, 'off');
  draft.thinking = null;
  assert.equal(configUpdate(draft).clear_thinking, true);
  // An inherited Bot has nothing to clear: setting then returning to inherit
  // sends neither a value nor a clear flag.
  const inheritedBot = {
    id: '2', config_version: 1, name: 'Inherited', description: '', soul: '', soul_sha256: 'hash',
    config: { model: null, permission_mode: 'request_approval', default_workspace: null },
    lifecycle: 'active',
  };
  const inherited = settingsFor(inheritedBot);
  assert.equal(inherited.thinking, null);
  assert.equal(inherited.thinkingOriginal, null);
  inherited.thinking = 'auto';
  const explicitAuto = configUpdate(inherited);
  assert.equal(explicitAuto.config.thinking, 'auto');
  assert.equal(Object.hasOwn(explicitAuto, 'clear_thinking'), false);
  inherited.thinking = null;
  const inheritedKeep = configUpdate(inherited);
  assert.equal(Object.hasOwn(inheritedKeep, 'clear_thinking'), false);
  assert.equal(inheritedKeep.config.thinking, null);
  // Creation with no explicit choice stays unchanged and represents inherit.
  assert.deepEqual(createBotInput({}, '', 'zh'), { default_workspace: null, name: '通用助手', description: '' });
  const chosen = createBotInput({
    newModel: { provider: 'fixture', model: 'Fixture Pro', extra: 'ignored' }, newThinking: 'auto',
  }, '', 'en');
  assert.deepEqual(chosen.model, { provider: 'fixture', model: 'Fixture Pro' });
  assert.equal(chosen.thinking, 'auto');
  assert.equal(createBotInput({ newModel: { provider: 'p', model: 'm' }, newThinking: 'off' }, '', 'en').thinking, 'off');
  const reset = createBotInput({ newModel: null, newThinking: null }, '', 'en');
  assert.equal(Object.hasOwn(reset, 'model'), false);
  assert.equal(Object.hasOwn(reset, 'thinking'), false);
});

test('the create dialog shows the resolved default model source and keeps identity creation possible on catalog failure', () => {
  const html = createBotDialog({
    workspace: '/work', workspaceKnown: true, draft: {},
    catalogStatus: 'ready', catalogData: catalog,
  }, zh);
  assert.match(html, /跟随默认模型/);
  assert.match(html, /当前默认：Fixture Pro · fixture/);
  assert.match(html, /data-bot-act="bot-model"/);
  assert.match(html, /data-bot-act="create-bot"/);
  assert.doesNotMatch(html, /data-bot-act="create-bot" disabled/);
  assert.match(html, /<details[^>]*class="bot-advanced"|class="bot-advanced"/);
  const noProject = createBotDialog({ workspace: '', workspaceKnown: true, draft: {}, catalogStatus: 'ready', catalogData: catalog }, zh);
  assert.match(noProject, /无项目默认：Fixture Pro · fixture/);
  const unresolved = createBotDialog({ workspace: '/unknown', workspaceKnown: false, draft: {}, catalogStatus: 'ready', catalogData: catalog }, zh);
  assert.match(unresolved, /默认模型取决于所选项目/);
  assert.doesNotMatch(unresolved, /当前默认：Fixture Pro/);
  const failed = createBotDialog({ workspace: '/work', workspaceKnown: true, draft: {}, catalogStatus: 'error', catalogError: 'offline' }, zh);
  assert.match(failed, /无法读取模型配置：offline/);
  assert.match(failed, /data-bot-act="refresh-catalog"/);
  assert.match(failed, /data-bot-act="create-bot"/);
  const english = createBotDialog({ workspace: '/work', workspaceKnown: true, draft: {}, catalogStatus: 'ready', catalogData: catalog }, en);
  assert.match(english, /Current default: Fixture Pro · fixture/);
  assert.match(english, /Advanced: thinking|高级配置/);
});

test('the create dialog draft renders selected model, thinking choices and incompatibility without silent fixes', () => {
  const selected = { provider: 'fixture', model: 'Fixture Pro' };
  const ok = createBotDialog({
    workspace: '/work', workspaceKnown: true, catalogStatus: 'ready', catalogData: catalog,
    draft: { newModel: selected, newThinking: 'high' },
  }, zh);
  assert.match(ok, /Fixture Pro · fixture/);
  assert.match(ok, /data-bot-field="newThinkingMode"/);
  assert.match(ok, /data-bot-field="newThinkingStrength"/);
  assert.match(ok, /data-bot-field="newThinkingStrength"[^>]*>/);
  assert.doesNotMatch(ok, /不兼容/);
  const incompatible = createBotDialog({
    workspace: '/work', workspaceKnown: true, catalogStatus: 'ready', catalogData: catalog,
    draft: { newModel: selected, newThinking: 'medium' },
  }, zh);
  assert.match(incompatible, /不兼容/);
  assert.match(incompatible, /data-bot-act="bot-thinking-reset"/);
  assert.match(incompatible, /data-bot-act="bot-thinking-compatible"/);
  const unsupported = createBotDialog({
    workspace: '/work', workspaceKnown: true, catalogStatus: 'ready', catalogData: catalog,
    draft: { newModel: { provider: 'alt', model: 'Fixture Pro' } },
  }, zh);
  assert.doesNotMatch(unsupported, /data-bot-field="newThinkingStrength"/);
  assert.match(unsupported, /不支持思考/);
});

test('the Bot model tab renders provider, thinking controls and a recoverable incompatibility prompt', () => {
  const bot = {
    id: '1', config_version: 3, name: 'Original', description: 'Task', soul: 'Kept', soul_sha256: 'hash',
    config: { model: { provider: 'fixture', model: 'Fixture Pro' }, thinking: 'high', permission_mode: 'assisted', default_workspace: '/work' },
    lifecycle: 'active', soul_version: 1,
  };
  const state = {
    settings: settingsFor(bot),
    settingsCatalog: { status: 'ready', data: catalog, known: true },
  };
  const html = managerEditorHtml(bot, state, zh, 'model');
  assert.match(html, /data-manager-tab="model"/);
  assert.match(html, /供应商/);
  assert.match(html, /fixture/);
  assert.match(html, /data-bot-field="thinkingMode"/);
  assert.match(html, /data-bot-field="thinkingStrength"/);
  assert.match(html, /此设置用于新建会话，已有会话保持原模型/);
  assert.doesNotMatch(html, /不兼容/);
  // An incompatible saved setting is kept and explained with recovery actions.
  state.settings.thinking = 'medium';
  const conflict = managerEditorHtml(bot, state, zh, 'model');
  assert.equal(state.settings.thinking, 'medium');
  assert.match(conflict, /不兼容/);
  assert.match(conflict, /恢复默认/);
  assert.match(conflict, /选择兼容配置/);
  // Non-adjustable capability hides strength controls instead of offering invalid options.
  state.settings.model = { provider: 'alt', model: 'Fixture Pro' };
  state.settings.thinking = null;
  const unsupported = managerEditorHtml(bot, state, zh, 'model');
  assert.doesNotMatch(unsupported, /data-bot-field="thinkingStrength"/);
  assert.match(unsupported, /不支持思考/);
  // English renders the same state in English labels.
  state.settings.thinking = 'high';
  const english = managerEditorHtml(bot, state, en, 'model');
  assert.match(english, /Thinking mode/);
  assert.match(english, /Reset to default/);
  // The legacy editor uses the same unified model and thinking section.
  const legacy = editorHtml(bot, state, zh);
  assert.match(legacy, /data-bot-field="thinkingMode"/);
  assert.match(legacy, /data-bot-act="bot-model"/);
});

test('an explicit thinking override stays clearable when the effective model or capability is unknown', () => {
  const bot = {
    id: '1', config_version: 3, name: 'Original', description: 'Task', soul: 'Kept', soul_sha256: 'hash',
    config: { model: null, thinking: 'off', permission_mode: 'assisted', default_workspace: '/work' },
    lifecycle: 'active', soul_version: 1,
  };
  const state = {
    settings: settingsFor(bot),
    settingsCatalog: { status: 'ready', data: catalog, known: false },
  };
  const html = managerEditorHtml(bot, state, zh, 'model');
  assert.equal(state.settings.thinking, 'off', 'rendering never clears the saved override');
  const mode = html.match(/<select data-bot-field="thinkingMode"[^>]*>/);
  assert.ok(mode, 'thinking mode control renders');
  assert.doesNotMatch(mode[0], / disabled/, 'an explicit override can always return to inherit');
  const block = html.match(/<select data-bot-field="thinkingMode"[^>]*>([\s\S]*?)<\/select>/)[1];
  assert.deepEqual([...block.matchAll(/<option value="([^"]*)"/g)].map(match => match[1]), ['inherit', 'off']);
  assert.match(block, /<option value="off" selected>/);
  assert.match(block, /<option value="inherit"/);
  assert.doesNotMatch(html, /data-bot-field="thinkingStrength"/, 'no unverified strength is offered');
  assert.doesNotMatch(html, /不兼容/, 'an unknown capability is not reported as incompatible');

  const english = managerEditorHtml(bot, state, en, 'model');
  assert.match(english, /Follow model default/);
  assert.match(english, /Off/);

  const loading = managerEditorHtml(bot, {
    settings: settingsFor(bot),
    settingsCatalog: { status: 'loading', data: null, error: null, known: false },
  }, zh, 'model');
  const loadingMode = loading.match(/<select data-bot-field="thinkingMode"[^>]*>/);
  assert.doesNotMatch(loadingMode[0], / disabled/);
  const loadingBlock = loading.match(/<select data-bot-field="thinkingMode"[^>]*>([\s\S]*?)<\/select>/)[1];
  assert.deepEqual([...loadingBlock.matchAll(/<option value="([^"]*)"/g)].map(match => match[1]), ['inherit', 'off']);
  assert.doesNotMatch(loading, /data-bot-field="thinkingStrength"/);

  const failed = managerEditorHtml(bot, {
    settings: settingsFor(bot),
    settingsCatalog: { status: 'error', data: null, error: 'offline', known: false },
  }, zh, 'model');
  const failedMode = failed.match(/<select data-bot-field="thinkingMode"[^>]*>/);
  assert.doesNotMatch(failedMode[0], / disabled/);
  assert.match(failed, /无法读取模型能力：offline/);

  // Inherit itself has nothing to clear and stays disabled while the model is unknown.
  const inheritedBot = { ...bot, config: { ...bot.config, thinking: null } };
  const inherited = managerEditorHtml(inheritedBot, {
    settings: settingsFor(inheritedBot),
    settingsCatalog: { status: 'ready', data: catalog, known: false },
  }, zh, 'model');
  const inheritedMode = inherited.match(/<select data-bot-field="thinkingMode"[^>]*>/);
  assert.match(inheritedMode[0], / disabled/);
});

test('a model removed from the effective catalog is reported with explicit repair actions and never silently changed', () => {
  const savedModel = { provider: 'removed', model: 'Gone' };
  const bot = {
    id: '1', config_version: 3, name: 'Original', description: 'Task', soul: 'Kept', soul_sha256: 'hash',
    config: { model: savedModel, thinking: 'high', permission_mode: 'assisted', default_workspace: '/work' },
    lifecycle: 'active', soul_version: 1,
  };
  const state = {
    settings: settingsFor(bot),
    settingsCatalog: { status: 'ready', data: catalog, known: true },
  };
  const html = managerEditorHtml(bot, state, zh, 'model');
  assert.deepEqual(state.settings.model, savedModel, 'the saved model is kept');
  assert.match(html, /bot-model-unavailable/);
  assert.match(html, /role="alert"/);
  assert.match(html, /Gone · removed/);
  assert.match(html, /不在当前可用模型列表/);
  assert.match(html, /data-bot-act="bot-model-replace"/);
  assert.match(html, /选择可用模型/);
  assert.match(html, /data-bot-act="bot-model-reset"/);
  assert.match(html, /跟随默认模型/);
  assert.match(html, /未返回此模型的思考能力/);
  assert.doesNotMatch(html, /与所选模型不兼容|与继承的默认模型不兼容/);
  const mode = html.match(/<select data-bot-field="thinkingMode"[^>]*>/);
  assert.ok(mode);
  assert.doesNotMatch(mode[0], / disabled/, 'the page stays editable');

  const english = managerEditorHtml(bot, state, en, 'model');
  assert.match(english, /not in the available model list/);
  assert.match(english, /Choose available model/);
  assert.match(english, /Follow default model/);

  for (const snapshot of [
    { status: 'loading', data: null, error: null, known: true },
    { status: 'error', data: null, error: 'offline', known: true },
    { status: 'ready', data: catalog, error: null, known: false },
  ]) {
    const out = managerEditorHtml(bot, {
      settings: settingsFor(bot),
      settingsCatalog: snapshot,
    }, zh, 'model');
    assert.doesNotMatch(out, /bot-model-unavailable/, `${snapshot.status}:${snapshot.known} does not misreport removal`);
  }

  const present = { provider: 'fixture', model: 'Fixture Flash' };
  const capabilityUnknown = normalizeModelCatalog({
    models: [present], default_model: present, thinking: [],
  });
  const presentBot = { ...bot, config: { ...bot.config, model: present } };
  const capabilityHtml = managerEditorHtml(presentBot, {
    settings: settingsFor(presentBot),
    settingsCatalog: { status: 'ready', data: capabilityUnknown, known: true },
  }, zh, 'model');
  assert.doesNotMatch(capabilityHtml, /bot-model-unavailable/);
  assert.match(capabilityHtml, /未返回此模型的思考能力/);

  const emptyCatalog = normalizeModelCatalog({ models: [], default_model: null, thinking: [] });
  const emptyHtml = managerEditorHtml(bot, {
    settings: settingsFor(bot),
    settingsCatalog: { status: 'ready', data: emptyCatalog, known: true },
  }, zh, 'model');
  assert.match(emptyHtml, /bot-model-unavailable/, 'a ready empty list confirms the saved model is gone');
});

test('a late model catalog response cannot overwrite a newer refresh', async () => {
  const calls = [];
  const api = {
    listModels(selection) {
      return new Promise((resolve, reject) => calls.push({ selection, resolve, reject }));
    },
  };
  const modelCatalog = createModelCatalog(api);
  const tick = () => new Promise(resolve => setImmediate(resolve));
  const stale = modelCatalog.load('project');
  await tick();
  const fresh = modelCatalog.load('project', { refresh: true });
  await tick();
  assert.equal(calls.length, 2);
  calls[1].resolve({ models: [{ provider: 'p', model: 'Fresh' }], default_model: { provider: 'p', model: 'Fresh' } });
  await fresh;
  calls[0].resolve({ models: [{ provider: 'p', model: 'Stale' }], default_model: { provider: 'p', model: 'Stale' } });
  await stale;
  await tick();
  assert.equal(modelCatalog.state('project').status, 'ready');
  assert.deepEqual(modelCatalog.state('project').data.models.map(model => model.model), ['Fresh']);
  assert.deepEqual(modelCatalog.state('project').data.default_model, { provider: 'p', model: 'Fresh' });

  const staleError = modelCatalog.load('other');
  await tick();
  const freshError = modelCatalog.load('other', { refresh: true });
  await tick();
  calls[3].resolve({ models: [{ provider: 'p', model: 'Newest' }] });
  await freshError;
  calls[2].reject(new Error('stale offline'));
  await assert.rejects(staleError, /stale offline/);
  await tick();
  assert.equal(modelCatalog.state('other').status, 'ready');
  assert.equal(modelCatalog.state('other').data.models[0].model, 'Newest');

  const staleSuccess = modelCatalog.load('third');
  await tick();
  const freshFailure = modelCatalog.load('third', { refresh: true });
  await tick();
  calls[5].reject(new Error('fresh offline'));
  await assert.rejects(freshFailure, /fresh offline/);
  calls[4].resolve({ models: [{ provider: 'p', model: 'Old Success' }] });
  await staleSuccess;
  await tick();
  assert.equal(modelCatalog.state('third').status, 'error');
  assert.equal(modelCatalog.state('third').error, 'fresh offline');
});