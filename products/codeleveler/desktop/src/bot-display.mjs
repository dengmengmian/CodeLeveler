import { confirmDialog } from './ui.mjs';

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
