// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: skills.
// Factory with explicit live-binding accessors passed through `deps`.
import { commandEnvelope } from './state.mjs';
import { el, toast, wireTabs } from './ui.mjs';
import {
  skillStatusView, skillStatusDetail, skillScopeLabel, skillSourceLabel, skillSlashName, skillListAnswer, skillDetailAnswer, skillSections,
  skillBundledFiles, skillFlags,
} from './skills-settings.mjs';
export function createSkillsModule(deps) {
/* --------------------------------------------------------------- skills */

// The Skills projection is one runtime answer per selected session. Both the
// settings page and the composer's slash catalog read it, so the two surfaces
// cannot disagree about what exists or whether it is usable.

function emptySkillRead(owner) {
  return { owner, status: 'idle', data: null, error: null, id: null, at: 0 };
}

const SKILL_QUIET_REFRESH_MS = 5000;

function requestHomeSkills({ force = false } = {}) {
  if (deps.current?.session.id) return;
  const key = deps.selection?.id ?? '';
  if (!force && deps.homeSkills.key === key && deps.homeSkills.status === 'pending') return;
  if (!force && deps.homeSkills.key === key && (deps.homeSkills.status === 'ready' || deps.homeSkills.status === 'failed') && Date.now() - deps.homeSkills.at < SKILL_QUIET_REFRESH_MS) return;
  const keep = deps.homeSkills.key === key ? deps.homeSkills.skills : [];
  deps.homeSkills = { key, status: 'pending', skills: keep, at: deps.homeSkills.at };
  deps.api.skillCatalog(key || null).then(result => {
    if (deps.current?.session.id || (deps.selection?.id ?? '') !== key) return;
    deps.homeSkills = {
      key,
      status: 'ready',
      skills: Array.isArray(result?.skills) ? result.skills : [],
      at: Date.now(),
    };
    deps.refreshCommandMenu();
  }).catch(error => {
    if ((deps.selection?.id ?? '') !== key) return;
    deps.homeSkills = { key, status: 'failed', skills: [], at: Date.now() };
    toast(error?.message ?? '无法读取技能', { tone: 'warning', holdMs: 4000 });
  });
}

function requestSkills({ quiet = false, force = false } = {}) {
  if (!deps.current) return;
  const owner = deps.current.session.id;
  if (deps.skillRead?.owner !== owner) deps.skillRead = emptySkillRead(owner);
  if (!force && deps.skillRead.status === 'pending' && deps.skillRead.id) return;
  // A failed read is not retried by every repaint; the page's 刷新 button and
  // the next explicit action ask again.
  if (!force && deps.skillRead.status === 'unknown') return;
  if (quiet && !force && deps.skillRead.status === 'confirmed' && Date.now() - deps.skillRead.at < SKILL_QUIET_REFRESH_MS) return;
  const id = crypto.randomUUID();
  deps.skillRead = { ...deps.skillRead, status: 'pending', id, error: null };
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') paintSkills();
  deps.api.deliver(commandEnvelope(owner, { type: 'list_skills', session_id: owner, query_id: id }, deps.current.session.last_sequence ?? 0))
    .then(result => {
      if (!result?.ok) throw new Error(result?.error?.message ?? 'Runtime 拒绝了技能查询');
    })
    .catch(error => {
      if (deps.skillRead?.owner !== owner || deps.skillRead?.id !== id) return;
      deps.skillRead = { ...deps.skillRead, status: 'unknown', error: error.message };
      paintSkills();
    });
}

function selectSkill(name) {
  const owner = deps.current?.session.id;
  if (!owner) return;
  const id = crypto.randomUUID();
  deps.skillDetail = { owner, name, id, status: 'pending', data: null, error: null };
  paintSkills();
  deps.api.deliver(commandEnvelope(owner, { type: 'get_skill', session_id: owner, name, query_id: id }, deps.current.session.last_sequence ?? 0))
    .then(result => {
      if (!result?.ok) throw new Error(result?.error?.message ?? 'Runtime 拒绝了技能详情查询');
    })
    .catch(error => {
      if (deps.skillDetail?.owner !== owner || deps.skillDetail?.id !== id) return;
      deps.skillDetail = { ...deps.skillDetail, status: 'failed', error: error.message };
      paintSkills();
    });
}

function consumeSkillEvent(frame) {
  const owner = deps.current?.session.id;
  if (!owner) return false;
  const list = skillListAnswer(frame, owner);
  if (list && deps.skillRead?.owner === owner && deps.skillRead.id === list.queryId) {
    deps.skillRead = { ...deps.skillRead, status: 'confirmed', data: list, error: null, at: Date.now() };
    paintSkills();
    // The menu may be open while discovery finishes; rebuild its candidates
    // from the same answer instead of leaving a stale empty list.
    deps.refreshCommandMenu();
    deps.renderConversation();
    return true;
  }
  const detail = skillDetailAnswer(frame, owner);
  if (detail && deps.skillDetail?.owner === owner && deps.skillDetail.id === detail.queryId) {
    deps.skillDetail = {
      ...deps.skillDetail,
      status: detail.error ? 'failed' : 'confirmed',
      data: detail.skill,
      error: detail.error,
    };
    paintSkills();
    return true;
  }
  return false;
}

function consumeReviewEvent(frame) {
  const owner = deps.current?.session?.id;
  if (!owner || frame?.event !== 'runtime') return false;
  const data = frame.data;
  const type = String(data?.type ?? '');
  if (!type.startsWith('review_') || frame.session_id !== owner) return false;
  if (type === 'review_scopes_loaded') {
    if (!deps.reviewFacts || deps.reviewFacts.owner !== owner || deps.reviewFacts.id !== data.query_id) return true;
    if (deps.reviewFacts.timer) clearTimeout(deps.reviewFacts.timer);
    const facts = data.facts ?? {};
    // The recommendation is only valid for the workspace it was read from.
    deps.reviewFacts = { owner, id: data.query_id, status: 'confirmed', facts, error: null, timer: null };
    deps.paintReviewDialog();
    return true;
  }
  if (type === 'review_report_loaded') {
    for (const [queryId, pending] of deps.reviewReportQueries) {
      if (pending.owner !== owner || pending.reviewId !== data.report?.summary?.id) continue;
      clearTimeout(pending.timer);
      deps.reviewReportQueries.delete(queryId);
    }
    return false; // the report itself is applied to the conversation state
  }
  if (type === 'review_history_loaded') {
    // One outstanding index query at a time: an answer to a superseded query
    // is not applied, so two session opens cannot interleave.
    if (!deps.reviewHistoryQueryId || data.query_id !== deps.reviewHistoryQueryId) return true;
    deps.reviewHistoryQueryId = null;
    return false; // reconciled into the conversation state by applyEvent
  }
  if (type === 'review_scope_required') {
    // Only a bare/auto request reaches this. The words the person typed ride
    // along; the dialog re-issues the same focus against a chosen object.
    deps.openReviewDialog({ focus: String(data.focus ?? '') });
    return true;
  }
  return false;
}

function paintSkills() {
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
}

/** A session change invalidates every projected row: a Skill is resolved for
 *  one workspace and one trust store view, never carried across. */
function resetSkillsForSessionChange() {
  deps.skillRead = null;
  deps.skillDetail = null;
  if (deps.current) requestSkills({ quiet: true });
}

function searchFormFromData(data) {
  return {
    enabled: data.configured ? true : false,
    provider: data.provider ?? 'deepseek',
    apiKey: '',
    clearApiKey: false,
    apiKeyEnv: data.api_key_env ?? '',
    baseUrl: data.base_url ?? '',
    maxResults: data.max_results ?? 5,
    timeoutMs: data.timeout_ms ?? 15000,
  };
}

async function refreshSearchSettings() {
  const request = ++deps.searchState.request;
  deps.searchState = { ...deps.searchState, status: 'loading', error: null, request };
  try {
    const data = await deps.api.searchSettings();
    if (request !== deps.searchState.request) return;
    deps.searchState = { status: 'ready', data, error: null, request };
    if (!deps.searchForm) deps.searchForm = searchFormFromData(data);
  } catch (error) {
    if (request !== deps.searchState.request) return;
    deps.searchState = { status: 'error', data: null, error: error?.message ?? '无法读取搜索设置', request };
  }
  if (deps.$('settings-dialog').open && deps.settingsSection === 'search') deps.renderSettings();
}

function searchKeyState(data) {
  if (deps.searchForm?.clearApiKey) return '保存后将清除已存储的 Key';
  if (data.api_key_configured) return '已在配置文件中保存（不会回显）';
  if (data.env_present) return `桌面端已读取环境变量 ${data.api_key_env}`;
  if (data.configured && data.api_key_env) {
    return `桌面端未读取到环境变量 ${data.api_key_env}。Runtime 缺少搜索凭据时不会提供网页搜索工具。可在这里填写并保存搜索 API Key。`;
  }
  return '启用网页搜索后可填写 API Key，或使用已设置的环境变量。';
}

function searchNumberInput(value, min, max, label, onChange) {
  const input = el('input', 'settings-input search-number');
  input.type = 'number';
  input.min = String(min);
  input.max = String(max);
  input.step = '1';
  input.value = String(value);
  input.setAttribute('aria-label', label);
  input.addEventListener('change', () => {
    const number = Number(input.value);
    if (!Number.isInteger(number) || number < min || number > max) {
      toast(`${label}必须在 ${min}–${max} 之间`, { tone: 'error', holdMs: 3200 });
      input.value = String(value);
      return;
    }
    onChange(number);
  });
  return input;
}

function renderSearchSettings(content) {
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, '网页搜索'));
  content.append(head);
  content.append(el(
    'p',
    'settings-lead',
    '未启用时 Agent 没有 web_search。启用后请求发往所选服务，保存时写入全局 config.toml 并通知 Runtime 重新加载。',
  ));
  if (deps.searchState.status !== 'ready') {
    if (deps.searchState.status === 'error') {
      content.append(el('div', 'settings-note', `读取搜索设置失败：${deps.searchState.error}`));
      const retry = el('button', 'button ghost small', '重试');
      retry.type = 'button';
      retry.addEventListener('click', () => refreshSearchSettings());
      content.append(retry);
    } else {
      content.append(el('div', 'settings-note', '正在读取搜索设置…'));
      if (deps.searchState.status === 'idle') void refreshSearchSettings();
    }
    return;
  }
  const data = deps.searchState.data;
  if (!deps.searchForm) deps.searchForm = searchFormFromData(data);
  const form = deps.searchForm;
  const group = el('div', 'settings-group');
  group.append(deps.settingRow(
    '启用网页搜索',
    '关闭后 Agent 不再获得 web_search。',
    deps.switchControl(form.enabled, value => {
      form.enabled = value;
      deps.renderSettings();
    }, { label: '启用网页搜索' }),
  ));
  const providerOptions = data.defaults.map(item => ({ value: item.id, label: item.label }));
  group.append(deps.settingRow(
    '搜索服务',
    '与对话模型无关。换服务需要对应的 Key。',
    deps.menuControl(form.provider, providerOptions, value => {
      form.provider = value;
      deps.renderSettings();
    }, { disabled: !form.enabled, label: '搜索服务' }),
  ));
  const keyWrap = el('div', 'search-key');
  const keyInput = el('input', 'settings-input');
  keyInput.type = 'password';
  keyInput.autocomplete = 'off';
  keyInput.spellcheck = false;
  keyInput.maxLength = 16384;
  keyInput.placeholder = data.api_key_configured || data.env_present ? '输入新 Key 以替换' : '输入 API Key';
  keyInput.disabled = !form.enabled || form.clearApiKey;
  keyInput.value = form.apiKey;
  keyInput.setAttribute('aria-label', '搜索 API Key');
  keyInput.addEventListener('input', () => { form.apiKey = keyInput.value; });
  keyWrap.append(keyInput);
  if (data.api_key_configured && !form.clearApiKey) {
    const clear = el('button', 'button ghost small', '清除已保存的 Key');
    clear.type = 'button';
    clear.disabled = !form.enabled;
    clear.addEventListener('click', () => {
      form.clearApiKey = true;
      form.apiKey = '';
      deps.renderSettings();
    });
    keyWrap.append(clear);
  }
  group.append(deps.settingRow('API Key', searchKeyState(data), keyWrap));
  const advanced = el('details', 'search-advanced');
  if (form.advancedOpen) advanced.open = true;
  advanced.addEventListener('toggle', () => { form.advancedOpen = advanced.open; });
  advanced.append(el('summary', undefined, '高级设置'));
  advanced.append(deps.settingRow('Key 环境变量', '留空使用所选服务的默认变量；保存在配置里的 Key 优先于环境变量。', (() => {
    const input = el('input', 'settings-input');
    input.value = form.apiKeyEnv;
    input.maxLength = 256;
    input.disabled = !form.enabled;
    input.setAttribute('aria-label', 'Key 环境变量');
    input.addEventListener('input', () => { form.apiKeyEnv = input.value.trim(); });
    return input;
  })()));
  advanced.append(deps.settingRow('API 地址', '留空使用所选服务的默认地址；只接受 http(s) URL。', (() => {
    const input = el('input', 'settings-input');
    input.value = form.baseUrl;
    input.maxLength = 2048;
    input.disabled = !form.enabled;
    input.placeholder = data.defaults.find(item => item.id === form.provider)?.base_url ?? '';
    input.setAttribute('aria-label', 'API 地址');
    input.addEventListener('input', () => { form.baseUrl = input.value.trim(); });
    return input;
  })()));
  advanced.append(deps.settingRow('结果数量', '每次搜索最多返回的来源数（1–50）。', searchNumberInput(form.maxResults, 1, 50, '结果数量', value => { form.maxResults = value; })));
  advanced.append(deps.settingRow('超时（毫秒）', '单次搜索请求的超时（1–600000）。', searchNumberInput(form.timeoutMs, 1, 600000, '超时', value => { form.timeoutMs = value; })));
  group.append(advanced);
  const saveRow = el('div', 'search-save-row');
  if (deps.searchSaveNote) saveRow.append(el('span', `search-save-note ${deps.searchSaveNote.tone ?? ''}`, deps.searchSaveNote.text));
  const save = el('button', 'button primary', deps.searchSaving ? '正在保存…' : '保存搜索设置');
  save.type = 'button';
  save.disabled = deps.searchSaving;
  save.addEventListener('click', () => saveSearchSettings());
  saveRow.append(save);
  group.append(saveRow);
  content.append(group);
}

async function saveSearchSettings() {
  if (deps.searchSaving || !deps.searchForm) return;
  const form = deps.searchForm;
  if (form.enabled && !form.provider) { toast('请选择搜索服务', { tone: 'error', holdMs: 3000 }); return; }
  if (form.enabled && !form.apiKey && !form.clearApiKey && !form.apiKeyEnv && !deps.searchState.data?.api_key_configured && !deps.searchState.data?.env_present) {
    toast('请填写 API Key 或 Key 环境变量', { tone: 'error', holdMs: 3600 });
    return;
  }
  deps.searchSaving = true;
  deps.searchSaveNote = { text: '正在写入配置…', tone: '' };
  deps.renderSettings();
  try {
    const payload = { enabled: form.enabled };
    if (form.enabled) {
      payload.provider = form.provider;
      payload.api_key = form.apiKey ? form.apiKey : null;
      payload.clear_api_key = form.clearApiKey;
      payload.api_key_env = form.apiKeyEnv;
      payload.base_url = form.baseUrl;
      payload.max_results = form.maxResults;
      payload.timeout_ms = form.timeoutMs;
    }
    const result = await deps.api.saveSearch(payload);
    deps.searchState = { status: 'ready', data: result, error: null, request: deps.searchState.request };
    deps.searchForm = searchFormFromData(result);
    deps.searchForm.advancedOpen = form.advancedOpen;
    const reload = result.runtime_reload ?? {};
    if (reload.requested) deps.searchSaveNote = { text: '已保存，Runtime 已请求重新加载；下一回合生效。', tone: 'ok' };
    else if (reload.reason === 'no_runtime') deps.searchSaveNote = { text: '已保存；当前没有运行中的 Runtime，下次启动时生效。', tone: 'ok' };
    else if (reload.reason === 'request_failed') deps.searchSaveNote = { text: `已保存；Runtime 重载请求失败：${reload.message ?? '未知原因'}`, tone: 'error' };
    else deps.searchSaveNote = { text: '已保存。', tone: 'ok' };
    toast('搜索设置已保存', { tone: 'success', holdMs: 1800 });
  } catch (error) {
    deps.searchSaveNote = { text: `保存失败：${error?.message ?? '未知错误'}`, tone: 'error' };
    toast('搜索设置保存失败', { tone: 'error', holdMs: 3800 });
  } finally {
    deps.searchSaving = false;
    if (deps.$('settings-dialog').open && deps.settingsSection === 'search') deps.renderSettings();
  }
}

async function refreshAgentOptions() {
  const request = ++deps.agentOptionsState.request;
  deps.agentOptionsState = { ...deps.agentOptionsState, status: 'loading', error: null, request };
  try {
    const data = await deps.api.agentOptions();
    if (request !== deps.agentOptionsState.request) return;
    deps.agentOptionsState = { status: 'ready', data, error: null, request };
    if (!deps.agentOptionsForm) deps.agentOptionsForm = { ...data };
  } catch (error) {
    if (request !== deps.agentOptionsState.request) return;
    deps.agentOptionsState = { status: 'error', data: null, error: error?.message ?? '无法读取执行选项', request };
  }
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
}

async function saveAgentOptions() {
  if (deps.agentOptionsSaving || !deps.agentOptionsForm) return;
  deps.agentOptionsSaving = true;
  deps.agentOptionsNote = { text: '正在保存…', tone: '' };
  deps.renderSettings();
  try {
    const result = await deps.api.saveAgentOptions({ ...deps.agentOptionsForm });
    deps.agentOptionsState = { status: 'ready', data: result, error: null, request: deps.agentOptionsState.request };
    deps.agentOptionsForm = {
      delegation: result.delegation,
      co_author: result.co_author,
      prompt_suggestions: result.prompt_suggestions,
      away_summary: result.away_summary,
    };
    const reload = result.runtime_reload ?? {};
    if (reload.requested) deps.agentOptionsNote = { text: '已保存，Runtime 已请求重新加载；下一回合生效。', tone: 'ok' };
    else if (reload.reason === 'no_runtime') deps.agentOptionsNote = { text: '已保存；当前没有运行中的 Runtime，下次启动时生效。', tone: 'ok' };
    else if (reload.reason === 'request_failed') deps.agentOptionsNote = { text: `已保存；Runtime 重载请求失败：${reload.message ?? '未知原因'}`, tone: 'error' };
    else deps.agentOptionsNote = { text: '已保存。', tone: 'ok' };
    toast('执行选项已保存', { tone: 'success', holdMs: 1600 });
  } catch (error) {
    deps.agentOptionsNote = { text: `保存失败：${error?.message ?? '未知错误'}`, tone: 'error' };
  } finally {
    deps.agentOptionsSaving = false;
    if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  }
}

async function refreshThinkingSettings() {
  const request = ++deps.thinkingSettingsState.request;
  deps.thinkingSettingsState = { ...deps.thinkingSettingsState, status: 'loading', error: null, request };
  try {
    const data = await deps.api.thinkingSettings();
    if (request !== deps.thinkingSettingsState.request) return;
    deps.thinkingSettingsState = { status: 'ready', data, error: null, request };
    if (deps.thinkingDraft === undefined || deps.thinkingDraft === null) deps.thinkingDraft = data.configured;
  } catch (error) {
    if (request !== deps.thinkingSettingsState.request) return;
    deps.thinkingSettingsState = { status: 'error', data: null, error: error?.message ?? '无法读取 Thinking 默认', request };
  }
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
}

async function saveThinkingSettings() {
  if (deps.thinkingSaving) return;
  deps.thinkingSaving = true;
  deps.thinkingNote = null;
  try {
    const result = await deps.api.saveThinkingSettings({ level: deps.thinkingDraft ?? null });
    deps.thinkingSettingsState = { status: 'ready', data: result, error: null, request: deps.thinkingSettingsState.request };
    deps.thinkingDraft = result.configured ?? null;
    const reload = result.runtime_reload ?? {};
    if (reload.requested) deps.thinkingNote = { text: '已保存，Runtime 已请求重新加载；下一回合生效。', tone: 'ok' };
    else if (reload.reason === 'no_runtime') deps.thinkingNote = { text: '已保存；当前没有运行中的 Runtime，下次启动时生效。', tone: 'ok' };
    else if (reload.reason === 'request_failed') deps.thinkingNote = { text: `已保存；Runtime 重载请求失败：${reload.message ?? '未知原因'}`, tone: 'error' };
    else deps.thinkingNote = { text: '已保存。', tone: 'ok' };
    toast('Thinking 默认已保存', { tone: 'success', holdMs: 1600 });
  } catch (error) {
    deps.thinkingNote = { text: `保存失败：${error?.message ?? '未知错误'}`, tone: 'error' };
  } finally {
    deps.thinkingSaving = false;
    if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  }
}

function renderThinkingSettings(content) {
  content.append(el('h3', 'settings-block-title', '全局 Thinking 默认'));
  content.append(el(
    'p',
    'settings-lead',
    '新会话未单独指定时的思考强度。模型配置和 /thinking 优先，写不了该强度时退回自动。',
  ));
  if (deps.thinkingSettingsState.status !== 'ready') {
    if (deps.thinkingSettingsState.status === 'error') {
      content.append(el('div', 'settings-note', `读取 Thinking 默认失败：${deps.thinkingSettingsState.error}`));
      const retry = el('button', 'button ghost small', '重试');
      retry.type = 'button';
      retry.addEventListener('click', () => void refreshThinkingSettings());
      content.append(retry);
    } else {
      content.append(el('div', 'settings-note', '正在读取 Thinking 默认…'));
      if (deps.thinkingSettingsState.status === 'idle') void refreshThinkingSettings();
    }
    return;
  }
  if (deps.thinkingDraft === null || deps.thinkingDraft === undefined) deps.thinkingDraft = deps.thinkingSettingsState.data.configured ?? null;
  const data = deps.thinkingSettingsState.data;
  const labels = { auto: '自动', off: '关闭', minimal: '最低', low: '低', medium: '中', high: '高', max: '最高' };
  const options = [
    { value: null, label: data.configured === null ? `跟随默认（${labels[data.effective] ?? data.effective}）` : '跟随默认（高）' },
    ...(data.choices ?? []).map(level => ({ value: level, label: labels[level] ?? level })),
  ];
  const group = el('div', 'settings-group');
  group.append(deps.settingRow('默认强度', '选择显式默认，或移除默认让模型使用产品默认（高）', deps.menuControl(deps.thinkingDraft, options, value => {
    deps.thinkingDraft = value;
    deps.renderSettings();
  }, { label: 'Thinking 默认强度' })));
  const row = el('div', 'search-save-row');
  if (deps.thinkingNote) row.append(el('span', `search-save-note ${deps.thinkingNote.tone ?? ''}`, deps.thinkingNote.text));
  const save = el('button', 'button primary', deps.thinkingSaving ? '正在保存…' : '保存 Thinking 默认');
  save.type = 'button';
  save.disabled = deps.thinkingSaving;
  save.addEventListener('click', () => void saveThinkingSettings());
  row.append(save);
  group.append(row);
  content.append(group);
}

async function refreshBrowserSettings() {
  const request = ++deps.browserSettingsState.request;
  deps.browserSettingsState = { ...deps.browserSettingsState, status: 'loading', error: null, request };
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  try {
    const data = await deps.api.browserSettings();
    if (request !== deps.browserSettingsState.request) return;
    const previousLanguage = deps.browserSettingsState.data?.language;
    if (previousLanguage !== data.language) deps.browserProfileNote = null;
    deps.browserSettingsState = { status: 'ready', data, error: null, request };
    if (deps.browserDraft === undefined) deps.browserDraft = data.configured ?? null;
    // The authoritative verification state now lives in the refreshed view;
    // drop completed local overlays but keep in-flight tests.
    for (const [id, state] of deps.browserTestStates) {
      if (state.status === 'done' || state.status === 'cancelled') deps.browserTestStates.delete(id);
    }
  } catch (error) {
    if (request !== deps.browserSettingsState.request) return;
    deps.browserSettingsState = { status: 'error', data: null, error: error?.message ?? '无法读取浏览器配置', request };
  }
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
}

async function saveBrowserSettings(override) {
  if (deps.browserSaving) return;
  const value = override !== undefined ? override : (deps.browserDraft ?? null);
  const isEn = deps.browserSettingsState.data?.language === 'en';
  deps.browserSaving = true;
  deps.browserNote = null;
  try {
    const result = await deps.api.saveBrowserSettings({ default: value });
    deps.browserSettingsState = { status: 'ready', data: result, error: null, request: deps.browserSettingsState.request };
    deps.browserDraft = result.configured ?? null;
    deps.browserNote = {
      text: isEn
        ? 'Saved. Applied from the next turn without restarting the Runtime.'
        : '已保存，从下一回合起生效，无需重启 Runtime。',
      tone: 'ok',
    };
    toast(isEn ? 'Browser default saved' : '浏览器默认已保存', { tone: 'success', holdMs: 1800 });
  } catch (error) {
    deps.browserNote = {
      text: `${isEn ? 'Save failed' : '保存失败'}：${error?.message ?? (isEn ? 'unknown error' : '未知错误')}`,
      tone: 'error',
    };
  } finally {
    deps.browserSaving = false;
    if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  }
}

function browserText(isEn, en, zh) {
  return isEn ? en : zh;
}

function browserVerificationState(item) {
  return item?.verification?.state ?? 'unverified';
}

function browserVerificationBadge(item, isEn) {
  const state = browserVerificationState(item);
  if (state === 'unverified') return browserText(isEn, 'Discovered · not verified', '已发现 · 待首次启动验证');
  if (state === 'verifying') return browserText(isEn, 'Testing connection…', '正在测试连接…');
  if (state === 'verified') return browserText(isEn, 'Verified · usable', '已验证 · 可使用');
  if (state === 'partial') return browserText(isEn, 'Verified · partial', '已验证 · 部分可用');
  if (state === 'unsupported') return browserText(isEn, 'Unsupported', '当前原生不支持');
  return browserText(isEn, 'Verification failed', '验证失败');
}

function consumeBrowserTestEvent(frame) {
  if (frame.event !== 'browser_test') return false;
  const data = frame.data ?? {};
  const testId = data.test_id;
  const candidate = data.candidate;
  const result = data.result ?? {};
  const state = deps.browserTestStates.get(candidate);
  if (!state || state.testId !== testId) return true;
  if (state.status === 'cancelled') {
    // Late result for an explicitly cancelled test must not replace it.
    void refreshBrowserSettings();
    return true;
  }
  let next = state;
  if (state.status === 'cancelling') {
    const cancelledNow = result.state === 'failed' && result.kind === 'cancelled';
    next = { ...state, status: cancelledNow ? 'cancelled' : 'done', result };
  } else if (state.status === 'testing') {
    next = { ...state, status: 'done', result };
  }
  deps.browserTestStates.set(candidate, next);
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  void refreshBrowserSettings();
  return true;
}

async function startBrowserTest(item) {
  if (deps.browserTestStates.get(item.id)?.status === 'testing') return;
  const testId = `bt-${Date.now().toString(36)}-${++deps.browserTestSeq}`;
  deps.browserTestStates.set(item.id, { testId, status: 'testing', detail: { ...item } });
  deps.browserNote = null;
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  try {
    await deps.api.startBrowserTest({ test_id: testId, candidate: item.id });
  } catch (error) {
    const current = deps.browserTestStates.get(item.id);
    if (current?.testId === testId) {
      deps.browserTestStates.delete(item.id);
      deps.browserNote = { text: `${browserText(deps.browserSettingsState.data?.language === 'en', 'Test failed to start', '无法开始测试')}：${error?.message ?? 'unknown error'}`, tone: 'error' };
    }
    if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  }
}

async function cancelBrowserTest(item) {
  const state = deps.browserTestStates.get(item.id);
  if (!state || state.status !== 'testing') return;
  const testId = state.testId;
  deps.browserTestStates.set(item.id, { ...state, status: 'cancelling' });
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  try {
    await deps.api.cancelBrowserTest({ test_id: testId });
  } catch (error) {
    deps.browserNote = { text: `取消测试失败：${error?.message ?? '未知错误'}`, tone: 'error' };
  }
  const current = deps.browserTestStates.get(item.id);
  if (current?.testId === testId && current.status === 'cancelling') {
    deps.browserTestStates.set(item.id, { ...current, status: 'cancelled', result: { state: 'failed', kind: 'cancelled' } });
    void refreshBrowserSettings();
  }
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
}

async function addCustomBrowser() {
  if (deps.browserCustomBusy) return;
  const isEn = deps.browserSettingsState.data?.language === 'en';
  deps.browserCustomBusy = true;
  deps.browserNote = null;
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  try {
    const result = await deps.api.addCustomBrowser({});
    if (result === null) {
      deps.browserNote = { text: browserText(isEn, 'Add cancelled.', '已取消添加。'), tone: null };
    } else if (result && typeof result === 'object') {
      deps.browserSettingsState = { status: 'ready', data: result, error: null, request: deps.browserSettingsState.request };
      deps.browserDraft = result.configured ?? deps.browserDraft;
      const added = result.added;
      deps.browserNote = {
        text: browserText(isEn, `Added ${added?.name ?? 'browser'}. Run Test connection to verify it.`, `已添加 ${added?.name ?? '浏览器'}，请点击“测试连接”验证。`),
        tone: 'ok',
      };
      toast(browserText(isEn, 'Browser added', '已添加浏览器'), { tone: 'success' });
    }
  } catch (error) {
    deps.browserNote = { text: `${browserText(isEn, 'Add failed', '添加失败')}：${error?.message ?? '未知错误'}`, tone: 'error' };
  } finally {
    deps.browserCustomBusy = false;
    if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  }
}

async function removeCustomBrowser(item) {
  if (deps.browserCustomBusy) return;
  const isEn = deps.browserSettingsState.data?.language === 'en';
  deps.browserCustomBusy = true;
  deps.browserNote = null;
  if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  try {
    const result = await deps.api.removeCustomBrowser({ id: item.id });
    deps.browserSettingsState = { status: 'ready', data: result, error: null, request: deps.browserSettingsState.request };
    deps.browserDraft = result.configured ?? null;
    const cleared = result.removed?.default_cleared === true;
    deps.browserNote = {
      text: cleared
        ? browserText(isEn, 'Manual browser removed and its default setting cleared. The browser application itself was not deleted.', '已移除手动浏览器，并清除了它的默认浏览器设置。浏览器应用本身未被删除。')
        : browserText(isEn, 'Manual browser configuration removed. The browser application itself was not deleted.', '已移除手动浏览器配置。浏览器应用本身未被删除。'),
      tone: 'ok',
    };
    toast(browserText(isEn, 'Browser configuration removed', '已移除浏览器配置'), { tone: 'success' });
  } catch (error) {
    deps.browserNote = { text: `${browserText(isEn, 'Remove failed', '移除失败')}：${error?.message ?? '未知错误'}`, tone: 'error' };
  } finally {
    deps.browserCustomBusy = false;
    if (deps.$('settings-dialog').open && deps.settingsSection === 'presets') deps.renderSettings();
  }
}

function browserSourceLabel(source, isEn) {
  const labels = {
    launch_services: ['Launch Services', '系统注册（Launch Services）'],
    system_application: ['System Applications', '系统应用目录'],
    user_application: ['User Applications', '用户应用目录'],
    standard_install: ['Standard install path', '标准安装位置'],
    path: ['PATH', 'PATH'],
    desktop_entry: ['Desktop entry', '桌面条目'],
    registry: ['System registry', '系统注册表'],
    app_path: ['App Paths', 'App Paths'],
    flatpak: ['Flatpak', 'Flatpak'],
    snap: ['Snap', 'Snap'],
    manual: ['Manual', '手动添加'],
  };
  const entry = labels[source];
  if (!entry) return source;
  return isEn ? entry[0] : entry[1];
}


function browserProfileKindLabel(kind, isEn) {
  if (kind === 'persistent') return browserText(isEn, 'Persistent', '持久化');
  if (kind === 'temporary') return browserText(isEn, 'Temporary', '临时');
  if (kind === 'legacy') return browserText(isEn, 'Legacy', '旧版兼容');
  return kind;
}

function browserProfileModeLabel(mode, isEn) {
  return mode === 'headed'
    ? browserText(isEn, 'Headed', '有界面')
    : browserText(isEn, 'Headless', '无界面');
}

function browserProfileStateLabel(profile, isEn) {
  const owner = profile.owner ? ` · ${profile.owner}` : '';
  const labels = {
    closed: browserText(isEn, 'Closed', '未打开'),
    starting: browserText(isEn, 'Starting…', '启动中…'),
    in_use: browserText(isEn, 'In use', '使用中'),
    busy: browserText(isEn, 'Busy (another process)', '被其他任务占用'),
    disconnected: browserText(isEn, 'Disconnected', '已断开'),
    closing: browserText(isEn, 'Closing…', '正在关闭…'),
    invalid: browserText(isEn, 'Configuration invalid', '配置失效'),
    unavailable: browserText(isEn, 'Unavailable', '浏览器不可用'),
  };
  return `${labels[profile.state] ?? profile.state}${owner}`;
}

function browserProfileBrowserLabel(profile) {
  const browser = profile.browser ?? {};
  const family = browser.product ?? browser.family ?? 'browser';
  const channel = browser.channel ? ` · ${browser.channel}` : '';
  const candidate = browser.candidate_id ? ` · ${browser.candidate_id}` : '';
  return `${family}${channel}${candidate}`;
}

async function refreshBrowserProfiles(silent = false) {
  const request = ++deps.browserProfilesState.request;
  if (!silent) {
    deps.browserProfilesState = { ...deps.browserProfilesState, status: 'loading', error: null, request };
    paintBrowserProfilesSection();
  }
  try {
    const data = await deps.api.browserProfiles();
    if (request !== deps.browserProfilesState.request) return;
    const fingerprint = JSON.stringify(data);
    const changed = fingerprint !== deps.browserProfilesFingerprint;
    deps.browserProfilesState = { status: 'ready', data, error: null, request };
    if (!silent || changed) {
      deps.browserProfilesFingerprint = fingerprint;
      paintBrowserProfilesSection();
    }
  } catch (error) {
    if (request !== deps.browserProfilesState.request) return;
    if (silent) return;
    deps.browserProfilesState = { status: 'error', data: null, error: error?.message ?? '无法读取浏览器环境', request };
    paintBrowserProfilesSection();
  }
}

function paintBrowserProfilesSection(focusFirst = false) {
  const host = deps.$('browser-profiles-section');
  if (!host) return;
  const scroll = host.getBoundingClientRect?.().top;
  host.replaceChildren();
  renderBrowserProfilesSection(host);
  if (focusFirst) {
    const first = host.querySelector('input, button, select');
    if (first) first.focus({ preventScroll: true });
  }
  if (scroll !== undefined && window.scrollY > 0) {
    // Keep the settings content scroll stable after a section repaint.
  }
}

function profileBrowserChoices() {
  const data = deps.browserSettingsState.data;
  const choices = [];
  const seen = new Set();
  for (const item of data?.discovered ?? []) {
    if (!item?.id || !item.available || item.state !== 'candidate') continue;
    if (seen.has(item.id)) continue;
    seen.add(item.id);
    const label = item.product
      ? `${item.label}${item.channel && item.channel !== 'stable' ? ` · ${item.channel}` : ''}`
      : item.label;
    choices.push({ value: item.id, label });
  }
  for (const option of data?.options ?? []) {
    if (!option?.id || seen.has(option.id) || !option.available) continue;
    seen.add(option.id);
    choices.push({ value: option.id, label: option.label });
  }
  if (!choices.length) {
    const fallback = data?.effective ?? 'chrome';
    choices.push({ value: fallback, label: data?.effective_label ?? fallback });
  }
  return choices;
}

function defaultProfileBrowserSelector() {
  const data = deps.browserSettingsState.data;
  const choices = profileBrowserChoices();
  const preferred = data?.configured ?? data?.effective ?? choices[0]?.value;
  return choices.find(choice => choice.value === preferred)?.value ?? choices[0]?.value ?? 'chrome';
}

function editorBrowserSelectorFor(profile) {
  const browser = profile.browser ?? {};
  if (browser.product) {
    const match = (deps.browserSettingsState.data?.discovered ?? []).find(item =>
      item.product === browser.product && item.channel === browser.channel && item.available && item.state === 'candidate');
    if (match) return match.id;
    return browser.product;
  }
  return browser.candidate_id ?? defaultProfileBrowserSelector();
}

function openProfileEditor(profile = null, legacy = null) {
  deps.browserProfileNote = null;
  deps.browserProfileConfirm = null;
  if (profile) {
    deps.browserProfileEditor = {
      id: profile.id,
      original: profile,
      name: profile.display_name,
      browser: editorBrowserSelectorFor(profile),
      browserChanged: false,
      mode: profile.preferred_mode,
      kind: profile.kind,
      agent_accessible: profile.agent_accessible,
      projectKey: null,
    };
  } else if (legacy) {
    deps.browserProfileEditor = {
      id: null,
      original: null,
      name: `Legacy ${legacy.repository_name}`,
      browser: defaultProfileBrowserSelector(),
      browserChanged: true,
      mode: 'headed',
      kind: 'legacy',
      agent_accessible: true,
      projectKey: legacy.project_key,
    };
  } else {
    deps.browserProfileEditor = {
      id: null,
      original: null,
      name: '',
      browser: defaultProfileBrowserSelector(),
      browserChanged: true,
      mode: 'headless',
      kind: 'persistent',
      agent_accessible: true,
      projectKey: null,
    };
  }
  paintBrowserProfilesSection();
  requestAnimationFrame(() => {
    const host = deps.$('browser-profiles-section');
    host?.querySelector('input[aria-label="环境名称"], input[aria-label="Environment name"]')?.focus();
    host?.scrollIntoView({ block: 'nearest' });
  });
}

async function saveBrowserProfileEditor() {
  if (deps.browserProfileBusy || !deps.browserProfileEditor) return;
  const isEn = deps.browserSettingsState.data?.language === 'en';
  const name = (deps.browserProfileEditor.name ?? '').trim();
  if (!name || name.length > 120 || /[\x00-\x1f\x7f]/.test(name)) {
    deps.browserProfileNote = { text: browserText(isEn, 'Environment name must be 1–120 characters without control characters.', '环境名称需为 1–120 个字符且不含控制字符。'), tone: 'error' };
    paintBrowserProfilesSection();
    return;
  }
  deps.browserProfileBusy = true;
  deps.browserProfileNote = null;
  paintBrowserProfilesSection();
  try {
    let result;
    if (deps.browserProfileEditor.projectKey) {
      result = await deps.api.enableLegacyBrowserProfile({
        name,
        project_key: deps.browserProfileEditor.projectKey,
        browser: deps.browserProfileEditor.browser,
        mode: deps.browserProfileEditor.mode,
        agent_accessible: deps.browserProfileEditor.agent_accessible,
      });
    } else if (deps.browserProfileEditor.id) {
      const payload = {
        id: deps.browserProfileEditor.id,
        display_name: name,
        preferred_mode: deps.browserProfileEditor.mode,
        agent_accessible: deps.browserProfileEditor.agent_accessible,
      };
      if (deps.browserProfileEditor.browserChanged) payload.browser = deps.browserProfileEditor.browser;
      result = await deps.api.updateBrowserProfile(payload);
    } else {
      result = await deps.api.createBrowserProfile({
        name,
        browser: deps.browserProfileEditor.browser,
        mode: deps.browserProfileEditor.mode,
        kind: deps.browserProfileEditor.kind,
        agent_accessible: deps.browserProfileEditor.agent_accessible,
      });
    }
    deps.browserProfilesState = { status: 'ready', data: result, error: null, request: deps.browserProfilesState.request };
    deps.browserProfilesFingerprint = JSON.stringify(result);
    deps.browserProfileNote = {
      text: browserText(isEn, 'Saved. Applied from the next turn without restarting the Runtime.', '已保存，从下一回合起生效，无需重启 Runtime。'),
      tone: 'ok',
    };
    toast(browserText(isEn, 'Browser environment saved', '浏览器环境已保存'), { tone: 'success' });
    deps.browserProfileEditor = null;
  } catch (error) {
    deps.browserProfileNote = {
      text: `${browserText(isEn, 'Save failed', '保存失败')}：${error?.message ?? 'unknown error'}`,
      tone: 'error',
    };
  } finally {
    deps.browserProfileBusy = false;
    paintBrowserProfilesSection();
  }
}

async function saveBrowserProfilesSettings(patch, successText) {
  if (deps.browserProfileBusy) return;
  const isEn = deps.browserSettingsState.data?.language === 'en';
  deps.browserProfileBusy = true;
  deps.browserProfileNote = null;
  paintBrowserProfilesSection();
  try {
    const result = await deps.api.saveBrowserProfilesSettings(patch);
    deps.browserProfilesState = { status: 'ready', data: result, error: null, request: deps.browserProfilesState.request };
    deps.browserProfilesFingerprint = JSON.stringify(result);
    deps.browserProfileNote = {
      text: successText ?? browserText(isEn, 'Saved. Applied from the next turn without restarting the Runtime.', '已保存，从下一回合起生效，无需重启 Runtime。'),
      tone: 'ok',
    };
    toast(browserText(isEn, 'Browser environment settings saved', '浏览器环境设置已保存'), { tone: 'success' });
  } catch (error) {
    deps.browserProfileNote = {
      text: `${browserText(isEn, 'Save failed', '保存失败')}：${error?.message ?? 'unknown error'}`,
      tone: 'error',
    };
  } finally {
    deps.browserProfileBusy = false;
    paintBrowserProfilesSection();
  }
}

async function openBrowserProfile(profile, modeOverride = null) {
  if (deps.browserProfileBusy) return;
  const isEn = deps.browserSettingsState.data?.language === 'en';
  deps.browserProfileBusy = true;
  deps.browserProfileNote = null;
  paintBrowserProfilesSection();
  try {
    const request = { id: profile.id };
    if (modeOverride) request.mode = modeOverride;
    const result = await deps.api.openBrowserProfile(request);
    deps.browserProfilesState = { status: 'ready', data: result, error: null, request: deps.browserProfilesState.request };
    deps.browserProfilesFingerprint = JSON.stringify(result);
    const opened = result.opened ?? {};
    deps.browserProfileNote = opened.mode === 'headed'
      ? { text: browserText(isEn, 'Browser window opened. Sign in yourself, then close the window; environment data is kept.', '浏览器窗口已打开。请在窗口中自行完成登录，完成后关闭窗口；环境数据会保留。'), tone: 'ok' }
      : { text: browserText(isEn, 'Environment opened in headless mode.', '环境已以无界面模式打开。'), tone: 'ok' };
  } catch (error) {
    deps.browserProfileNote = {
      text: `${browserText(isEn, 'Open failed', '打开失败')}：${error?.message ?? 'unknown error'}`,
      tone: 'error',
    };
  } finally {
    deps.browserProfileBusy = false;
    paintBrowserProfilesSection();
  }
}

async function closeBrowserProfile(profile) {
  if (deps.browserProfileBusy) return;
  const isEn = deps.browserSettingsState.data?.language === 'en';
  deps.browserProfileBusy = true;
  deps.browserProfileNote = null;
  paintBrowserProfilesSection();
  try {
    const result = await deps.api.closeBrowserProfile({ id: profile.id });
    deps.browserProfilesState = { status: 'ready', data: result, error: null, request: deps.browserProfilesState.request };
    deps.browserProfilesFingerprint = JSON.stringify(result);
    deps.browserProfileNote = {
      text: browserText(isEn, 'Browser closed gracefully; environment data is kept.', '浏览器已正常关闭；环境数据已保留。'),
      tone: 'ok',
    };
  } catch (error) {
    deps.browserProfileNote = {
      text: `${browserText(isEn, 'Close failed', '关闭失败')}：${error?.message ?? 'unknown error'}`,
      tone: 'error',
    };
  } finally {
    deps.browserProfileBusy = false;
    paintBrowserProfilesSection();
  }
}

async function confirmBrowserProfileAction() {
  if (deps.browserProfileBusy || !deps.browserProfileConfirm) return;
  const isEn = deps.browserSettingsState.data?.language === 'en';
  const action = deps.browserProfileConfirm;
  deps.browserProfileBusy = true;
  deps.browserProfileNote = null;
  paintBrowserProfilesSection();
  try {
    const result = action.kind === 'delete'
      ? await deps.api.deleteBrowserProfileData({ id: action.profile.id, confirm: true })
      : await deps.api.removeBrowserProfile({ id: action.profile.id });
    deps.browserProfilesState = { status: 'ready', data: result, error: null, request: deps.browserProfilesState.request };
    deps.browserProfilesFingerprint = JSON.stringify(result);
    if (action.kind === 'delete') {
      const freed = result.deleted?.freed_bytes;
      deps.browserProfileNote = {
        text: browserText(isEn, `Browser data deleted${freed !== undefined ? ` (${freed} bytes freed)` : ''}; configuration retained.`, `浏览器数据已删除${freed !== undefined ? `（释放 ${freed} 字节）` : ''}；配置保留。`),
        tone: 'ok',
      };
      toast(browserText(isEn, 'Browser data deleted', '浏览器数据已删除'), { tone: 'success' });
    } else {
      const cleared = result.removed?.default_cleared === true;
      deps.browserProfileNote = {
        text: cleared
          ? browserText(isEn, 'Configuration removed and default reset; browser data kept on disk.', '配置已移除并重置默认环境；浏览器数据仍保留在磁盘。')
          : browserText(isEn, 'Configuration removed; browser data kept on disk.', '配置已移除；浏览器数据仍保留在磁盘。'),
        tone: 'ok',
      };
      toast(browserText(isEn, 'Browser environment removed', '已移除浏览器环境'), { tone: 'success' });
    }
    deps.browserProfileConfirm = null;
  } catch (error) {
    deps.browserProfileNote = {
      text: `${browserText(isEn, 'Action failed', '操作失败')}：${error?.message ?? 'unknown error'}`,
      tone: 'error',
    };
  } finally {
    deps.browserProfileBusy = false;
    paintBrowserProfilesSection();
  }
}

function renderBrowserProfileEditor(host, isEn) {
  const editor = deps.browserProfileEditor;
  const card = el('div', 'settings-card browser-profile-editor');
  const header = el('div', 'browser-profile-editor-head');
  header.append(el('h3', undefined,
    editor.projectKey
      ? browserText(isEn, 'Enable legacy project data', '启用旧版项目数据')
      : editor.id
        ? browserText(isEn, 'Edit browser environment', '编辑浏览器环境')
        : browserText(isEn, 'New browser environment', '新建浏览器环境')));
  if (editor.id) header.append(el('span', 'browser-profile-id', editor.id));
  card.append(header);
  if (editor.projectKey) {
    card.append(el('p', 'settings-lead', browserText(isEn,
      'The detected legacy directory stays in place: nothing is moved, copied, renamed or deleted. Enabling only adds a named reference after explicit browser selection.',
      '检测到的旧版目录保持原位：不移动、不复制、不重命名、不删除。启用只会创建命名引用并明确选择浏览器。')));
  }
  const fields = el('div', 'browser-profile-fields');
  const nameField = el('label', 'browser-profile-field');
  nameField.append(el('span', 'setting-label', browserText(isEn, 'Name', '名称')));
  const nameInput = el('input', 'settings-input');
  nameInput.type = 'text';
  nameInput.maxLength = 120;
  nameInput.value = editor.name ?? '';
  nameInput.setAttribute('aria-label', browserText(isEn, 'Environment name', '环境名称'));
  nameInput.disabled = deps.browserProfileBusy;
  nameInput.addEventListener('input', () => { editor.name = nameInput.value; });
  nameInput.addEventListener('keydown', event => {
    if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); deps.browserProfileEditor = null; paintBrowserProfilesSection(); }
    if (event.key === 'Enter') { event.preventDefault(); void saveBrowserProfileEditor(); }
  });
  nameField.append(nameInput);
  fields.append(nameField);

  const choices = profileBrowserChoices();
  const browserLabel = required => browserText(isEn, required ? 'Browser (required)' : 'Browser', required ? '浏览器（必选）' : '浏览器');
  const browserOptions = choices.some(choice => choice.value === editor.browser)
    ? choices
    : [...choices, {
        value: editor.browser,
        label: editor.original ? browserProfileBrowserLabel(editor.original) : editor.browser,
      }];
  const browserField = el('label', 'browser-profile-field');
  browserField.append(el('span', 'setting-label', browserLabel(true)));
  browserField.append(deps.menuControl(
    editor.browser,
    browserOptions,
    value => {
      editor.browser = value;
      editor.browserChanged = !editor.original || value !== editorBrowserSelectorFor(editor.original);
      paintBrowserProfilesSection();
    },
    { disabled: deps.browserProfileBusy, label: browserText(isEn, 'Environment browser', '环境浏览器') },
  ));
  fields.append(browserField);

  const modeField = el('label', 'browser-profile-field');
  modeField.append(el('span', 'setting-label', browserText(isEn, 'Default launch mode', '默认运行模式')));
  modeField.append(deps.menuControl(
    editor.mode,
    [
      { value: 'headless', label: browserText(isEn, 'Headless', '无界面运行') },
      { value: 'headed', label: browserText(isEn, 'Headed', '有界面运行') },
    ],
    value => { editor.mode = value; paintBrowserProfilesSection(); },
    { disabled: deps.browserProfileBusy, label: browserText(isEn, 'Environment default mode', '环境默认运行模式') },
  ));
  fields.append(modeField);

  if (!editor.id && !editor.projectKey) {
    const kindField = el('label', 'browser-profile-field');
    kindField.append(el('span', 'setting-label', browserText(isEn, 'Type', '类型')));
    kindField.append(deps.menuControl(
      editor.kind,
      [
        { value: 'persistent', label: browserText(isEn, 'Persistent (data kept until deleted)', '持久化（数据保留直至主动删除）') },
        { value: 'temporary', label: browserText(isEn, 'Temporary (data removed on close)', '临时（关闭时清理数据）') },
      ],
      value => { editor.kind = value; paintBrowserProfilesSection(); },
      { disabled: deps.browserProfileBusy, label: browserText(isEn, 'Environment type', '环境类型') },
    ));
    fields.append(kindField);
  }
  const accessibleField = el('label', 'browser-profile-field browser-profile-switch');
  accessibleField.append(el('span', 'setting-label', browserText(isEn, 'Allow Agent use', '允许 Agent 使用')));
  accessibleField.append(deps.switchControl(editor.agent_accessible, value => {
    editor.agent_accessible = value;
  }, { disabled: deps.browserProfileBusy, label: browserText(isEn, 'Allow Agent use', '允许 Agent 使用') }));
  fields.append(accessibleField);
  card.append(fields);
  if (editor.original?.last_browser_version) {
    card.append(el('p', 'settings-lead', browserText(isEn,
      `Last verified browser version: ${editor.original.last_browser_version}`,
      `上次验证的浏览器版本：${editor.original.last_browser_version}`)));
  }
  const actions = el('div', 'browser-profile-actions');
  const cancel = el('button', 'button ghost small', browserText(isEn, 'Cancel', '取消'));
  cancel.type = 'button';
  cancel.disabled = deps.browserProfileBusy;
  cancel.addEventListener('click', () => { deps.browserProfileEditor = null; deps.browserProfileNote = null; paintBrowserProfilesSection(); });
  const save = el('button', 'button primary small', deps.browserProfileBusy
    ? browserText(isEn, 'Saving…', '正在保存…')
    : editor.projectKey
      ? browserText(isEn, 'Enable environment', '启用为环境')
      : browserText(isEn, 'Save environment', '保存环境'));
  save.type = 'button';
  save.disabled = deps.browserProfileBusy;
  save.addEventListener('click', () => void saveBrowserProfileEditor());
  actions.append(cancel, save);
  card.append(actions);
  host.append(card);
}

function renderBrowserProfileConfirm(host, isEn) {
  const confirm = deps.browserProfileConfirm;
  const deleting = confirm.kind === 'delete';
  const card = el('div', 'settings-card browser-profile-confirm');
  card.append(el('h3', undefined, deleting
    ? browserText(isEn, `Delete browser data for "${confirm.profile.display_name}"?`, `删除「${confirm.profile.display_name}」的浏览器数据？`)
    : browserText(isEn, `Remove configuration for "${confirm.profile.display_name}"?`, `移除「${confirm.profile.display_name}」的配置？`)));
  card.append(el('p', 'browser-profile-warning', deleting
    ? browserText(isEn,
      'This permanently deletes the browser profile data kept by this environment (cookies, localStorage, IndexedDB and site data). It cannot be undone. The browser application, other environments and your personal browser are not deleted.',
      '此操作会永久删除该环境保存的浏览器数据（Cookies、localStorage、IndexedDB 与站点数据），无法恢复。不会删除浏览器应用、其他环境或你的日常浏览器。')
    : browserText(isEn,
      'The configuration entry is removed, but the browser data stays on disk. No browser application or other environment is deleted.',
      '只移除环境配置，浏览器数据仍保留在磁盘。不会删除浏览器应用或其他环境。')));
  const actions = el('div', 'browser-profile-actions');
  const cancel = el('button', 'button ghost small', browserText(isEn, 'Cancel', '取消'));
  cancel.type = 'button';
  cancel.dataset.action = 'cancel-confirm';
  cancel.disabled = deps.browserProfileBusy;
  cancel.addEventListener('click', () => { deps.browserProfileConfirm = null; deps.browserProfileNote = null; paintBrowserProfilesSection(); });
  const submit = el('button', deleting ? 'button danger small' : 'button primary small',
    deps.browserProfileBusy
      ? browserText(isEn, 'Working…', '正在处理…')
      : deleting
        ? browserText(isEn, 'Delete data', '确认删除数据')
        : browserText(isEn, 'Remove configuration', '确认移除配置'));
  submit.type = 'button';
  submit.disabled = deps.browserProfileBusy;
  submit.addEventListener('click', () => void confirmBrowserProfileAction());
  actions.append(cancel, submit);
  card.append(actions);
  host.append(card);
  requestAnimationFrame(() => cancel.focus({ preventScroll: true }));
}

function renderBrowserProfilesSection(host) {
  const isEn = deps.browserSettingsState.data?.language === 'en';
  const titleRow = el('div', 'browser-profiles-title');
  titleRow.append(el('h3', 'settings-block-title', browserText(isEn, 'Browser environments', '浏览器环境')));
  const refresh = el('button', 'button ghost small', browserText(isEn, 'Refresh', '刷新'));
  refresh.type = 'button';
  refresh.disabled = deps.browserProfilesState.status === 'loading' || deps.browserProfileBusy;
  refresh.addEventListener('click', () => void refreshBrowserProfiles());
  titleRow.append(refresh);
  host.append(titleRow);
  host.append(el('p', 'settings-lead', browserText(
    isEn,
    'Named Agent browser environments keep separate browser data and sign-in state. Normal tasks use an isolated temporary environment automatically without configuration. This configures Agent browser environments, not the manual browser panel.',
    '命名环境使用独立的浏览器数据与登录状态；普通任务无需配置，会自动使用隔离的临时环境。这里配置的是 Agent 浏览器环境，不是右侧手动浏览器。',
  )));
  if (deps.browserProfilesState.status === 'loading' || deps.browserProfilesState.status === 'idle') {
    host.append(el('div', 'settings-note', browserText(isEn, 'Reading browser environments…', '正在读取浏览器环境…')));
    if (deps.browserProfilesState.status === 'idle') void refreshBrowserProfiles();
    return;
  }
  if (deps.browserProfilesState.status === 'error') {
    host.append(el('div', 'settings-note', `${browserText(isEn, 'Failed to read browser environments', '读取浏览器环境失败')}：${deps.browserProfilesState.error}`));
    return;
  }
  const data = deps.browserProfilesState.data;
  const profiles = data.profiles ?? [];
  const group = el('div', 'settings-group');
  const defaultOptions = [
    {
      value: 'ephemeral',
      label: browserText(isEn, 'Temporary isolated environment (per session)', '临时隔离环境（按会话）'),
    },
    ...profiles.map(profile => ({
      value: profile.id,
      label: `${profile.display_name} (${profile.id})`,
    })),
  ];
  if (!defaultOptions.some(option => option.value === data.default_environment)) {
    defaultOptions.push({ value: data.default_environment, label: data.default_environment });
  }
  group.append(deps.settingRow(
    browserText(isEn, 'Default environment', '默认环境'),
    browserText(isEn, 'Used by new top-level sessions when no environment is named. Child agents always start with their own temporary environment.', '新顶层会话未显式指定环境时使用；子 Agent 始终从自己的临时环境开始。'),
    deps.menuControl(
      data.default_environment,
      defaultOptions,
      value => void saveBrowserProfilesSettings({ default_environment: value }),
      { disabled: deps.browserProfileBusy, label: browserText(isEn, 'Default browser environment', '默认浏览器环境') },
    ),
  ));
  group.append(deps.settingRow(
    browserText(isEn, 'Temporary launch mode', '临时环境运行模式'),
    browserText(isEn, 'Headed shows a real browser window; headless runs in the background. Mode changes apply to new launches only.', '有界面会显示真实浏览器窗口；无界面在后台运行。模式修改只影响后续启动。'),
    deps.menuControl(
      data.ephemeral_mode,
      [
        { value: 'headless', label: browserText(isEn, 'Headless', '无界面运行') },
        { value: 'headed', label: browserText(isEn, 'Headed', '有界面运行') },
      ],
      value => void saveBrowserProfilesSettings({ ephemeral_mode: value }),
      { disabled: deps.browserProfileBusy, label: browserText(isEn, 'Temporary launch mode', '临时环境运行模式') },
    ),
  ));
  host.append(group);

  const list = el('div', 'browser-profile-list');
  if (!profiles.length) {
    list.append(el('div', 'settings-note', browserText(
      isEn,
      'No named browser environments yet. Normal tasks automatically use a temporary environment and need no configuration.',
      '还没有命名浏览器环境。普通任务会自动使用临时环境，无需配置。',
    )));
  }
  for (const profile of profiles) {
    const row = el('div', 'browser-profile-item');
    row.dataset.profileId = profile.id;
    const head = el('div', 'browser-discovery-head');
    const names = el('div', 'browser-profile-names');
    names.append(el('div', 'browser-discovery-name', profile.display_name));
    names.append(el('div', 'browser-profile-id', profile.id));
    head.append(names);
    const badges = el('span', 'browser-discovery-badges');
    if (data.default_environment === profile.id) {
      badges.append(el('span', 'browser-status-badge default', browserText(isEn, 'Default', '默认')));
    }
    const stateClass = profile.state === 'invalid' ? 'invalid' : profile.state === 'closed' ? 'candidate' : 'verified';
    badges.append(el('span', `browser-status-badge ${stateClass}`, browserProfileStateLabel(profile, isEn)));
    head.append(badges);
    row.append(head);
    const meta = [
      browserProfileBrowserLabel(profile),
      browserProfileKindLabel(profile.kind, isEn),
      browserProfileModeLabel(profile.preferred_mode, isEn),
    ];
    if (profile.data_present) meta.push(browserText(isEn, 'data on disk', '数据在磁盘'));
    if (!profile.agent_accessible) meta.push(browserText(isEn, 'hidden from Agent', 'Agent 不可选'));
    if (profile.last_browser_version) meta.push(`${browserText(isEn, 'last version', '上次版本')} ${profile.last_browser_version}`);
    row.append(el('div', 'browser-discovery-meta', meta.join(' · ')));
    if (profile.reason) row.append(el('div', 'browser-discovery-reason', profile.reason));
    if (profile.kind === 'legacy') {
      row.append(el('div', 'browser-discovery-reason', browserText(isEn, 'References the original legacy directory in place; data was not moved or copied.', '原位引用原始旧版目录；数据未移动或复制。')));
    }
    const actions = el('div', 'browser-discovery-actions');
    const desktopOwned = profile.state === 'in_use' && profile.owner === 'desktop';
    if (desktopOwned) {
      const close = el('button', 'button ghost small', browserText(isEn, 'Close browser', '关闭浏览器'));
      close.type = 'button';
      close.disabled = deps.browserProfileBusy;
      close.addEventListener('click', () => void closeBrowserProfile(profile));
      actions.append(close);
    } else {
      const blocked = ['in_use', 'busy', 'starting', 'disconnected', 'invalid'].includes(profile.state);
      const open = el('button', 'button ghost small',
        blocked && profile.state === 'in_use'
          ? browserText(isEn, 'In use', '使用中')
          : blocked && profile.state === 'busy'
            ? browserText(isEn, 'Busy', '占用中')
            : profile.state === 'starting'
              ? browserText(isEn, 'Starting…', '启动中…')
              : profile.preferred_mode === 'headed'
                ? browserText(isEn, 'Open browser', '打开浏览器')
                : browserText(isEn, 'Open (headless)', '打开（无界面）'));
      open.type = 'button';
      open.disabled = deps.browserProfileBusy || blocked;
      open.addEventListener('click', () => void openBrowserProfile(profile));
      actions.append(open);
    }
    if (data.default_environment !== profile.id) {
      const setDefault = el('button', 'button ghost small', browserText(isEn, 'Set default', '设为默认'));
      setDefault.type = 'button';
      setDefault.disabled = deps.browserProfileBusy;
      setDefault.addEventListener('click', () => void saveBrowserProfilesSettings({ default_environment: profile.id }));
      actions.append(setDefault);
    }
    const edit = el('button', 'button ghost small', browserText(isEn, 'Edit', '编辑'));
    edit.type = 'button';
    edit.disabled = deps.browserProfileBusy;
    edit.addEventListener('click', () => openProfileEditor(profile));
    actions.append(edit);
    const occupied = ['in_use', 'busy', 'starting'].includes(profile.state);
    const remove = el('button', 'button ghost small', browserText(isEn, 'Remove config', '移除配置'));
    remove.type = 'button';
    remove.disabled = deps.browserProfileBusy || occupied;
    remove.addEventListener('click', () => {
      deps.browserProfileEditor = null;
      deps.browserProfileNote = null;
      deps.browserProfileConfirm = { kind: 'remove', profile };
      paintBrowserProfilesSection();
    });
    actions.append(remove);
    const removeData = el('button', 'button ghost small', browserText(isEn, 'Delete data…', '删除数据…'));
    removeData.type = 'button';
    removeData.disabled = deps.browserProfileBusy || occupied || profile.state === 'invalid' || !profile.data_present;
    removeData.addEventListener('click', () => {
      deps.browserProfileEditor = null;
      deps.browserProfileNote = null;
      deps.browserProfileConfirm = { kind: 'delete', profile };
      paintBrowserProfilesSection();
    });
    actions.append(removeData);
    row.append(actions);
    list.append(row);
  }
  host.append(list);

  const pendingLegacy = (data.legacy_candidates ?? []).filter(candidate => !candidate.adopted_profile_id);
  if (pendingLegacy.length) {
    host.append(el('h3', 'settings-block-title', browserText(isEn, 'Legacy project data', '旧版项目数据')));
    host.append(el('p', 'settings-lead', browserText(
      isEn,
      'Detected browser data from earlier versions remains in its original location. It is not used by default and is never deleted automatically.',
      '检测到旧版本保存的浏览器数据，仍在原位置。默认不会使用，也永远不会自动删除。',
    )));
    const legacyList = el('div', 'browser-profile-list');
    for (const candidate of pendingLegacy) {
      const row = el('div', 'browser-profile-item');
      const head = el('div', 'browser-discovery-head');
      head.append(el('span', 'browser-discovery-name', candidate.repository_name));
      head.append(el('span', 'browser-status-badge candidate', browserText(isEn, 'Kept in place', '原位保留')));
      row.append(head);
      row.append(el('div', 'browser-discovery-meta', `${browserText(isEn, 'project', '项目')} ${candidate.project_key}`));
      const actions = el('div', 'browser-discovery-actions');
      const enable = el('button', 'button ghost small', browserText(isEn, 'Enable as environment…', '启用为环境…'));
      enable.type = 'button';
      enable.disabled = deps.browserProfileBusy;
      enable.addEventListener('click', () => openProfileEditor(null, candidate));
      actions.append(enable);
      row.append(actions);
      legacyList.append(row);
    }
    host.append(legacyList);
  }

  const createRow = el('div', 'search-save-row');
  const create = el('button', 'button primary small', browserText(isEn, 'New environment', '新建环境'));
  create.type = 'button';
  create.disabled = deps.browserProfileBusy || !!deps.browserProfileEditor;
  create.addEventListener('click', () => openProfileEditor());
  createRow.append(create);
  if (deps.browserProfileNote) {
    createRow.append(el('span', `search-save-note ${deps.browserProfileNote.tone ?? ''}`, deps.browserProfileNote.text));
  }
  host.append(createRow);
  if (deps.browserProfileConfirm) renderBrowserProfileConfirm(host, isEn);
  if (deps.browserProfileEditor) renderBrowserProfileEditor(host, isEn);
}

setInterval(() => {
  const dialog = deps.$('settings-dialog');
  if (!dialog?.open || deps.settingsSection !== 'presets' || deps.browserProfilesState.status !== 'ready') return;
  if (deps.browserProfileBusy || deps.browserProfileEditor || deps.browserProfileConfirm) return;
  const section = deps.$('browser-profiles-section');
  const active = document.activeElement;
  if (section && active && section.contains(active) && active.tagName === 'INPUT') return;
  void refreshBrowserProfiles(true);
}, 2000);

function appendBrowserProfilesSection(content) {
  const host = el('div', 'browser-profiles-section');
  host.id = 'browser-profiles-section';
  content.append(host);
  if (deps.browserProfilesState.status === 'idle') {
    void refreshBrowserProfiles();
  } else {
    renderBrowserProfilesSection(host);
  }
}

function renderBrowserSettings(content) {
  const isEn = deps.browserSettingsState.data?.language === 'en';
  content.append(el('h3', 'settings-block-title', browserText(isEn, 'Agent browser', 'Agent 浏览器')));
  content.append(el(
    'p',
    'settings-lead',
    browserText(
      isEn,
      'The browser used by the browser tools, separate from the manual browser panel. Automatic selection prefers a qualified system default, then Chrome, Edge and Chromium; Safari stays opt-in. Configuration applies from the next turn without restarting the Runtime.',
      'browser 工具用的浏览器，不是右侧手动面板。自动选择会优先使用合格的系统默认浏览器，否则按 Chrome、Edge、Chromium 选择；Safari 需要显式开启。配置从下一回合起生效，无需重启 Runtime。重新扫描列表无需重启。',
    ),
  ));
  if (deps.browserSettingsState.status !== 'ready') {
    if (deps.browserSettingsState.status === 'error') {
      content.append(el('div', 'settings-note', `${browserText(isEn, 'Failed to read browser configuration', '读取浏览器配置失败')}：${deps.browserSettingsState.error}`));
      const retry = el('button', 'button ghost small', browserText(isEn, 'Retry', '重试'));
      retry.type = 'button';
      retry.addEventListener('click', () => void refreshBrowserSettings());
      content.append(retry);
    } else {
      content.append(el('div', 'settings-note', browserText(isEn, 'Reading available browsers…', '正在读取可驱动的浏览器…')));
      if (deps.browserSettingsState.status === 'idle') void refreshBrowserSettings();
    }
    return;
  }
  if (deps.browserDraft === undefined) deps.browserDraft = deps.browserSettingsState.data.configured ?? null;
  const data = deps.browserSettingsState.data;
  const effectiveLabel = data.effective_label ?? data.options?.find(option => option.id === data.effective)?.label ?? data.configured_label ?? data.effective;
  const options = [
    {
      value: null,
      label: browserText(
        isEn,
        effectiveLabel ? `Auto (current: ${effectiveLabel})` : 'Auto',
        effectiveLabel ? `自动（当前：${effectiveLabel}）` : '自动',
      ),
    },
    ...(data.options ?? []).map(option => ({
      value: option.id,
      label: option.label,
      badge: option.available ? (option.state === 'candidate' ? browserText(isEn, 'verify on launch', '待启动验证') : null) : browserText(isEn, 'unavailable', '不可用'),
      disabled: false,
    })),
  ];
  const optionIds = new Set(options.map(option => option.value));
  for (const item of data.discovered ?? []) {
    if (!item?.id || optionIds.has(item.id)) continue;
    optionIds.add(item.id);
    options.push({
      value: item.id,
      label: item.product ? `${item.label} · ${item.id}` : item.label,
      badge: item.available ? browserVerificationBadge(item, isEn) : browserText(isEn, 'unavailable', '不可用'),
      disabled: false,
    });
  }
  const rescan = el('button', 'button ghost small', browserText(isEn, 'Rescan', '重新扫描'));
  rescan.type = 'button';
  rescan.setAttribute('aria-label', '重新扫描浏览器');
  rescan.disabled = deps.browserSaving;
  rescan.addEventListener('click', () => void refreshBrowserSettings());
  const add = el('button', 'button ghost small', deps.browserCustomBusy ? browserText(isEn, 'Adding…', '正在添加…') : browserText(isEn, 'Add browser', '添加浏览器'));
  add.type = 'button';
  add.setAttribute('aria-label', browserText(isEn, 'Add browser', '添加浏览器'));
  add.disabled = deps.browserCustomBusy;
  add.addEventListener('click', () => void addCustomBrowser());
  const group = el('div', 'settings-group');
  group.append(deps.settingRow(
    browserText(isEn, 'Default browser', '默认浏览器'),
    browserText(isEn, 'Used when a browser tool call does not name a browser', 'Agent 浏览器调用未显式指定产品时使用'),
    deps.menuControl(deps.browserDraft, options, value => {
      deps.browserDraft = value;
      deps.renderSettings();
    }, { label: browserText(isEn, 'Agent default browser', 'Agent 默认浏览器') }),
  ));
  for (const option of data.options ?? []) {
    if (option.note) group.append(el('div', 'settings-note', `${option.label}：${option.note}`));
  }
  const row = el('div', 'search-save-row');
  row.append(rescan, add);
  if (deps.browserNote) row.append(el('span', `search-save-note ${deps.browserNote.tone ?? ''}`, deps.browserNote.text));
  const save = el('button', 'button primary', deps.browserSaving ? browserText(isEn, 'Saving…', '正在保存…') : browserText(isEn, 'Save browser default', '保存浏览器默认'));
  save.type = 'button';
  save.disabled = deps.browserSaving;
  save.addEventListener('click', () => void saveBrowserSettings());
  row.append(save);
  group.append(row);
  content.append(group);

  content.append(el('h3', 'settings-block-title', browserText(isEn, 'Discovered browsers', '发现的浏览器')));
  content.append(el(
    'p',
    'settings-lead',
    browserText(
      isEn,
      'Read-only scan of system registrations, standard application directories and PATH; it never executes candidates. Protocol and capability facts appear only after a real isolated test connection or first use.',
      '只读扫描系统注册、标准应用目录与 PATH；不执行候选程序，也不会启动浏览器。协议与操作能力只在真实隔离测试连接或首次使用后标记。',
    ),
  ));
  const discovered = data.discovered ?? [];
  if (!discovered.length) {
    content.append(el('div', 'settings-note', browserText(isEn, 'No browser candidates discovered. Install a supported browser and click Rescan.', '没有发现浏览器候选。安装受支持的浏览器后点击“重新扫描”。')));
    appendBrowserProfilesSection(content);
    return;
  }
  const list = el('div', 'browser-discovery-list');
  for (const item of discovered) {
    const available = item.available !== false && item.state === 'candidate';
    const verificationState = browserVerificationState(item);
    const testState = deps.browserTestStates.get(item.id);
    const testing = testState && (testState.status === 'testing' || testState.status === 'cancelling');
    const cancelled = testState?.status === 'cancelled';
    const badgeClass = available
      ? (verificationState === 'verified' || verificationState === 'partial' ? 'verified' : 'candidate')
      : (item.state === 'invalid' ? 'invalid' : 'unsupported');
    const badgeText = available
      ? (testing
          ? browserText(isEn, 'Testing connection…', '正在测试连接…')
          : cancelled
            ? browserText(isEn, 'Test cancelled', '测试已取消')
            : browserVerificationBadge(item, isEn))
      : (item.state === 'invalid' ? browserText(isEn, 'Unavailable', '不可用') : browserText(isEn, 'Not natively supported', '当前原生不支持'));
    const row = el('div', 'browser-discovery-item');
    row.dataset.candidateId = item.id;
    const head = el('div', 'browser-discovery-head');
    head.append(el('span', 'browser-discovery-name', item.label));
    const badges = el('span', 'browser-discovery-badges');
    if (item.is_os_default) badges.append(el('span', 'browser-status-badge default', browserText(isEn, 'System default', '系统默认')));
    badges.append(el('span', `browser-status-badge ${badgeClass}`, badgeText));
    head.append(badges);
    row.append(head);
    const meta = [];
    if (item.channel && item.channel !== 'stable') meta.push(`${browserText(isEn, 'channel', '渠道')} ${item.channel}`);
    if (item.version) meta.push(`${browserText(isEn, 'version', '版本')} ${item.version}`);
    if (item.source) meta.push(`${browserText(isEn, 'source', '来源')} ${browserSourceLabel(item.source, isEn)}`);
    if (item.trust === 'unverified') meta.push(browserText(isEn, 'unverified source', '未验证来源'));
    if (item.auto_eligible) meta.push(browserText(isEn, 'auto-selectable', '可自动选择'));
    if (meta.length) row.append(el('div', 'browser-discovery-meta', meta.join(' · ')));
    if (item.reason) row.append(el('div', 'browser-discovery-reason', item.reason));
    if (cancelled) row.append(el('div', 'browser-discovery-reason', browserText(isEn, 'Test connection cancelled; late results are ignored.', '测试连接已取消；迟到的结果不会覆盖。')));
    if (item.identity_reason && item.source !== 'manual' && !item.auto_eligible) {
      row.append(el('div', 'browser-discovery-reason', `${browserText(isEn, 'Not auto-selected', '不会自动选择')}：${item.identity_reason}`));
    }
    const verification = item.verification;
    if (verification && verification.state !== 'unverified' && verification.state !== 'verifying') {
      if (verification.state === 'verified' || verification.state === 'partial') {
        const protocol = verification.protocol ? ` · ${verification.protocol}` : '';
        const version = verification.version ? ` ${verification.version}` : '';
        const unsupported = (verification.capabilities ?? []).filter(cap => cap.state === 'unsupported').map(cap => cap.name);
        const line = `${browserText(isEn, 'Verified', '验证结果')}：${verification.state === 'partial' ? browserText(isEn, 'partial capabilities', '部分能力可用') : browserText(isEn, 'usable', '可使用')}${protocol}${version}${unsupported.length ? browserText(isEn, `; unsupported: ${unsupported.join(', ')}`, `；不支持：${unsupported.join('、')}`) : ''}`;
        row.append(el('div', 'browser-discovery-reason', line));
      } else {
        const kind = verification.kind ? ` [${verification.kind}]` : '';
        const message = verification.message ? `：${verification.message}` : '';
        row.append(el('div', 'browser-discovery-reason', `${browserText(isEn, 'Verification', '验证')}${kind}${message}`));
      }
    }
    const actions = el('div', 'browser-discovery-actions');
    if (available) {
      const testButton = el('button', 'button ghost small', testing ? browserText(isEn, 'Cancel test', '取消测试') : browserText(isEn, 'Test connection', '测试连接'));
      testButton.type = 'button';
      testButton.disabled = deps.browserCustomBusy || testState?.status === 'cancelling';
      testButton.setAttribute('aria-label', `${testing ? browserText(isEn, 'Cancel test connection for ', '取消测试连接：') : browserText(isEn, 'Test connection for ', '测试连接：')}${item.label}`);
      testButton.addEventListener('click', () => {
        if (testing) void cancelBrowserTest(item);
        else void startBrowserTest(item);
      });
      actions.append(testButton);
      if (!testing) {
        const setDefault = el('button', 'button ghost small', browserText(isEn, 'Set as default', '设为默认'));
        setDefault.type = 'button';
        setDefault.disabled = deps.browserSaving || deps.browserCustomBusy;
        setDefault.setAttribute('aria-label', `${browserText(isEn, 'Set as default browser: ', '设为默认浏览器：')}${item.label}`);
        setDefault.addEventListener('click', () => {
          deps.browserDraft = item.id;
          void saveBrowserSettings(item.id);
        });
        actions.append(setDefault);
      }
    }
    if (item.source === 'manual') {
      const removeButton = el('button', 'button ghost small', browserText(isEn, 'Remove', '移除'));
      removeButton.type = 'button';
      removeButton.disabled = deps.browserCustomBusy;
      removeButton.setAttribute('aria-label', `${browserText(isEn, 'Remove manual browser configuration: ', '移除手动浏览器配置：')}${item.label}`);
      removeButton.addEventListener('click', () => void removeCustomBrowser(item));
      actions.append(removeButton);
    }
    if (actions.childNodes.length) row.append(actions);
    if (item.path || item.signature || item.publisher || verification?.capabilities?.length) {
      const details = el('details', 'browser-discovery-details');
      details.append(el('summary', undefined, browserText(isEn, 'Path and technical facts', '路径与技术信息')));
      if (item.path) details.append(el('div', 'browser-discovery-path', item.path));
      const technical = [];
      if (item.signature && item.signature !== 'unknown') technical.push(`${browserText(isEn, 'signature', '签名')} ${item.signature}`);
      if (item.publisher) technical.push(`${browserText(isEn, 'publisher', '发布者')} ${item.publisher}`);
      if (item.trust) technical.push(`${browserText(isEn, 'trust', '信任')} ${item.trust}`);
      if (item.protocol_hint) technical.push(`${browserText(isEn, 'protocol hint', '协议提示')} ${item.protocol_hint}`);
      if (verification?.protocol) technical.push(`${browserText(isEn, 'protocol', '协议')} ${verification.protocol}${verification.version ? ` ${verification.version}` : ''}`);
      if (verification?.capabilities?.length) {
        const supported = verification.capabilities.filter(cap => cap.state === 'supported').map(cap => cap.name);
        const unsupported = verification.capabilities.filter(cap => cap.state === 'unsupported').map(cap => cap.name);
        if (supported.length) technical.push(`${browserText(isEn, 'capabilities', '能力')} ${supported.join(', ')}`);
        if (unsupported.length) technical.push(`${browserText(isEn, 'unsupported', '不支持')} ${unsupported.join(', ')}`);
        const unverified = verification.capabilities.filter(cap => cap.state === 'unverified').map(cap => cap.name);
        if (unverified.length) technical.push(`${browserText(isEn, 'unverified', '暂未验证')} ${unverified.join(', ')}`);
      }
      if (technical.length) details.append(el('div', 'browser-discovery-path', technical.join(' · ')));
      row.append(details);
    }
    list.append(row);
  }
  content.append(list);
  appendBrowserProfilesSection(content);
}

function renderAgentOptions(content) {
  content.append(el('h3', 'settings-block-title', '执行与协作'));
  content.append(el(
    'p',
    'settings-lead',
    '作用于之后的回合，写入全局 config.toml。',
  ));
  if (deps.agentOptionsState.status !== 'ready') {
    if (deps.agentOptionsState.status === 'error') {
      content.append(el('div', 'settings-note', `读取执行选项失败：${deps.agentOptionsState.error}`));
      const retry = el('button', 'button ghost small', '重试');
      retry.type = 'button';
      retry.addEventListener('click', () => refreshAgentOptions());
      content.append(retry);
    } else {
      content.append(el('div', 'settings-note', '正在读取执行选项…'));
      if (deps.agentOptionsState.status === 'idle') void refreshAgentOptions();
    }
    return;
  }
  if (!deps.agentOptionsForm) deps.agentOptionsForm = { ...deps.agentOptionsState.data };
  const form = deps.agentOptionsForm;
  const group = el('div', 'settings-group');
  const toggle = (key, label, desc) => group.append(deps.settingRow(label, desc, deps.switchControl(form[key], value => {
    form[key] = value;
    deps.renderSettings();
  }, { label })));
  toggle('delegation', '允许委派子智能体', '关闭后模型不再获得 spawn_agent，已有子任务不受影响。');
  toggle('co_author', 'Git 提交署名', 'Agent 提交时追加 CodeLeveler 与模型署名；关闭后只保留提交者。');
  toggle('prompt_suggestions', '空闲输入建议', '空闲时用模型预测下一条输入；关闭后不再发起该调用。');
  toggle('away_summary', '回合后摘要', '每回合结束后生成一行回顾；关闭后不再发起该调用。');
  const row = el('div', 'search-save-row');
  if (deps.agentOptionsNote) row.append(el('span', `search-save-note ${deps.agentOptionsNote.tone ?? ''}`, deps.agentOptionsNote.text));
  const save = el('button', 'button primary', deps.agentOptionsSaving ? '正在保存…' : '保存执行选项');
  save.type = 'button';
  save.disabled = deps.agentOptionsSaving;
  save.addEventListener('click', () => saveAgentOptions());
  row.append(save);
  group.append(row);
  content.append(group);
}

function presetTabs() {
  const bar = el('div', 'settings-tabs');
  bar.setAttribute('role', 'tablist');
  bar.setAttribute('aria-label', 'Agent 与技能');
  for (const [id, label] of [['agent', 'Agent'], ['skills', '技能']]) {
    const button = el('button', 'settings-tab');
    button.type = 'button';
    button.dataset.pane = id;
    button.setAttribute('role', 'tab');
    button.setAttribute('aria-selected', deps.presetPane === id ? 'true' : 'false');
    button.textContent = label;
    button.addEventListener('click', () => {
      if (deps.presetPane === id) return;
      deps.presetPane = id;
      deps.renderSettings();
      deps.$('settings-content').querySelector(`.settings-tab[data-pane="${id}"]`)?.focus({ preventScroll: true });
    });
    bar.append(button);
  }
  return wireTabs(bar);
}

function renderPresetSettings(content) {
  const head = el('div', 'settings-page-head');
  head.append(el('h2', undefined, 'Agent 与技能'));
  content.append(head, presetTabs());
  if (deps.presetPane === 'skills') {
    renderSkillsSettings(content);
    return;
  }
  content.append(el('p', 'settings-lead', '执行模式在顶栏或输入区切换，只影响之后的回合。'));
  renderAgentOptions(content);
  renderThinkingSettings(content);
  renderBrowserSettings(content);
}

/** The Skills half of "Agent 与技能". The Runtime registry is the only row
 *  source; this section adds presentation, one refresh, and a read-only
 *  inspector. It never approves a definition: authorization happens only when
 *  an Agent's turn actually needs an untrusted package. */
function renderSkillsSettings(content) {
  content.append(el(
    'p',
    'settings-lead',
    '未信任的技能列在这里。只有 Agent 实际使用时才请求授权。',
  ));
  if (!deps.current) {
    content.append(el('div', 'settings-note', '打开会话后可读取 Runtime 的 Skills。'));
    return;
  }
  if (deps.skillRead?.owner !== deps.current.session.id || deps.skillRead.status === 'idle' || deps.skillRead.status === 'pending') {
    content.append(el('div', 'settings-note', '正在从 Runtime 读取技能…'));
    return;
  }
  if (deps.skillRead.status === 'unknown') {
    content.append(el('div', 'settings-note', deps.skillRead.error ?? '技能读取失败'));
    const retry = el('button', 'button ghost small', '重试');
    retry.type = 'button';
    retry.addEventListener('click', () => requestSkills({ force: true }));
    content.append(retry);
    return;
  }
  const rows = deps.skillRead.data?.skills ?? [];
  const problems = deps.skillRead.data?.problems ?? [];
  const head = el('div', 'provider-page-head skill-page-head');
  const counts = skillCounts(rows);
  head.append(el('div', 'provider-config-meta', `可用 ${counts.available} · 未信任 ${counts.untrusted} · 已禁用 ${counts.disabled} · 无效 ${counts.invalid}`));
  const refresh = el('button', 'button ghost small', '刷新');
  refresh.type = 'button';
  refresh.addEventListener('click', () => {
    deps.skillDetail = null;
    requestSkills({ force: true });
  });
  head.append(refresh);
  content.append(head);
  if (!rows.length && !problems.length) {
    const empty = el('div', 'settings-card');
    empty.append(
      el('h3', undefined, '还没有技能'),
      el('p', undefined, '项目和用户目录里都没有。这里不会安装或下载。'),
    );
    content.append(empty);
  }
  for (const section of skillSections(rows)) {
    const group = el('div', 'skill-section');
    const label = el('div', 'skill-section-head');
    label.append(el('span', `skill-state ${section.tone}`), el('span', 'skill-section-label', `${section.label}（${section.rows.length}）`));
    group.append(label);
    for (const skill of section.rows) group.append(skillCard(skill));
    content.append(group);
  }
  if (problems.length) {
    content.append(el('h4', 'settings-subhead', '无法读取的目录'));
    for (const problem of problems) {
      const card = el('div', 'settings-card skill-problem');
      card.append(el('div', 'skill-name', problem.location));
      card.append(el('div', 'settings-note', `${skillScopeLabel(problem.scope)} · ${skillSourceLabel(problem.source)}：${problem.error}`));
      content.append(card);
    }
  }
}

function skillCounts(rows) {
  return {
    available: rows.filter(skill => skill.status === 'available').length,
    untrusted: rows.filter(skill => skill.status === 'untrusted').length,
    disabled: rows.filter(skill => skill.status === 'disabled').length,
    invalid: rows.filter(skill => skill.status === 'invalid').length,
  };
}

function skillCard(skill) {
  const card = el('div', 'settings-card skill-card');
  card.dataset.skill = skill.name;
  const view = skillStatusView(skill);
  const head = el('div', 'skill-card-head');
  head.append(el('span', `skill-state ${view.tone}`), el('span', 'skill-name', skill.name));
  head.append(el('span', 'provider-tag', skillSourceLabel(skill.source)));
  head.append(el('span', 'provider-tag', skillScopeLabel(skill.scope)));
  head.append(el('span', `skill-state-label ${view.tone}`, view.label));
  card.append(head);
  if (skill.description) card.append(el('div', 'skill-description', skill.description));
  if (skill.status !== 'available') card.append(el('div', 'skill-status-detail', skillStatusDetail(skill)));
  if (skill.location) {
    const location = el('div', 'skill-location', skill.location);
    location.title = skill.location;
    card.append(location);
  }
  for (const flag of skillFlags(skill)) card.append(el('span', 'provider-tag skill-flag', flag));
  if (skill.shadowed?.length) {
    const shadowed = el('div', 'settings-note');
    shadowed.textContent = `遮蔽了：${skill.shadowed.map(item => `${skillScopeLabel(item.scope)} · ${skillSourceLabel(item.source)}${item.error ? `（${item.error}）` : ''}`).join('，')}`;
    card.append(shadowed);
  }
  const actions = el('div', 'settings-actions provider-actions');
  const sameDetail = deps.skillDetail?.name === skill.name;
  const inspect = el('button', 'button ghost small', sameDetail
    ? (deps.skillDetail.status === 'failed' ? '重试' : '收起详情')
    : '查看详情');
  inspect.type = 'button';
  inspect.addEventListener('click', () => {
    if (sameDetail && deps.skillDetail.status !== 'failed') {
      deps.skillDetail = null;
      paintSkills();
      return;
    }
    selectSkill(skill.name);
  });
  actions.append(inspect);
  card.append(actions);
  if (deps.skillDetail?.name === skill.name) card.append(skillDetailPanel());
  return card;
}

function skillDetailPanel() {
  const panel = el('div', 'skill-detail');
  if (deps.skillDetail.status === 'pending') {
    panel.append(el('div', 'settings-note', '正在读取技能内容…'));
    return panel;
  }
  if (deps.skillDetail.status === 'failed') {
    panel.append(el('div', 'schedule-banner error', deps.skillDetail.error ?? '技能内容读取失败'));
    return panel;
  }
  const detail = deps.skillDetail.data;
  if (!detail) {
    panel.append(el('div', 'settings-note', 'Runtime 没有返回技能详情。'));
    return panel;
  }
  const entry = detail.entry ?? {};
  const view = skillStatusView(entry);
  const facts = el('div', 'provider-facts');
  const ownedSlashIds = new Set(deps.commandCatalog().filter(command => command.kind !== 'skill').map(command => command.id));
  for (const [label, value] of [
    ['来源', skillSourceLabel(entry.source)],
    ['范围', skillScopeLabel(entry.scope)],
    ['位置', entry.location],
    ['状态', view.label],
    ['斜杠调用', `/${skillSlashName(entry, ownedSlashIds)}`],
  ]) if (value) facts.append(el('span', 'provider-fact', `${label}：${value}`));
  panel.append(facts);
  if (entry.status === 'untrusted') {
    panel.append(el('div', 'schedule-banner notice', '此技能尚未被信任：下面是当前定义的预览，仅供你审阅，不会进入模型上下文。授权只会在 Agent 实际使用它时请求。'));
  }
  if (detail.body) {
    const body = el('pre', 'skill-body');
    body.textContent = detail.body;
    panel.append(body);
  } else {
    panel.append(el('div', 'settings-note', entry.reason ?? 'Runtime 没有提供技能正文。'));
  }
  if (detail.body_truncated) panel.append(el('div', 'settings-note', '预览已被截断；授权请求会展示其覆盖的完整定义内容。'));
  for (const group of skillBundledFiles(detail)) {
    const line = el('div', 'settings-note', `${group.label}：${group.rows.join('、')}`);
    panel.append(line);
  }
  return panel;
}
  return {
    requestHomeSkills,
    requestSkills,
    consumeSkillEvent,
    consumeReviewEvent,
    paintSkills,
    resetSkillsForSessionChange,
    refreshSearchSettings,
    renderSearchSettings,
    refreshAgentOptions,
    refreshThinkingSettings,
    refreshBrowserSettings,
    consumeBrowserTestEvent,
    renderPresetSettings,
  };
}