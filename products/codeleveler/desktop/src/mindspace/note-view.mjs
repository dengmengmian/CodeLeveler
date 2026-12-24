// Markdown note view: reading mode (safe DOM Markdown with wikilinks) and
// editing mode backed by the owned CodeMirror 6 adapter. The workspace owns
// revisions, CAS and the conflict UI; this module only projects them.
import { el, iconNode } from '../ui.mjs';
import { renderMarkdown } from '../markdown.mjs';
import { createMarkdownEditorAdapter } from './editor-adapter.mjs';
import { formatTime, stripMarkdownFrontmatter } from './store.mjs';
import { localizeRuntimeError } from './errors.mjs';
import { appendTechnicalDetail } from './error-view.mjs';

function noteState(ws, nodeId) {
  let note = ws.state.notes[nodeId];
  if (!note) {
    note = {
      detail: null, loading: false, error: null, query: null,
      mode: 'read', savedContent: '', draft: '', baseHash: null, baseRevision: null,
      dirty: false, selection: null, conflict: null, externalChanged: false, saving: false,
      revision: { id: null, detail: null, loading: false, error: null, query: null },
    };
    ws.state.notes[nodeId] = note;
  }
  return note;
}

export function renderNoteView(ws, host, nodeId) {
  const note = noteState(ws, nodeId);
  const article = el('article', 'ms-document ms-note-view');
  host.append(article);
  let adapter = null;
  let destroyed = false;
  let pillNode = null;

  function paint() {
    if (destroyed) return;
    const detail = note.detail;
    const summary = detail?.node;
    article.replaceChildren();

    if (!detail && note.loading) {
      article.append(el('div', 'ms-state ms-loading', '正在读取笔记…'));
      return;
    }
    if (!detail && note.error) {
      const copy = localizeRuntimeError(note.error, { context: 'note' });
      article.append(el('div', 'ms-state ms-error'));
      article.lastChild.append(
        el('strong', undefined, '笔记不可用'),
        el('p', undefined, copy.message),
      );
      appendTechnicalDetail(article.lastChild, copy.detail);
      const retry = el('button', 'button secondary small', '重新读取');
      retry.type = 'button';
      retry.addEventListener('click', () => ws.reloadNote(nodeId));
      article.lastChild.append(retry);
      return;
    }
    if (!detail) return;

    const title = summary.title || summary.path || '未命名笔记';
    article.dataset.nodeId = nodeId;
    article.dataset.mode = note.mode;
    const titleNode = el('h1', 'ms-doc-title');
    titleNode.textContent = title;
    const sub = el('div', 'ms-doc-sub');
    const updated = formatTime(summary.updated_at);
    const savedLabel = note.dirty ? '● 未保存草稿' : (note.mode === 'edit' ? '编辑中' : '已保存');
    const savePill = el('span', `ms-pill${note.dirty ? ' ms-pill-dirty' : ''}`, savedLabel);
    pillNode = savePill;
    sub.append(savePill, el('span', 'ms-dot-sep', '·'), el('span', undefined, summary.path || '本地 Vault'), el('span', 'ms-dot-sep', '·'), el('span', undefined, `更新于 ${updated}`));
    article.append(titleNode, sub);

    if (note.error) {
      const copy = localizeRuntimeError(note.error, { context: 'note' });
      const banner = el('div', 'ms-banner ms-banner-warning');
      banner.setAttribute('role', 'status');
      banner.append(el('span', 'ms-banner-text', copy.message));
      appendTechnicalDetail(banner, copy.detail);
      article.append(banner);
    }
    if (note.externalChanged && note.dirty) {
      const warning = el('div', 'ms-banner ms-banner-warning');
      warning.setAttribute('role', 'status');
      warning.append(
        iconNode('alert', { size: 14 }),
        el('span', undefined, '笔记已在外部修改；当前草稿保留，保存时会做 CAS 校验，不会直接覆盖。'),
      );
      article.append(warning);
    }

    if (note.conflict) {
      article.append(renderConflict(note));
    }

    if (note.mode === 'edit') {
      if (detail.content_truncated) {
        article.append(el('div', 'ms-state ms-error', '内容超过显示上限，只能只读查看，避免覆盖完整文件。'));
        return;
      }
      const editorWrap = el('div', 'ms-editor-wrap');
      const formatBar = el('div', 'ms-editor-formatbar');
      const addFormat = (label, titleText, kind) => {
        const button = el('button', 'ms-format-btn', label);
        button.type = 'button';
        button.title = titleText;
        button.setAttribute('aria-label', titleText);
        button.disabled = Boolean(ws.state.action);
        button.addEventListener('click', () => ws.formatActive(kind));
        formatBar.append(button);
      };
      addFormat('B', '加粗选中文字（**text**）', 'bold');
      addFormat('H', '设为标题（## ）', 'heading');
      addFormat('[[ ]]', '插入 Wikilink', 'wikilink');
      addFormat('`', '行内代码', 'code');
      const viewSwitch = el('div', 'ms-editor-view-switch');
      viewSwitch.setAttribute('role', 'group');
      viewSwitch.setAttribute('aria-label', 'Frontmatter 与 Markdown 视图');
      const bodyButton = el('button', 'ms-editor-view-btn', '正文');
      bodyButton.type = 'button';
      bodyButton.dataset.frontmatterView = 'body';
      const sourceButton = el('button', 'ms-editor-view-btn', '完整源码');
      sourceButton.type = 'button';
      sourceButton.dataset.frontmatterView = 'source';
      viewSwitch.append(bodyButton, sourceButton);
      const formatHint = el('span', 'ms-format-hint', 'Markdown · ⌘S 保存');
      formatBar.append(viewSwitch, formatHint);
      editorWrap.append(formatBar);
      const editorHost = el('div', 'ms-editor-host');
      editorHost.dataset.nodeId = nodeId;
      editorWrap.append(editorHost);
      article.append(editorWrap);
      let currentFrontmatter = null;
      const syncFrontmatterUi = state => {
        if (!state) return;
        currentFrontmatter = state;
        const view = state.viewMode === 'source' ? 'source' : 'body';
        const invalid = Boolean(state.hasFrontmatter && !state.valid);
        bodyButton.classList.toggle('active', view === 'body');
        bodyButton.setAttribute('aria-pressed', String(view === 'body'));
        bodyButton.disabled = Boolean(ws.state.action) || invalid;
        bodyButton.title = invalid
          ? 'Frontmatter 无法解析，已保留完整源码；修复后可返回正文'
          : '默认：正文编辑，Frontmatter 折叠为属性摘要';
        sourceButton.classList.toggle('active', view === 'source');
        sourceButton.setAttribute('aria-pressed', String(view === 'source'));
        sourceButton.disabled = Boolean(ws.state.action);
        sourceButton.title = '查看并编辑完整 Markdown 源码（包含 Frontmatter）';
        const fmState = !state.hasFrontmatter ? 'none' : (state.valid ? 'valid' : 'invalid');
        editorHost.dataset.frontmatterView = view;
        editorHost.dataset.frontmatterState = fmState;
        editorWrap.dataset.frontmatterView = view;
        editorWrap.dataset.frontmatterState = fmState;
        formatHint.textContent = view === 'source'
          ? (invalid ? 'Frontmatter 无法解析 · 完整源码已保留' : '完整源码 · ⌘S 保存')
          : 'Markdown · ⌘S 保存';
        note.frontmatterView = view;
      };
      const switchFrontmatterView = mode => {
        if (!adapter) return;
        const next = adapter.setFrontmatterView(mode) ?? adapter.getFrontmatterState();
        syncFrontmatterUi(next);
        adapter.focus();
      };
      bodyButton.addEventListener('click', () => switchFrontmatterView('body'));
      sourceButton.addEventListener('click', () => switchFrontmatterView('source'));
      adapter = createMarkdownEditorAdapter({
        onDocChange: text => {
          const dirty = ws.noteDraftChanged(nodeId, text);
          if (pillNode) {
            pillNode.textContent = dirty ? '● 未保存草稿' : '编辑模式';
            pillNode.classList.toggle('ms-pill-dirty', dirty);
          }
        },
        onSelectionChange: selection => {
          ws.noteSelectionChanged(nodeId, selection);
        },
        onFrontmatterStateChange: state => syncFrontmatterUi(state),
      });
      adapter.mount(editorHost, {
        doc: note.draft,
        selection: note.selection,
        readOnly: false,
        theme: ws.currentTheme(),
        frontmatterView: note.frontmatterView === 'source' ? 'source' : 'body',
      });
      syncFrontmatterUi(adapter.getFrontmatterState());
      ws.setActiveEditor(adapter);
      if (note.focusEditor) {
        note.focusEditor = false;
        requestAnimationFrame(() => { if (!destroyed) adapter?.focus(); });
      }
      return;
    }

    // Reading mode
    const body = el('div', 'ms-doc-body markdown');
    const content = note.dirty ? note.draft : (detail.content ?? '');
    renderMarkdown(body, stripMarkdownFrontmatter(content), {
      onWikilink: link => ws.openWikilink(nodeId, link),
      onLink: href => {
        if (/^https?:\/\//i.test(href)) ws.openExternal(href);
        else ws.toast('相对链接请在文件目录或资料页中打开对应文件。', { tone: 'info', holdMs: 2600 });
      },
    });
    const leadingHeading = body.firstElementChild;
    if (leadingHeading?.tagName === 'H1' && leadingHeading.textContent.trim() === title.trim()) {
      leadingHeading.remove();
    }
    article.append(body);
    if (detail.content_truncated) {
      article.append(el('div', 'ms-banner ms-banner-warning', `笔记内容超过显示上限（共 ${detail.content_bytes} 字节），仅显示前一部分，当前为只读状态。`));
    }
    if (!String(content ?? '').trim()) {
      const empty = el('div', 'ms-inline-empty');
      empty.append(el('p', undefined, '暂无内容。点击工具栏「编辑」开始写作。'));
      article.append(empty);
    }
  }

  function renderConflict(state) {
    const conflict = state.conflict;
    const box = el('section', 'ms-conflict');
    box.setAttribute('role', 'alert');
    box.append(el('h3', undefined, '保存冲突：未覆盖任何一方内容'));
    box.append(el('p', undefined, conflict.message || '笔记在此次编辑期间发生了变化，未覆盖任何一方。'));
    appendTechnicalDetail(box, conflict.detail);
    const compare = el('div', 'ms-conflict-compare');
    const left = el('div', 'ms-conflict-side');
    left.append(el('h4', undefined, '我的本地草稿'));
    const leftPre = el('pre', 'ms-raw');
    leftPre.textContent = state.draft || conflict.localDraft || '';
    left.append(leftPre);
    const right = el('div', 'ms-conflict-side');
    right.append(el('h4', undefined, '服务器当前版本'));
    const rightPre = el('pre', 'ms-raw');
    rightPre.textContent = conflict.serverContent ?? '（未取得服务器内容；请重新加载）';
    right.append(rightPre);
    compare.append(left, right);
    box.append(compare);
    box.append(el('p', 'ms-muted', `基线哈希 ${conflict.expectedHash || '-'} · 当前哈希 ${conflict.actualHash || '-'} · 当前修订 ${conflict.actualRevisionId || '-'}`));
    const actions = el('div', 'ms-row');
    const busy = Boolean(ws.state.action);
    const reload = el('button', 'button secondary small', '重新加载服务器版本');
    reload.type = 'button';
    reload.disabled = busy;
    reload.addEventListener('click', () => ws.reloadServerNote(nodeId));
    actions.append(reload);
    if (conflict.actualHash && conflict.actualRevisionId) {
      const adopt = el('button', 'button primary small', '基于最新内容继续编辑');
      adopt.type = 'button';
      adopt.disabled = busy;
      adopt.addEventListener('click', () => ws.adoptConflictBase(nodeId));
      actions.append(adopt);
    }
    box.append(actions);
    return box;
  }

  paint();
  if (note.mode === 'read' && note.dirty) ws.setActiveEditor(null);

  return {
    destroy() {
      destroyed = true;
      if (adapter) {
        const state = adapter.unmount();
        if (state) {
          note.draft = state.doc;
          note.selection = state.selection;
        }
        if (ws.editorAdapter === adapter) ws.setActiveEditor(null);
        adapter = null;
      }
    },
    focusEditor() {
      if (destroyed) return;
      adapter?.focus();
    },
    refresh() { paint(); },
  };
}