// DOM helpers that keep runtime diagnostics out of primary copy but one
// disclosure away. The text itself comes from errors.mjs (structured codes).
import { el } from '../ui.mjs';

export function appendTechnicalDetail(container, detail) {
  const text = String(detail ?? '').trim();
  if (!text) return;
  const details = el('details', 'ms-tech-details');
  const summary = el('summary', undefined, '技术信息');
  const pre = el('pre', 'ms-tech-detail');
  pre.textContent = text;
  details.append(summary, pre);
  container.append(details);
}