// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: providers / onboarding, provider settings.
// Factory with explicit live-binding accessors passed through `deps`.
import { el, iconNode, iconButton, toast, openMenu, confirmDialog, openDialog } from './ui.mjs';
import {
  runtimeReloadNote, setupGuidance, configurationUsable, providerCredentialText, connectionPresentation, providerFormError, providerContext, runtimeConfigState,
  listingModelSelection, modelRouteBadges,
} from './provider-settings.mjs';
export function createProviderSettingsModule(deps) {
/* ------------------------------------------------- providers / onboarding */

function providerContextNow() {
  return providerContext({ selection: deps.selection?.id ?? null, sessionId: deps.current?.session.id ?? null });
}
function providerContextKey(context) {
  return `${context?.sessionId ?? ''}\u0000${context?.selection ?? ''}`;
}

/** Read the effective provider configuration from the host.
 * The renderer stores only this projection: masked facts and model refs. */
async function refreshProviders({ quiet = false } = {}) {
  if (deps.sideMode) return deps.providerState;
  const context = providerContextNow();
  const request = ++deps.providerState.request;
  if (!quiet && deps.providerState.status !== 'ready') deps.providerState = { ...deps.providerState, status: 'loading' };
  let next;
  try {
    const data = await deps.api.providers(context);
    if (request !== deps.providerState.request) return deps.providerState;
    if (providerContextKey(providerContextNow()) !== providerContextKey(context)) return deps.providerState;
    next = { status: 'ready', data, error: null, context, request };
  } catch (error) {
    if (request !== deps.providerState.request) return deps.providerState;
    next = {
      status: 'error',
      data: deps.providerState.data,
      error: error?.message ?? '无法读取 Provider 配置',
      context,
      request,
    };
  }
  deps.providerState = next;
  renderProviderSetup();
  deps.renderComposerMeta();
  if (deps.$('settings-dialog').open && deps.settingsSection === 'models') deps.renderSettings();
  deps.controls();
  return deps.providerState;
}

/** Whether an action that would start a new session has a configured model. */
async function ensureProviderState() {
  // A click can arrive before the first host read answers. Wait for that read
  // instead of reporting an unconfigured profile that was never checked.
  if (deps.providerState.status !== 'ready') await refreshProviders({ quiet: true });
  return deps.providerState;
}

function providerConfigurationBlocksStart() {
  return deps.providerState.status !== 'ready' || !configurationUsable(deps.providerState.data);
}

function providerSetupMessage() {
  if (deps.providerState.status === 'loading' || deps.providerState.status === 'idle') return '正在读取 Provider 配置，请稍候';
  if (deps.providerState.status === 'error') return '无法读取 Provider 配置，请在设置中处理';
  return '尚未配置可用的模型 Provider，请先完成配置';
}

function renderProviderSetup() {
  if (deps.sideMode) return;
  const node = deps.$('provider-setup');
  if (!node) return;
  const guidance = setupGuidance(deps.providerState);
  const show = Boolean(guidance) && document.body.classList.contains('home');
  node.hidden = !show;
  if (!show) return;
  const signature = JSON.stringify([guidance, deps.providerState.status]);
  if (signature === deps.providerSetupSignature) return;
  deps.providerSetupSignature = signature;
  node.replaceChildren();
  node.dataset.tone = guidance.tone;
  const copy = el('div', 'provider-setup-copy');
  copy.append(el('div', 'provider-setup-title', guidance.title), el('div', 'provider-setup-detail', guidance.detail));
  const actions = el('div', 'provider-setup-actions');
  const add = (label, id, kind) => {
    const button = el('button', `button ${kind} small`, label);
    button.type = 'button';
    button.addEventListener('click', () => runProviderGuidance(id, guidance));
    actions.append(button);
  };
  if (guidance.action === 'retry') add('重试', 'retry', 'primary');
  else if (guidance.action === 'open-settings') add('打开模型设置', 'open-settings', 'primary');
  else if (guidance.action === 'add-model') add('添加模型', 'add-model', 'primary');
  else add('配置 Provider', 'add-provider', 'primary');
  if (guidance.secondary === 'open-config') add('打开配置文件', 'open-config', 'ghost');
  else if (guidance.secondary === 'open-settings') add('模型设置', 'open-settings', 'ghost');
  else if (guidance.secondary === 'retry') add('重试', 'retry', 'ghost');
  node.append(copy, actions);
}

function runProviderGuidance(id, guidance) {
  if (id === 'retry') { void refreshProviders(); return; }
  if (id === 'open-config') { deps.action(() => deps.api.openConfig()); return; }
  if (id === 'open-settings') { deps.openSettings('models'); return; }
  if (id === 'add-model') {
    const provider = deps.providerState.data?.providers?.find(candidate => candidate.id === guidance.providerId)
      ?? deps.providerState.data?.providers?.[0];
    if (provider) openAddModelDialog(provider);
    return;
  }
  openProviderEditor({ mode: 'add' });
}

/* --------------------------------------------------- provider settings */

function protocolLabel(protocol) {
  return ({
    openai_chat: 'OpenAI Chat',
    openai_responses: 'OpenAI Responses',
    anthropic_messages: 'Anthropic Messages',
    gemini_generate_content: 'Gemini',
  })[protocol] ?? protocol;
}

function providerErrorCard(message) {
  const card = el('div', 'settings-card provider-error-card');
  card.append(
    el('h3', undefined, '无法读取 Provider 配置'),
    el('p', undefined, message || 'Host 未能读取配置文件'),
  );
  const row = el('div', 'settings-actions');
  const retry = el('button', 'button secondary small', '重试');
  retry.type = 'button';
  retry.addEventListener('click', () => void refreshProviders());
  const open = el('button', 'button ghost small', '打开配置文件');
  open.type = 'button';
  open.addEventListener('click', () => deps.action(() => deps.api.openConfig()));
  row.append(retry, open);
  card.append(row);
  return card;
}

function renderModelSettings(content) {
  const data = deps.providerState.data;
  const models = data?.models ?? [];
  const reference = data?.resolved_default_model;
  const defaultModel = models.find(model => model.provider === reference?.provider && model.model === reference?.model);
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, '模型与 Provider'));
  content.append(head, providerDefaultCard(data, defaultModel, models));
  if (deps.providerState.status === 'error') content.append(providerErrorCard(deps.providerState.error));

  const providerHead = el('div', 'settings-page-head provider-list-head');
  providerHead.append(el('h3', undefined, '模型服务商'));
  const tools = el('div', 'settings-toolbar');
  const add = el('button', 'button primary small', '添加 Provider');
  add.type = 'button';
  add.disabled = deps.providerState.status === 'loading';
  add.addEventListener('click', () => openProviderEditor({ mode: 'add' }));
  const refresh = el('button', 'button ghost small', '刷新');
  refresh.type = 'button';
  refresh.addEventListener('click', () => void refreshProviders());
  tools.append(add, refresh);
  providerHead.append(tools);
  content.append(providerHead);
  if (!data) return;

  if (data.issues?.length && data.providers.length) {
    content.append(el('div', 'settings-note provider-issues', data.issues.join('；')));
  }
  const runtime = runtimeConfigState(data.runtime, { waitingForSession: !deps.current && deps.connectionState.state === 'connected' });
  if (runtime.canReload) content.append(providerRuntimeNote(runtime));
  if (!data.providers.length) {
    const empty = el('div', 'settings-card');
    empty.append(el('p', undefined, '添加服务商和模型后，即可开始新会话。'));
    content.append(empty);
  }
  for (const provider of data.providers) content.append(providerCard(provider, data));

  const advanced = el('details', 'provider-config-details');
  const meta = el('div', 'provider-config-meta');
  meta.append(el('span', 'provider-config-path', `配置文件：${data.config_path}${data.config_exists ? '' : '（尚未创建）'}`));
  if (!runtime.canReload) meta.append(providerRuntimeNote(runtime));
  if (models.length) {
    meta.append(el('span', undefined, '模型能力、上下文和价格来自运行时配置。可在 config.toml 的 [models.<id>] 中覆盖。'));
  }
  advanced.append(el('summary', undefined, '配置与运行时'), meta);
  content.append(advanced);
}

function providerDefaultCard(data, defaultModel, models) {
  const card = el('div', 'settings-card provider-default-card');
  const copy = el('div', 'provider-default-copy');
  copy.append(el('h3', undefined, '新会话默认模型'));
  card.append(copy);
  if (!data) {
    copy.append(el('p', undefined, deps.providerState.status === 'error' ? '无法读取默认模型。' : '正在读取模型配置…'));
    return card;
  }
  if (defaultModel) {
    const identity = el('div', 'provider-default-identity');
    identity.append(el('strong', undefined, defaultModel.model), el('span', undefined, defaultModel.provider));
    copy.append(identity);
    for (const badge of modelRouteBadges(defaultModel.effective_route)) {
      const route = el('span', 'provider-badge', badge.label);
      route.title = badge.title;
      identity.append(route);
    }
  } else if (models.length) {
    copy.append(el('p', undefined, data.default_model
      ? `已设的 ${data.default_model} 在当前环境不可用，由运行时自动选择。`
      : '尚未设定，由运行时自动选择。'));
  } else {
    copy.append(el('p', undefined, '暂无可用模型。'));
  }
  if (deps.current && models.length) copy.append(el('p', undefined, '可在输入区切换当前会话的模型。'));
  if (models.length) {
    const change = el('button', 'button secondary small provider-default-change', deps.providerBusy ? '设置中…' : (defaultModel ? '更换' : '选择'));
    change.type = 'button';
    change.disabled = Boolean(deps.providerBusy);
    change.setAttribute('aria-haspopup', 'menu');
    change.setAttribute('aria-expanded', 'false');
    change.addEventListener('click', () => openMenu({
      anchor: change, align: 'end', width: 240, className: 'provider-default-menu',
      items: models.map(model => ({
        label: model.model, badge: model.provider, title: `${model.provider}/${model.model}`,
        checked: model === defaultModel,
        onSelect: () => {
          if (model === defaultModel) change.focus();
          else void setDefaultModelFlow(model);
        },
      })),
    }));
    card.append(change);
  }
  return card;
}

function providerRuntimeNote(runtime) {
  const note = el('div', 'provider-runtime-note');
  note.append(el('span', `provider-runtime ${runtime.tone}`, runtime.text));
  if (runtime.canReload) {
    const reload = el('button', 'button ghost small', '立即重载');
    reload.type = 'button';
    reload.addEventListener('click', () => deps.action(async () => {
      const result = runtimeReloadNote(await deps.api.reloadRuntime());
      toast(result.text, { tone: result.tone === 'error' ? 'error' : 'info', holdMs: 3600 });
      await refreshProviders({ quiet: true });
    }));
    note.append(reload);
  }
  return note;
}

function providerCard(provider, data) {
  const card = el('details', 'settings-card provider-card');
  const key = `${provider.source}:${provider.id}`;
  card.open = deps.expandedProviders.has(key);
  const summary = el('summary', 'provider-card-summary');
  summary.addEventListener('click', event => {
    event.preventDefault();
    card.open = !card.open;
    if (card.open) deps.expandedProviders.add(key);
    else deps.expandedProviders.delete(key);
  });
  const head = el('span', 'provider-card-head');
  const name = el('span', 'provider-name', provider.id);
  head.append(name);
  if (data.resolved_default_model?.provider === provider.id) {
    head.append(el('span', 'provider-tag accent', '默认来源'));
  }
  if (!provider.editable) head.append(el('span', 'provider-tag', '项目配置'));
  const summaryMeta = el('span', 'provider-card-meta');
  summaryMeta.append(el('span', undefined, `${provider.model_count} 个模型`));
  const credential = el('span', `provider-credential${!provider.api_key_configured && provider.api_key_env ? ' missing' : ''}`, providerCredentialText(provider));
  summaryMeta.append(credential);
  if (deps.providerTest?.providerId === provider.id && deps.providerTest.status === 'done') {
    const result = connectionPresentation(deps.providerTest.result);
    const status = el('span', 'provider-connection-summary', result.label);
    status.dataset.tone = result.tone;
    summaryMeta.append(status);
  }
  summary.append(head, summaryMeta, iconNode('chevronDown', { size: 14, className: 'provider-card-chevron' }));
  card.append(summary);

  const details = el('div', 'provider-card-details');
  const facts = el('div', 'provider-facts');
  const base = el('span', 'provider-fact provider-endpoint', `Base URL：${provider.base_url || '未设置'}`);
  base.title = provider.base_url || '';
  facts.append(base, el('span', 'provider-tag', protocolLabel(provider.protocol)));
  details.append(facts);

  const models = (data.models ?? []).filter(model => model.provider === provider.id);
  if (models.length) {
    const list = el('div', 'provider-model-list');
    for (const model of models) {
      const row = el('div', 'provider-row provider-model-row');
      const main = el('div', 'provider-model-main');
      const name = el('span', 'provider-name', model.model);
      name.title = model.model;
      main.append(name);
      if (model.thinking) main.append(el('span', 'provider-badge', `思考：${model.thinking}`));
      // Capability, limit and price belong to the profile the runtime uses.
      // They are shown, never edited here: a false vision or price claim would
      // change what the runtime advertises or admits.
      if (model.vision) main.append(el('span', 'provider-badge', '视觉'));
      if (model.reasoning) main.append(el('span', 'provider-badge', '推理'));
      // Effective route capabilities come from the Runtime's canonical
      // model×protocol resolution; the UI never guesses them from model names.
      for (const badge of modelRouteBadges(model.effective_route)) {
        const node = el('span', 'provider-badge', badge.label);
        node.title = badge.title;
        main.append(node);
      }
      // Unknown declared capabilities run on the safe-default policy; keep
      // that distinct from a declared false so a person is not misled.
      const unknown = model.unknown_capabilities ?? [];
      if (unknown.length) {
        const badge = el('span', 'provider-badge', '能力未验证');
        badge.title = `尚未声明或发现，当前按安全默认策略运行：${unknown.join('、')}`;
        main.append(badge);
      }
      const conflicts = model.conflicts ?? [];
      if (conflicts.length) {
        const badge = el('span', 'provider-badge', '配置覆盖冲突');
        badge.title = conflicts.join('\n');
        main.append(badge);
      }
      if (Number.isFinite(model.context_window)) {
        const size = model.context_window >= 1024 * 1024
          ? `${(model.context_window / (1024 * 1024)).toFixed(model.context_window % (1024 * 1024) ? 1 : 0)}M`
          : `${Math.round(model.context_window / 1024)}K`;
        const limit = el('span', 'provider-fact', `上下文 ${size}`);
        const reliability = model.reliable_context_measured ? '已测量' : '名义上限，非测量值';
        limit.title = `可靠上下文 ${model.reliable_context ?? '未知'}（${reliability}）\n来源：${model.limits_source || '未知'}`;
        main.append(limit);
      }
      if (model.pricing) {
        const cached = model.pricing.cached_input_usd_per_mtok;
        name.title = `${model.model}\n价格 $${model.pricing.input_usd_per_mtok}/$${model.pricing.output_usd_per_mtok} 每百万${cached != null ? ` · 缓存 $${cached}` : ''}`;
      }
      row.append(main);
      if (model.default) row.append(el('span', 'provider-tag accent', '默认'));
      list.append(row);
    }
    details.append(list);
  }

  const actions = el('div', 'settings-actions provider-actions');
  const test = el('button', 'button secondary small', '测试连接');
  test.type = 'button';
  test.disabled = deps.providerTest?.status === 'running';
  test.addEventListener('click', () => void runProviderTest(provider, data));
  actions.append(test);
  if (provider.editable) {
    const addModel = el('button', 'button ghost small', '添加模型');
    addModel.type = 'button';
    addModel.addEventListener('click', () => openAddModelDialog(provider));
    const edit = el('button', 'button ghost small', '编辑');
    edit.type = 'button';
    edit.addEventListener('click', () => openProviderEditor({ mode: 'edit', provider }));
    const remove = el('button', 'button ghost small provider-danger', '移除');
    remove.type = 'button';
    remove.addEventListener('click', () => void removeProviderFlow(provider, data));
    actions.append(addModel, edit, remove);
  } else {
    actions.append(el('span', 'provider-note', '由项目配置提供，桌面不能修改'));
  }
  details.append(actions);

  if (deps.providerTest?.providerId === provider.id) {
    const line = el('div', 'provider-test');
    if (deps.providerTest.status === 'running') {
      line.dataset.tone = 'running';
      line.textContent = '正在测试连接…';
    } else {
      const view = connectionPresentation(deps.providerTest.result);
      line.dataset.tone = view.tone;
      line.textContent = `${view.label}：${view.message}`;
      if (view.retryable) {
        const retry = el('button', 'button ghost small', '重试');
        retry.type = 'button';
        retry.addEventListener('click', () => void runProviderTest(provider, data));
        line.append(' ', retry);
      }
    }
    details.append(line);
  }
  card.append(details);
  return card;
}

async function runProviderTest(provider, data) {
  if (deps.providerTest?.status === 'running') return;
  deps.providerTest = { providerId: provider.id, status: 'running' };
  deps.renderSettings();
  const models = (data.models ?? []).filter(model => model.provider === provider.id);
  const chosen = models.find(model => model.default) ?? models[0] ?? null;
  let result;
  try {
    result = await deps.api.testProvider({
      ...providerContextNow(),
      id: provider.id,
      model: chosen ? { provider: provider.id, model: chosen.model } : null,
    });
  } catch (error) {
    result = { status: 'error', message: error?.message ?? '连接测试失败' };
  }
  deps.providerTest = { providerId: provider.id, status: 'done', result };
  if (deps.$('settings-dialog').open && deps.settingsSection === 'models') deps.renderSettings();
}

async function setDefaultModelFlow(model) {
  if (deps.providerBusy) return;
  deps.providerBusy = `default:${model.provider}/${model.model}`;
  if (deps.$('settings-dialog').open) deps.renderSettings();
  try {
    const result = await deps.api.setDefaultModel({
      ...providerContextNow(),
      model: { provider: model.provider, model: model.model },
    });
    deps.providerState = { status: 'ready', data: result, error: null, context: providerContextNow(), request: deps.providerState.request };
    toast(`默认模型已设置为 ${model.provider}/${model.model}`, { tone: 'success', holdMs: 2400 });
    renderProviderSetup();
    deps.renderComposerMeta();
  } catch (error) {
    toast(`默认模型保存失败：${error?.message ?? '未知错误'}`, { tone: 'error', holdMs: 5000 });
  } finally {
    deps.providerBusy = null;
    if (deps.$('settings-dialog').open && deps.settingsSection === 'models') {
      deps.renderSettings();
      if (document.activeElement === document.body || document.activeElement === deps.$('settings-dialog')) {
        deps.$('settings-content').querySelector('.provider-default-change')?.focus({ preventScroll: true });
      }
    }
  }
}

async function removeProviderFlow(provider, data) {
  const models = (data.models ?? []).filter(model => model.provider === provider.id);
  const isDefault = models.some(model => model.default);
  const lines = [
    `将从全局配置移除 Provider ${provider.id} 及其 ${models.length} 个模型。`,
    '使用该 Provider 的已有会话将无法继续，直到重新配置。',
  ];
  if (isDefault) lines.push('默认模型会被清空；新会话将使用 Runtime 的后备模型。');
  const ok = await confirmDialog({
    title: `移除 Provider ${provider.id}？`,
    body: lines.join('\n'),
    confirm: '移除',
    danger: true,
  });
  if (!ok) return;
  try {
    const result = await deps.api.removeProvider({ ...providerContextNow(), id: provider.id });
    deps.providerTest = null;
    deps.providerState = { status: 'ready', data: result, error: null, context: providerContextNow(), request: deps.providerState.request };
    const removed = (result.removed_models ?? []).length;
    toast(`已移除 ${provider.id}${removed ? `（${removed} 个模型）` : ''}${result.default_cleared ? '；默认模型已清空' : ''}`, { tone: 'success', holdMs: 3200 });
    if (deps.$('settings-dialog').open) deps.renderSettings();
    renderProviderSetup();
    deps.renderComposerMeta();
    deps.controls();
  } catch (error) {
    toast(`移除失败：${error?.message ?? '未知错误'}`, { tone: 'error', holdMs: 5200 });
  }
}

function editorInput(value, { type = 'text', placeholder = '', disabled = false, maxLength = 2048, list = null } = {}) {
  const input = el('input', 'provider-editor-input');
  input.type = type;
  input.value = value ?? '';
  input.placeholder = placeholder;
  input.disabled = disabled;
  input.maxLength = maxLength;
  input.autocomplete = 'off';
  input.spellcheck = false;
  if (list) input.setAttribute('list', list);
  return input;
}

function editorSelect(options, value, { disabled = false } = {}) {
  const select = el('select', 'provider-editor-input');
  select.disabled = disabled;
  for (const [key, label] of options) {
    const option = el('option', undefined, label);
    option.value = key;
    select.append(option);
  }
  select.value = value;
  return select;
}

function editorField(label, control, hint) {
  const row = el('label', 'provider-editor-row');
  row.append(el('span', 'provider-editor-label', label));
  const body = el('span', 'provider-editor-control');
  body.append(control);
  if (hint) body.append(el('small', 'provider-editor-hint', hint));
  row.append(body);
  return row;
}

function editorCaption(text) {
  return el('div', 'provider-editor-caption', text);
}

function discoveredModelField(modelSelect) {
  const row = editorField('模型列表', modelSelect);
  row.classList.add('provider-model-list-field');
  row.hidden = true;
  return row;
}

function providerModelEntry(modelInput, discoverButton) {
  const row = el('div', 'provider-model-entry');
  row.append(editorField('模型 ID', modelInput), discoverButton);
  return row;
}

function providerEditorDialog({ title, body, saveLabel, onSave }) {
  const dialog = el('dialog', 'modal provider-editor');
  dialog.setAttribute('aria-label', title);
  const card = el('form', 'modal-card provider-editor-card');
  card.addEventListener('submit', event => event.preventDefault());
  const head = el('div', 'modal-head');
  head.append(el('h2', undefined, title));
  const close = iconButton('close', '关闭', { size: 16, tooltip: '关闭' });
  head.append(close);
  const error = el('p', 'provider-editor-error');
  error.hidden = true;
  error.setAttribute('role', 'alert');
  const actions = el('div', 'modal-actions');
  const cancel = el('button', 'button secondary', '取消');
  cancel.type = 'button';
  const save = el('button', 'button primary', saveLabel);
  save.type = 'button';
  actions.append(cancel, save);
  card.append(head, body, error, actions);
  dialog.append(card);
  document.body.append(dialog);
  const closeEditor = () => dialog.close();
  close.addEventListener('click', closeEditor);
  cancel.addEventListener('click', closeEditor);
  save.addEventListener('click', () => onSave({ error, save, close: closeEditor }));
  openDialog(dialog, {
    // The settings page may have re-rendered behind the dialog; focus the
    // still-live control instead of leaving it on a removed node.
    returnFocus: () => (deps.$('settings-dialog')?.open ? deps.$('settings-close') : deps.$('message')),
    removeOnClose: true,
  });
  return { dialog, save, error };
}

function openProviderEditor({ mode = 'add', provider = null } = {}) {
  if (mode === 'edit' && !provider) return;
  const presets = deps.providerState.data?.presets ?? [];
  const editing = mode === 'edit';
  const originalBaseUrl = editing ? provider.base_url : '';
  const body = el('div', 'provider-editor-body provider-editor-compact');

  const presetSelect = editing ? null : editorSelect(
    [['custom', '自定义 Provider'], ...presets.map(preset => [preset.id, preset.label])],
    presets[0]?.id ?? 'custom',
  );
  const idInput = editorInput(editing ? provider.id : '', { placeholder: '例如 bigmodel', maxLength: 64, disabled: editing });
  const protocolSelect = editorSelect([
    ['openai_chat', 'OpenAI Chat'],
    ['openai_responses', 'OpenAI Responses'],
    ['anthropic_messages', 'Anthropic Messages'],
    ['gemini_generate_content', 'Gemini Generate Content'],
  ], editing ? provider.protocol : 'openai_chat');
  presetSelect?.setAttribute('aria-label', 'Provider 预设');
  idInput.setAttribute('aria-label', 'Provider ID');
  protocolSelect.setAttribute('aria-label', '接口协议');
  const baseInput = editorInput(editing ? provider.base_url : '', { placeholder: 'https://api.example.com/v1', maxLength: 2048 });
  baseInput.setAttribute('aria-label', 'Base URL');
  const keyInput = editorInput('', {
    type: 'password',
    maxLength: 16 * 1024,
    placeholder: editing
      ? (provider.api_key_configured
        ? (provider.key_source === 'environment' ? '当前使用环境变量（留空保持不变）' : '已保存密钥（留空保持不变）')
        : '粘贴 API Key（留空保持不变）')
      : '粘贴 API Key',
  });
  keyInput.setAttribute('aria-label', 'API Key');
  const envInput = editorInput(editing ? (provider.api_key_env ?? '') : '', { placeholder: '可选，例如 BIGMODEL_API_KEY', maxLength: 128 });
  envInput.setAttribute('aria-label', '环境变量名');
  const advanced = el('details', 'provider-editor-advanced');
  const advancedFields = el('div', 'provider-editor-fields');
  advanced.append(el('summary', undefined, '高级'), advancedFields);
  const consoleLink = el('a', 'provider-editor-console');
  consoleLink.target = '_blank';
  consoleLink.rel = 'noreferrer';
  consoleLink.hidden = true;
  consoleLink.textContent = '获取 API Key';

  const modelSelect = editorSelect([], null);
  modelSelect.hidden = true;
  modelSelect.setAttribute('aria-label', '模型列表');
  const modelListRow = discoveredModelField(modelSelect);
  modelSelect.addEventListener('change', () => { if (modelSelect.value) modelInput.value = modelSelect.value; });
  const modelInput = editorInput('', { placeholder: '例如 glm-5.3', maxLength: 128, list: 'provider-model-options' });
  modelInput.setAttribute('aria-label', '模型 ID');
  const modelOptions = el('datalist');
  modelOptions.id = 'provider-model-options';
  const contextInput = editorInput('', { type: 'number', placeholder: '例如 131072', maxLength: 12 });
  contextInput.min = '1024';
  contextInput.max = '16777216';
  contextInput.setAttribute('aria-label', '上下文窗口');
  const discoverButton = el('button', 'button secondary small', '获取模型');
  discoverButton.type = 'button';
  const discoverStatus = el('span', 'provider-discover-status');
  discoverStatus.setAttribute('role', 'status');
  const modelSection = el('div', 'provider-editor-fields');
  modelSection.append(
    editorCaption('模型'),
    providerModelEntry(modelInput, discoverButton),
    modelListRow,
    discoverStatus,
    modelOptions,
  );
  const connectionFields = el('div', 'provider-editor-fields provider-editor-connection');
  connectionFields.append(
    editorCaption('连接'),
    editorField('Provider ID', idInput),
    editorField('接口协议', protocolSelect),
    editorField('Base URL', baseInput),
  );
  const credentialCaption = editorCaption('凭据');
  const keyField = el('div', 'provider-editor-key');
  keyField.append(editorField('API Key', keyInput), consoleLink);
  if (!editing) {
    body.append(editorField('Provider 预设', presetSelect));
    advancedFields.append(editorField('上下文窗口', contextInput, '未知模型可填写，留空使用默认值。'));
  }
  advancedFields.append(editorField('环境变量名', envInput, '已保存的 API Key 优先。'));
  body.append(connectionFields, credentialCaption, keyField);
  if (!editing) body.append(modelSection);
  body.append(advanced);

  let discovery = 0;
  function clearDiscovery() {
    discovery += 1;
    modelOptions.replaceChildren();
    modelSelect.replaceChildren();
    modelSelect.hidden = true;
    modelListRow.hidden = true;
    discoverButton.disabled = false;
    discoverStatus.textContent = '';
    delete discoverStatus.dataset.tone;
  }

  let choice = null;
  if (!editing) {
    const draftFields = [idInput, protocolSelect, baseInput, modelInput, contextInput, envInput];
    const drafts = new Map();
    const choosePreset = () => {
      const next = presetSelect.value;
      if (choice === next) return;
      if (choice !== null) {
        drafts.set(choice, draftFields.map(field => field.value));
        keyInput.value = '';
        clearDiscovery();
      }
      choice = next;
      const preset = presets.find(candidate => candidate.id === next);
      const values = drafts.get(next) ?? [
        preset?.id ?? '', preset?.protocol ?? 'openai_chat', preset?.base_url ?? '',
        preset?.suggested_model ?? '', '', '',
      ];
      draftFields.forEach((field, index) => { field.value = values[index]; });
      if (preset) advancedFields.prepend(connectionFields);
      else body.insertBefore(connectionFields, credentialCaption);
      consoleLink.hidden = !preset?.console_url;
      if (preset?.console_url) consoleLink.href = preset.console_url;
      else consoleLink.removeAttribute('href');
    };
    presetSelect.addEventListener('change', choosePreset);
    choosePreset();
    for (const field of [idInput, protocolSelect, baseInput, keyInput, envInput]) {
      field.addEventListener('input', clearDiscovery);
    }
  }

  const { dialog, error: saveErrorNode } = providerEditorDialog({
    title: editing ? `编辑 Provider ${provider.id}` : '添加 Provider',
    body,
    saveLabel: '保存',
    onSave: async ({ error: errorNode, save: saveButton, close }) => {
      const modelId = modelInput.value.trim();
      if (!editing && !modelId) {
        errorNode.textContent = '请选择或填写一个模型 ID';
        errorNode.hidden = false;
        return;
      }
      // The preset already supplies the model facts; the context field is
      // only sent when the person explicitly entered an override.
      const contextWindow = contextInput.value.trim() === '' ? null : Number(contextInput.value);
      const draftModels = editing ? [] : [{ id: modelId, context_window: contextWindow }];
      const surfaceError = providerFormError({
        mode,
        id: idInput.value,
        protocol: protocolSelect.value,
        baseUrl: baseInput.value,
        apiKey: keyInput.value,
        apiKeyEnv: envInput.value.trim(),
        models: draftModels,
      });
      if (surfaceError) {
        if (!contextInput.validity.valid) advanced.open = true;
        errorNode.textContent = surfaceError;
        errorNode.hidden = false;
        return;
      }
      const baseUrl = editing && baseInput.value.trim() === originalBaseUrl ? null : baseInput.value.trim();
      const request = {
        id: idInput.value.trim(),
        protocol: protocolSelect.value,
        base_url: baseUrl,
        api_key_env: envInput.value.trim(),
        api_key: keyInput.value ? keyInput.value : null,
        models: draftModels,
      };
      saveButton.disabled = true;
      saveButton.textContent = '正在保存…';
      errorNode.hidden = true;
      try {
        const result = await deps.api.saveProvider({ ...providerContextNow(), mode, provider: request });
        keyInput.value = '';
        // A prior connection result described the configuration that just
        // changed; it is no longer evidence for the new one.
        deps.providerTest = null;
        deps.providerState = { status: 'ready', data: result, error: null, context: providerContextNow(), request: deps.providerState.request };
        close();
        toast(editing ? `Provider ${request.id} 已更新` : `Provider ${request.id} 已添加`, { tone: 'success', holdMs: 2600 });
        renderProviderSetup();
        deps.renderComposerMeta();
        if (deps.$('settings-dialog').open) deps.renderSettings();
        deps.controls();
      } catch (saveError) {
        errorNode.textContent = saveError?.message ?? '保存失败';
        errorNode.hidden = false;
        saveButton.disabled = false;
        saveButton.textContent = '保存';
      }
    },
  });
  dialog.addEventListener('close', () => { keyInput.value = ''; clearDiscovery(); }, { once: true });

  discoverButton.addEventListener('click', async () => {
    saveErrorNode.hidden = true;
    const surfaceError = providerFormError({
      mode: 'add',
      id: idInput.value || 'draft',
      protocol: protocolSelect.value,
      baseUrl: baseInput.value,
      apiKey: keyInput.value,
      apiKeyEnv: envInput.value.trim(),
      models: [{ id: 'probe', context_window: null }],
    });
    if (surfaceError) {
      discoverStatus.textContent = surfaceError;
      discoverStatus.dataset.tone = 'error';
      return;
    }
    discoverButton.disabled = true;
    discoverStatus.textContent = '正在连接 Provider 并读取模型…';
    discoverStatus.dataset.tone = 'running';
    const request = ++discovery;
    try {
      const result = await deps.api.listProviderModels({
        ...providerContextNow(),
        id: null,
        provider: {
          id: idInput.value.trim() || 'draft',
          protocol: protocolSelect.value,
          base_url: baseInput.value.trim(),
          api_key_env: envInput.value.trim() || null,
          api_key: keyInput.value ? keyInput.value : null,
        },
      });
      if (request !== discovery) return;
      const view = connectionPresentation(result);
      if (result.status === 'ok') {
        const suggestedModel = presets.find(candidate => candidate.id === (editing ? provider.id : choice))?.suggested_model ?? '';
        const selection = listingModelSelection({
          models: view.models,
          suggestedModel,
          currentValue: modelInput.value,
        });
        modelOptions.replaceChildren();
        modelSelect.replaceChildren();
        modelSelect.append(el('option', undefined, '选择一个模型'));
        for (const model of view.models) {
          const label = model === suggestedModel ? `${model}（推荐）` : model;
          const option = el('option', undefined, label);
          option.value = model;
          modelOptions.append(option);
          modelSelect.append(option.cloneNode(true));
        }
        modelSelect.hidden = view.models.length === 0;
        modelListRow.hidden = modelSelect.hidden;
        modelSelect.value = view.models.includes(suggestedModel) ? suggestedModel : '';
        modelInput.value = selection.value;
        const truncatedNote = result.truncated ? '（仅显示前 2000 个）' : '';
        discoverStatus.textContent = `${selection.notice}${truncatedNote}`;
        discoverStatus.dataset.tone = selection.tone;
      } else {
        discoverStatus.textContent = view.message;
        discoverStatus.dataset.tone = view.tone;
      }
    } catch (discoverError) {
      if (request !== discovery) return;
      discoverStatus.textContent = discoverError?.message ?? '读取模型失败';
      discoverStatus.dataset.tone = 'error';
    } finally {
      if (request === discovery) discoverButton.disabled = false;
    }
  });
}

function openAddModelDialog(provider) {
  if (!provider) return;
  const body = el('div', 'provider-editor-body provider-editor-compact');
  const modelSelect = editorSelect([], null);
  modelSelect.hidden = true;
  const modelInput = editorInput('', { placeholder: '例如 glm-5.3', maxLength: 128, list: 'add-model-options' });
  modelInput.setAttribute('aria-label', '模型 ID');
  modelSelect.setAttribute('aria-label', '模型列表');
  const modelListRow = discoveredModelField(modelSelect);
  const modelOptions = el('datalist');
  modelOptions.id = 'add-model-options';
  const contextInput = editorInput('', { type: 'number', placeholder: '例如 131072', maxLength: 12 });
  contextInput.min = '1024';
  contextInput.max = '16777216';
  contextInput.setAttribute('aria-label', '上下文窗口');
  const discoverButton = el('button', 'button secondary small', '获取模型');
  discoverButton.type = 'button';
  const discoverStatus = el('span', 'provider-discover-status');
  discoverStatus.setAttribute('role', 'status');
  const advanced = el('details', 'provider-editor-advanced');
  const advancedFields = el('div', 'provider-editor-fields');
  advancedFields.append(editorField('上下文窗口', contextInput, '未知模型可填写，留空使用默认值。'));
  advanced.append(el('summary', undefined, '高级'), advancedFields);
  modelSelect.addEventListener('change', () => { if (modelSelect.value) modelInput.value = modelSelect.value; });
  body.append(
    editorCaption('模型'),
    providerModelEntry(modelInput, discoverButton),
    modelListRow,
    discoverStatus,
    modelOptions,
    advanced,
  );
  const { dialog, error: saveErrorNode } = providerEditorDialog({
    title: `为 ${provider.id} 添加模型`,
    body,
    saveLabel: '添加',
    onSave: async ({ error: errorNode, save: saveButton, close }) => {
      const id = modelInput.value.trim();
      const context = contextInput.value.trim() === '' ? null : Number(contextInput.value);
      const formError = providerFormError({
        mode: 'add',
        id: provider.id,
        protocol: provider.protocol,
        baseUrl: provider.base_url,
        apiKey: null,
        apiKeyEnv: provider.api_key_env ?? '',
        models: [{ id, context_window: context }],
      });
      if (formError) {
        if (!contextInput.validity.valid) advanced.open = true;
        errorNode.textContent = formError;
        errorNode.hidden = false;
        return;
      }
      saveButton.disabled = true;
      saveButton.textContent = '正在添加…';
      errorNode.hidden = true;
      try {
        const result = await deps.api.saveProvider({
          ...providerContextNow(),
          mode: 'edit',
          provider: {
            id: provider.id,
            protocol: provider.protocol,
            base_url: null,
            api_key_env: provider.api_key_env ?? '',
            api_key: null,
            models: [{ id, context_window: context }],
          },
        });
        deps.providerTest = null;
        deps.providerState = { status: 'ready', data: result, error: null, context: providerContextNow(), request: deps.providerState.request };
        close();
        toast(`模型 ${id} 已添加`, { tone: 'success', holdMs: 2400 });
        if (deps.$('settings-dialog').open) deps.renderSettings();
        renderProviderSetup();
      } catch (saveError) {
        errorNode.textContent = saveError?.message ?? '添加失败';
        errorNode.hidden = false;
        saveButton.disabled = false;
        saveButton.textContent = '添加';
      }
    },
  });
  discoverButton.addEventListener('click', async () => {
    saveErrorNode.hidden = true;
    discoverButton.disabled = true;
    discoverStatus.textContent = '正在读取模型列表…';
    discoverStatus.dataset.tone = 'running';
    try {
      const result = await deps.api.listProviderModels({ ...providerContextNow(), id: provider.id, provider: null });
      if (!dialog.open) return;
      const view = connectionPresentation(result);
      if (result.status === 'ok') {
        modelOptions.replaceChildren();
        modelSelect.replaceChildren();
        modelSelect.append(el('option', undefined, '选择一个模型'));
        for (const model of view.models) {
          const option = el('option', undefined, model);
          option.value = model;
          modelOptions.append(option);
          modelSelect.append(option.cloneNode(true));
        }
        modelSelect.hidden = view.models.length === 0;
        modelListRow.hidden = modelSelect.hidden;
        discoverStatus.textContent = `已读取 ${view.models.length} 个模型`;
        discoverStatus.dataset.tone = 'success';
      } else {
        discoverStatus.textContent = view.message;
        discoverStatus.dataset.tone = view.tone;
      }
    } catch (discoverError) {
      discoverStatus.textContent = discoverError?.message ?? '读取模型失败';
      discoverStatus.dataset.tone = 'error';
    } finally {
      discoverButton.disabled = false;
    }
  });
}
  return {
    refreshProviders,
    ensureProviderState,
    providerConfigurationBlocksStart,
    providerSetupMessage,
    renderProviderSetup,
    renderModelSettings,
    editorSelect,
    editorField,
    providerEditorDialog,
    openProviderEditor,
  };
}