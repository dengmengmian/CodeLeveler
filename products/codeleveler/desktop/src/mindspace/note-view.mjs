// Markdown note view: reading mode (safe DOM Markdown with wikilinks) and
// editing mode backed by the owned CodeMirror 6 adapter. The workspace owns
// revisions, CAS and the conflict UI; this module only projects them.
import { el, iconNode } from '../ui.mjs';
import { renderMarkdown } from '../markdown.mjs';
import { createMarkdownEditorAdapter } from './editor-adapter.mjs';
import { formatTime, stripMarkdownFrontmatter } from './store.mjs';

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

  function parentPath(path) {
    const parts = String(path ?? '').split('/').filter(Boolean);
    parts.pop();
    return parts.join(' / ') || '根目录';
  }

  function paint() {
    if (destroyed) return;
    const detail = note.detail;
    const summary = detail?.node;
    article.replaceChildren();

    if (!detail && note.loading) {
      article.append(el('div', 'ms-doc-path', undefined), el('div', 'ms-state ms-loading', '正在读取笔记…'));
      return;
    }
    if (!detail && note.error) {
      article.append(el('div', 'ms-state ms-error'));
      article.lastChild.append(
        el('strong', undefined, '笔记不可用'),
        el('p', undefined, note.error),
      );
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
    const pathRow = el('div', 'ms-doc-path');
    pathRow.append(iconNode('folder', { size: 13 }), el('span', undefined, `${parentPath(summary.path)} · Markdown`));
    const titleNode = el('h1', 'ms-doc-title');
    titleNode.textContent = title;
    const sub = el('div', 'ms-doc-sub');
    const updated = formatTime(summary.updated_at);
    sub.append(el('span', undefined, `更新于 ${updated}`));
    sub.append(el('span', 'ms-dot-sep', '·'));
    sub.append(el('span', undefined, summary.path || '本地 Vault'));
    sub.append(el('span', 'ms-dot-sep', '·'));
    const savedLabel = note.dirty ? '● 未保存草稿' : (note.mode === 'edit' ? '编辑模式' : '只读预览');
    const savePill = el('span', `ms-pill${note.dirty ? ' ms-pill-dirty' : ''}`, savedLabel);
    pillNode = savePill;
    sub.append(savePill);
    if (summary.status) sub.append(el('span', `ms-chip ms-chip-${summary.status === 'active' ? 'ok' : 'muted'}`, summary.status));
    article.append(pathRow, titleNode, sub);

    if (note.error) {
      const banner = el('div', 'ms-banner ms-banner-warning', note.error);
      banner.setAttribute('role', 'status');
      article.append(banner);
    }
    if (note.externalChanged && note.dirty) {
      const warning = el('div', 'ms-banner ms-banner-warning');
      warning.setAttribute('role', 'status');
      warning.append(
        iconNode('alert', { size: 14 }),
        el('span', undefined, '检测到该笔记在磁盘上已被其他编辑器修改；当前草稿保留，保存时由 Runtime 做 CAS 校验，不会直接覆盖。'),
      );
      article.append(warning);
    }

    if (note.conflict) {
      article.append(renderConflict(note));
    }

    if (note.mode === 'edit') {
      if (detail.content_truncated) {
        article.append(el('div', 'ms-state ms-error', '笔记内容超过当前显示上限，为避免覆盖完整文件，仅支持只读查看。'));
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
      formatBar.append(el('span', 'ms-format-hint', 'Markdown 源码 · ⌘S 保存 · 顶部 MKP frontmatter 由 Runtime 维护，请保留 · 保存走受控 CAS 写入'));
      editorWrap.append(formatBar);
      const editorHost = el('div', 'ms-editor-host');
      editorHost.dataset.nodeId = nodeId;
      editorWrap.append(editorHost);
      article.append(editorWrap);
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
      });
      adapter.mount(editorHost, {
        doc: note.draft,
        selection: note.selection,
        readOnly: false,
        theme: ws.currentTheme(),
      });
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
      empty.append(el('p', undefined, '这篇笔记还没有内容。'));
      if (!detail.content_truncated && !ws.state.action) {
        const edit = el('button', 'button secondary small', '开始编辑');
        edit.type = 'button';
        edit.addEventListener('click', () => ws.setNoteMode(nodeId, 'edit'));
        empty.append(edit);
      }
      article.append(empty);
    }
  }

  function renderConflict(state) {
    const conflict = state.conflict;
    const box = el('section', 'ms-conflict');
    box.setAttribute('role', 'alert');
    box.append(el('h3', undefined, '保存冲突：未覆盖任何一方内容'));
    box.append(el('p', undefined, conflict.message || '笔记在此次编辑期间发生了变化。'));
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