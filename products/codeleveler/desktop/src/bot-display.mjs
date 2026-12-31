import { confirmDialog } from './ui.mjs';
import { thinkingLevelLabel } from './provider-settings.mjs';

export const THINKING_LEVELS = Object.freeze(['auto', 'off', 'minimal', 'low', 'medium', 'high', 'max']);
const THINKING_EN = Object.freeze({ auto: 'Auto', off: 'Off', minimal: 'Minimal', low: 'Low', medium: 'Medium', high: 'High', max: 'Max' });

/** Two model references name the same route only when provider and model both match. */
export function sameModelRef(a, b) {
  return !!a && !!b && a.provider === b.provider && a.model === b.model;
}

/** The Desktop model-list projection is additive; missing fields stay unknown, not invented. */
export function normalizeModelCatalog(data) {
  const value = data && typeof data === 'object' && !Array.isArray(data) ? data : {};
  const ref = model => model && typeof model.provider === 'string' && typeof model.model === 'string'
    ? { provider: model.provider, model: model.model } : null;
  return {
    models: Array.isArray(value.models) ? value.models.map(ref).filter(Boolean) : [],
    default_model: ref(value.default_model),
    thinking: Array.isArray(value.thinking)
      ? value.thinking.filter(entry => entry && ref(entry.model)).map(entry => ({
        model: ref(entry.model),
        state: entry.state && typeof entry.state === 'object' && !Array.isArray(entry.state) ? entry.state : null,
      }))
      : [],
  };
}

/** One shared, deduplicated listModels reader keyed by the bridge workspace selection. */
export function createModelCatalog(api) {
  const entries = new Map();
  const keyOf = selection => selection ?? null;
  return {
    state(selection) { return entries.get(keyOf(selection)) ?? { status: 'idle', data: null, error: null }; },
    ready(selection) { const entry = entries.get(keyOf(selection)); return entry?.status === 'ready' ? entry.data : null; },
    load(selection, { refresh = false } = {}) {
      const key = keyOf(selection);
      const existing = entries.get(key);
      if (existing?.status === 'ready' && !refresh) return Promise.resolve(existing.data);
      if (existing?.status === 'loading' && !refresh) return existing.promise;
      const record = { status: 'loading', data: existing?.status === 'ready' ? existing.data : null, error: null, promise: null };
      entries.set(key, record);
      record.promise = Promise.resolve().then(() => {
        if (typeof api?.listModels !== 'function') throw new Error('Model list unavailable');
        return api.listModels(key);
      }).then(data => {
        const normalized = normalizeModelCatalog(data);
        // A refresh replaces the record; a late response from the superseded
        // request must not overwrite the newer state for the same key.
        if (entries.get(key) === record) entries.set(key, { status: 'ready', data: normalized, error: null });
        return normalized;
      }, error => {
        if (entries.get(key) === record) entries.set(key, { status: 'error', data: null, error: error?.message || String(error) });
        throw error;
      });
      return record.promise;
    },
    clear() { entries.clear(); },
  };
}

/** The host-projected thinking state for one exact model, or null when none was reported. */
export function thinkingStateFor(catalog, model) {
  if (!model || !catalog || !Array.isArray(catalog.thinking)) return null;
  return catalog.thinking.find(entry => entry && sameModelRef(entry.model, model))?.state ?? null;
}

export function thinkingChoices(state) {
  if (!state || !Array.isArray(state.choices)) return [];
  if (state.access != null && state.access !== 'adjustable') return [];
  return state.choices.filter(level => THINKING_LEVELS.includes(level));
}

export function thinkingStrengthChoices(state) {
  return thinkingChoices(state).filter(level => level !== 'auto' && level !== 'off');
}

export function isThinkingStrength(level) {
  return THINKING_LEVELS.includes(level) && level !== 'auto' && level !== 'off';
}

/**
 * Apply one select change to the draft target. Returns false without touching
 * the target when the value is not offered by the Host-projected state, so a
 * stale option can never silently change or clear the thinking setting.
 */
export function applyThinkingChoice(target, prop, field, value, state) {
  if (!target) return false;
  if (field === 'mode') {
    if (value === 'inherit') { target[prop] = null; return true; }
    if (value === 'auto' || value === 'off') {
      if (!thinkingChoices(state).includes(value)) return false;
      target[prop] = value;
      return true;
    }
    // Custom only keeps an existing explicit strength; it never invents one.
    if (value === 'custom') return isThinkingStrength(target[prop]);
    return false;
  }
  if (field === 'strength') {
    if (!isThinkingStrength(value) || !thinkingStrengthChoices(state).includes(value)) return false;
    target[prop] = value;
    return true;
  }
  return false;
}

/** None (inherit) is distinct from Some(Auto), Some(Off) and explicit strengths. */
export function thinkingModeValue(thinking) {
  if (thinking == null) return 'inherit';
  if (thinking === 'auto' || thinking === 'off') return thinking;
  return 'custom';
}

/**
 * Whether an explicit thinking setting can be sent to the target model.
 * Inherit is always compatible; an absent capability stays unknown instead of
 * being guessed, and a level outside the host's choices is never substituted.
 */
export function thinkingCompatibility(thinking, state) {
  if (thinking == null) return { compatible: true, unknown: false, reason: null };
  if (!state || !Array.isArray(state.choices)) return { compatible: true, unknown: true, reason: 'unknown' };
  if (state.access != null && state.access !== 'adjustable') {
    return { compatible: false, unknown: false, reason: state.access };
  }
  if (!state.choices.includes(thinking)) return { compatible: false, unknown: false, reason: 'unsupported_level' };
  return { compatible: true, unknown: false, reason: null };
}

/** Reuse the composer's thinking labels; English names remain the same vocabulary. */
export function thinkingLevelText(level, offMode = null, locale = 'zh') {
  if (locale === 'en') return level === 'off' && offMode === 'between_tools' ? 'Off (up-front only)' : (THINKING_EN[level] ?? String(level));
  return thinkingLevelLabel(level, offMode);
}

/** Lightweight Bot-list model text. It never fetches per Bot; callers pass shared catalog data. */
export function botModelSummary(bot, catalog, ui) {
  const model = bot?.config?.model ?? null;
  if (model) {
    const known = catalog && Array.isArray(catalog.models) ? catalog.models : null;
    const unavailable = !!known && !known.some(entry => sameModelRef(entry, model));
    return {
      text: model.model + (unavailable ? ui(' · 不可用', ' · unavailable') : ''),
      tooltip: `${ui('模型', 'Model')}：${model.model} · ${ui('提供商', 'Provider')}：${model.provider}`
        + (unavailable ? ` · ${ui('模型不可用', 'Model unavailable')}` : ''),
      inherit: false, unavailable, model, provider: model.provider,
    };
  }
  const defaultModel = catalog?.default_model ?? null;
  if (defaultModel) {
    return {
      text: `${ui('跟随默认', 'Follow default')} · ${defaultModel.model}`,
      tooltip: `${ui('跟随默认模型', 'Follow default model')} · ${ui('当前默认', 'Current default')}：${defaultModel.model} · ${defaultModel.provider}`,
      inherit: true, unavailable: false, model: defaultModel, provider: defaultModel.provider,
    };
  }
  return {
    text: ui('跟随默认', 'Follow default'),
    tooltip: ui('跟随默认模型', 'Follow default model'),
    inherit: true, unavailable: false, model: null, provider: null,
  };
}

export const esc = value => String(value ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

export function field(name, label, value = '', type = 'text') {
  return `<div class="bot-field"><label>${esc(label)}<input type="${type}" data-bot-field="${name}" value="${esc(value)}"${type === 'number' ? ' min="1" step="1"' : ''}></label></div>`;
}

export function select(name, label, options, current) {
  return `<div class="bot-field"><label>${esc(label)}<select data-bot-field="${name}">${options.map(([key, text]) => `<option value="${esc(key)}" ${key === current ? 'selected' : ''}>${esc(text)}</option>`).join('')}</select></label></div>`;
}

export function botDisplay(ui) {
  const fmtTime = raw => {
    if (!raw) return '—';
    const date = new Date(raw);
    if (Number.isNaN(date.getTime())) return String(raw);
    return date.toLocaleString(ui('zh-CN', 'en-US'), { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });
  };
  const badge = (labels, tone) => `<span class="bot-badge ${esc(tone || labels[2] || 'muted')}">${esc(ui(labels[0], labels[1]))}</span>`;
  const permLabel = p => p === 'assisted' ? ui('替我审批', 'Assisted') : p === 'full_access' ? ui('完全访问', 'Full') : ui('请求批准', 'Request approval');
  const confirm = options => confirmDialog({ cancel: ui('取消', 'Cancel'), ...options });
  return { badge, fmtTime, permLabel, confirm };
}
