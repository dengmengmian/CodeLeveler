import { el, iconNode, iconButton } from './ui.mjs';
import { fileIcon } from './icons.mjs';

// Persist references, never page titles, commands, file bytes or in-flight work.
export function workspaceReference(tab) {
  const { id, kind, title } = tab;
  if (kind === 'preview') {
    const { path, renderer, wrap, targetLine, targetLineEnd } = tab;
    return { id, kind, title, path, renderer, wrap, targetLine, targetLineEnd };
  }
  if (kind === 'terminal') {
    const { terminalId, mode, commandId, executionId } = tab;
    return { id, kind, title: '终端', terminalId, mode, commandId, executionId };
  }
  if (kind === 'browser') return { id, kind, title: '浏览器', browserId: tab.browserId };
  if (kind === 'start' || kind === 'new-tab') return { id, kind: 'new-tab', title: '新标签页' };
  return tab;
}

export function workspaceAddress(input) {
  let value = input.trim();
  if (/^(?:localhost|127(?:\.\d{1,3}){3}|\[::1\]):\d+(?:[/?#]|$)/i.test(value)) value = 'http://' + value;
  if (!/^[a-z][a-z\d+.-]*:/i.test(value)) return null;
  try {
    const url = new URL(value);
    if (value.length <= 8192 && !/[\s\x00-\x1f\x7f]/.test(value)
      && /^https?:\/\//i.test(value) && url.hostname && !url.username && !url.password) return url.href;
  } catch { /* The address field reports malformed and forbidden URLs together. */ }
  return false;
}

export function workspaceSearch({ sessionId, filesList, browse, openFile, openPage, active }) {
  const node = el('div', 'workspace-search');
  const field = el('div', 'workspace-search-field');
  const input = el('input', 'workspace-query');
  input.placeholder = '搜索文件或输入 URL';
  input.autocomplete = 'off';
  input.spellcheck = false;
  input.maxLength = 8192;
  input.setAttribute('aria-label', input.placeholder);
  input.setAttribute('role', 'combobox');
  input.setAttribute('aria-autocomplete', 'list');
  const searchId = crypto.randomUUID();
  const list = el('div', 'workspace-results');
  list.id = 'workspace-results-' + searchId;
  list.setAttribute('role', 'listbox');
  input.setAttribute('aria-controls', list.id);
  const status = el('div', 'workspace-search-status');
  status.setAttribute('role', 'status');
  field.append(iconNode('search', { size: 17 }), input);
  if (sessionId) {
    const files = iconButton('folder', '工作区文件', { size: 16, tooltip: '工作区文件' });
    files.classList.add('workspace-files');
    files.addEventListener('click', browse);
    field.append(files);
  }
  node.append(field, list, status);
  let revision = 0;
  let pending = false;
  let timer;
  let selected = -1;
  let results = [];
  function select(index) {
    list.children[selected]?.setAttribute('aria-selected', 'false');
    selected = index;
    const row = list.children[selected];
    if (!row) { input.removeAttribute('aria-activedescendant'); return; }
    row.setAttribute('aria-selected', 'true');
    input.setAttribute('aria-activedescendant', row.id);
    row.scrollIntoView({ block: 'nearest' });
  }
  function present(items, message = '') {
    results = items;
    list.replaceChildren();
    input.setAttribute('aria-expanded', String(items.length > 0));
    status.textContent = message;
    for (const [index, result] of items.entries()) {
      const button = el('button', 'workspace-result');
      button.type = 'button';
      button.setAttribute('role', 'option');
      button.setAttribute('aria-selected', 'false');
      button.tabIndex = -1;
      button.id = list.id + '-' + index;
      button.title = result.label;
      button.append(result.url ? iconNode('globe', { size: 16 }) : fileIcon(result.label), el('span', undefined, result.label));
      button.addEventListener('click', () => activate(result));
      list.append(button);
    }
    select(items.length ? 0 : -1);
  }
  function activate(result) {
    if (!active()) return;
    if (result.url) openPage(result.url);
    else openFile(result.label);
  }
  function cancel() {
    revision++;
    clearTimeout(timer);
    if (pending) {
      pending = false;
      void filesList({ sessionId, searchId, query: null }).catch(() => {});
    }
  }
  function update() {
    cancel();
    const query = input.value.trim();
    const url = workspaceAddress(query);
    if (!query) return present([]);
    if (url === false) return present([], '请输入不含凭据的 HTTP 或 HTTPS 地址');
    if (url) return present([{ label: url, url }]);
    if (!sessionId) return present([], '当前会话没有工作区，可输入网页地址');
    present([], '正在搜索…');
    const generation = revision;
    timer = setTimeout(async () => {
      if (!active()) return;
      pending = true;
      try {
        const { paths, truncated } = await filesList({ sessionId, searchId, query });
        if (generation !== revision || !active()) return;
        present(paths.map(label => ({ label })), truncated ? '仅显示部分结果，请缩小搜索范围' : paths.length ? '' : '未找到文件');
      } catch (error) {
        if (generation === revision && active()) present([], error.message || '无法搜索文件');
      } finally {
        if (generation === revision) pending = false;
      }
    }, 120);
  }
  input.addEventListener('input', update);
  input.addEventListener('keydown', event => {
    if (event.isComposing) return;
    if (event.key === 'Escape' && input.value) { input.value = ''; update(); }
    else if (event.key === 'Enter' && results[selected]) activate(results[selected]);
    else if (results.length && ['ArrowUp', 'ArrowDown'].includes(event.key)) {
      select((selected + (event.key === 'ArrowUp' ? -1 : 1) + results.length) % results.length);
    } else return;
    event.preventDefault();
    event.stopPropagation();
  });
  present([]);
  return { node, input, cancel, update };
}

// Keep a page across synchronous dock moves. Release PDF.js and the canvas
// when the preview actually goes away, even on a session switch or collapse.
export function workspacePdf(pdf) {
  if (pdf.node) return pdf.node;
  if (!globalThis.customElements.get('workspace-pdf')) {
    globalThis.customElements.define('workspace-pdf', class extends globalThis.HTMLElement {
      disconnectedCallback() {
        globalThis.queueMicrotask(() => { if (!this.isConnected) this.dispose(); });
      }
    });
  }
  const node = pdf.node = el('workspace-pdf');
  const controls = el('div', 'preview-code-banner');
  const status = el('span', undefined, '正在加载 PDF…');
  const back = el('button', 'button secondary small', '上一页');
  const next = el('button', 'button secondary small', '下一页');
  back.type = next.type = 'button';
  back.disabled = next.disabled = true;
  const canvas = el('canvas');
  canvas.hidden = true;
  controls.append(back, status, next);
  node.append(controls, canvas);
  let controller;
  node.dispose = () => {
    if (pdf.node !== node) return;
    delete pdf.node;
    void controller?.destroy();
    canvas.width = canvas.height = 0;
  };
  async function render(page) {
    back.disabled = next.disabled = true;
    try {
      if (!controller) {
        const { createPdfDocumentController } = await import('./mindspace/pdf-reader.mjs');
        if (pdf.node !== node) return;
        controller = createPdfDocumentController(pdf.base64);
      }
      const count = await controller.pageCount();
      if (pdf.node !== node) return;
      const result = await controller.renderPageToCanvas(page, canvas, { width: Math.min(node.clientWidth || 600, 1440), maxPixels: 16000000 });
      if (pdf.node !== node || !result) return;
      pdf.page = result.page;
      canvas.hidden = false;
      status.textContent = pdf.page + ' / ' + count;
      back.disabled = pdf.page <= 1;
      next.disabled = pdf.page >= count;
    } catch {
      if (pdf.node !== node) return;
      canvas.hidden = true;
      controls.replaceChildren(el('span', 'review-status error', 'PDF 无法预览，请重新读取或使用外部应用打开'));
    }
  }
  back.addEventListener('click', () => void render(pdf.page - 1));
  next.addEventListener('click', () => void render(pdf.page + 1));
  void render(pdf.page ?? 1);
  return node;
}

// Git metadata and unified diff headers are evidence of a change type.
// An absent or binary hunk has no meaningful line total.
export function workspaceChange({ patch = '', added, removed }) {
  const counts = Number.isInteger(added) && Number.isInteger(removed)
    && added + removed > 0 && !/^Binary files |^GIT binary patch/m.test(patch);
  let type = '变更';
  if (/^rename from .+\nrename to /m.test(patch)) type = '重命名';
  else if (/^deleted file mode |^\+\+\+ \/dev\/null(?:\t|$)/m.test(patch)) type = '删除';
  else if (/^new file mode |^--- \/dev\/null(?:\t|$)/m.test(patch)) type = '新增';
  else if (counts || /^@@ /m.test(patch)) type = '修改';
  return { type, counts };
}
