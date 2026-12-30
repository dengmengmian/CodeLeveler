// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: full tool output.
// Factory with explicit live-binding accessors passed through `deps`.
import { renderMarkdown } from './markdown.mjs';
import { toolLabel, safeToolText, planStepLabel, toolOutputUnavailableLabel, toolOutputReferenceLabel } from './presentation.mjs';
import { el, iconNode, iconButton, toast, openMenu, copyText } from './ui.mjs';
export function createToolOutputModule(deps) {
/* ------------------------------------------------------- full tool output */
// The card preview is the runtime's bounded projection. The full recorded
// result is read on demand from the session transcript; complete artifacts are
// served by the runtime from its own store. The renderer never names a path,
// and no page is loaded until the person opens or scrolls the viewer.
const toolOutputRequests = new Map(); // query_id -> {resolve, timer}
const toolOutputViews = new Map();    // "tabN" -> {active, parts: Map<key, part>}
const TOOL_OUTPUT_PAGE_BYTES = 64 * 1024;
const TOOL_OUTPUT_COPY_LIMIT = 8 * 1024 * 1024;

function toolOutputViewFor(tab) {
  let view = toolOutputViews.get(tab.id);
  if (!view) {
    view = { active: 'result', parts: new Map() };
    toolOutputViews.set(tab.id, view);
  }
  return view;
}

function toolOutputPartFor(view, key) {
  let part = view.parts.get(key);
  if (!part) {
    part = {
      key, text: '', total: 0, next: 0, hasMore: false, loading: false,
      started: false, error: null, unavailable: null, references: [], reduced: false,
      lost: false, label: '', generation: 0,
    };
    view.parts.set(key, part);
  }
  return part;
}

function toolOutputIndexFor(key) {
  return key === 'result' ? null : Number(key.slice('artifact:'.length));
}

async function queryToolOutput(callId, index, offset, maxBytes = TOOL_OUTPUT_PAGE_BYTES) {
  const sessionId = deps.current?.session?.id;
  if (!sessionId) throw new Error('没有选中的会话');
  // The Runtime selects by call ID only. A reused ID cannot address the
  // earlier result. Recheck after the response in case a new turn started.
  const verifyOwner = () => {
    if (deps.current?.session?.id !== sessionId || deps.current.tools.filter(t => (t.callId ?? t.id) === callId).length !== 1)
      throw new Error('无法唯一定位这次调用，请查看该行的结果记录。');
  };
  verifyOwner();
  const queryId = crypto.randomUUID();
  const result = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      toolOutputRequests.delete(queryId);
      reject(new Error('15 秒内没有收到 Runtime 结果'));
    }, 15000);
    toolOutputRequests.set(queryId, { resolve, timer });
    deps.deliver({
      type: 'query_tool_output',
      session_id: sessionId,
      query_id: queryId,
      call_id: callId,
      ...(index === null ? {} : { index }),
      offset,
      max_bytes: maxBytes,
    }, undefined).catch(error => {
      const pending = toolOutputRequests.get(queryId);
      if (pending) { clearTimeout(pending.timer); toolOutputRequests.delete(queryId); }
      reject(error);
    });
  });
  verifyOwner();
  return result;
}

function openToolOutput(tool) {
  const tab = deps.openRightbarTab('tool-output', {
    callId: tool.callId ?? tool.id, toolId: tool.id, title: `完整输出 · ${toolLabel(tool)}`,
  });
  if (!tab) return;
  const view = toolOutputViewFor(tab);
  if (!view.parts.has('result')) view.active = 'result';
  void loadToolOutput(tab, view.active === 'result' ? null : toolOutputIndexFor(view.active));
}

async function loadToolOutput(tab, index, { append = false } = {}) {
  if (!tab || tab.kind !== 'tool-output') return;
  const view = toolOutputViewFor(tab);
  const key = index === null ? 'result' : `artifact:${index}`;
  const part = toolOutputPartFor(view, key);
  if (part.loading) return;
  const generation = ++part.generation;
  part.loading = true;
  part.error = null;
  part.unavailable = null;
  part.started = true;
  if (!append) { part.text = ''; part.next = 0; part.hasMore = false; part.total = 0; }
  if (deps.rightbarOpen) deps.renderRightbar();
  try {
    const output = await queryToolOutput(tab.callId, index, append ? part.next : 0);
    if (part.generation !== generation) return;
    part.references = output.references ?? part.references;
    part.reduced = output.model_result_reduced === true;
    part.lost = output.full_output_lost === true;
    if (output.state === 'unavailable') {
      part.unavailable = output.unavailable ?? 'read_failed';
      part.error = toolOutputUnavailableLabel(part.unavailable);
      return;
    }
    part.label = output.label ?? part.label;
    part.text = append ? part.text + output.text : output.text;
    part.total = Number(output.total_bytes ?? 0);
    part.next = Number(output.next_offset ?? 0);
    part.hasMore = output.has_more === true;
  } catch (error) {
    if (part.generation === generation) part.error = error?.message ?? '读取完整输出失败';
  } finally {
    if (part.generation === generation) {
      part.loading = false;
      if (deps.rightbarOpen) deps.renderRightbar();
    }
  }
}

async function copyAllToolOutput(tab, index) {
  const view = toolOutputViewFor(tab);
  const key = index === null ? 'result' : `artifact:${index}`;
  const part = toolOutputPartFor(view, key);
  if (part.total > TOOL_OUTPUT_COPY_LIMIT) {
    toast('输出超过 8 MB；请分页查看后复制所需部分', { tone: 'warning', holdMs: 4000 });
    return;
  }
  let text = part.text;
  let offset = part.next;
  let more = part.hasMore;
  try {
    while (more) {
      const output = await queryToolOutput(tab.callId, index, offset);
      if (output.state !== 'available') throw new Error(toolOutputUnavailableLabel(output.unavailable));
      text += output.text;
      offset = output.next_offset;
      more = output.has_more === true;
    }
  } catch (error) {
    toast(`无法读取完整输出：${error.message}`, { tone: 'error', holdMs: 5000 });
    return;
  }
  const ok = await copyText(deps.api, safeToolText(text), { quiet: true, showFailure: true });
  toast(ok ? '已复制完整输出' : '复制失败', { tone: ok ? 'success' : 'error', holdMs: 1600 });
}

function toolOutputView(tab) {
  const tabView = toolOutputViewFor(tab);
  const key = tabView.active;
  const index = toolOutputIndexFor(key);
  const part = toolOutputPartFor(tabView, key);
  if (!part.started && !part.loading) {
    // First paint of a reopened tab: ask for page 0, never load the world.
    setTimeout(() => {
      if (deps.rightbarTabs[tab.id] === tab) void loadToolOutput(tab, index);
    }, 0);
  }
  const wrap = el('div', 'tool-output-view');
  const head = el('div', 'tool-output-head');
  const partPicker = el('button', 'preview-renderer', part.label || (index === null ? '模型所见结果' : '完整输出'));
  partPicker.type = 'button';
  partPicker.setAttribute('aria-label', '选择输出片段');
  const referenceItems = part.references.map(reference => ({
    key: `artifact:${reference.index}`,
    label: toolOutputReferenceLabel(reference),
    checked: key === `artifact:${reference.index}`,
    onSelect: () => { tabView.active = `artifact:${reference.index}`; deps.renderRightbar(); void loadToolOutput(tab, reference.index); },
  }));
  partPicker.addEventListener('click', () => openMenu({
    anchor: partPicker, width: 320,
    items: [
      { key: 'result', label: '模型所见结果', checked: key === 'result', onSelect: () => { tabView.active = 'result'; deps.renderRightbar(); void loadToolOutput(tab, null); } },
      ...referenceItems,
    ].map(item => ({ label: item.label, checked: item.checked, onSelect: item.onSelect })),
  }));
  const copy = iconButton('copy', '复制已加载内容', { size: 15, tooltip: part.hasMore ? '复制已加载内容（未加载全部）' : '复制完整内容' });
  copy.disabled = !part.text;
  copy.addEventListener('click', async () => {
    const ok = await copyText(deps.api, safeToolText(part.text), { quiet: true, showFailure: true });
    toast(ok ? (part.hasMore ? '已复制已加载内容' : '已复制完整内容') : '复制失败', { tone: ok ? 'success' : 'error', holdMs: 1600 });
  });
  const copyAll = iconButton('archive', '复制全部', { size: 15, tooltip: '读取并复制全部内容' });
  copyAll.disabled = !part.hasMore && !part.text;
  copyAll.addEventListener('click', () => void copyAllToolOutput(tab, index));
  const reload = iconButton('refresh', '重新读取', { size: 15, tooltip: '重新读取' });
  reload.disabled = part.loading;
  reload.addEventListener('click', () => void loadToolOutput(tab, index));
  head.append(partPicker, copy, copyAll, reload);
  wrap.append(head);

  if (part.reduced && index === null) {
    wrap.append(el('div', 'tool-output-banner', '模型所见结果已被截断；完整输出在下方引用中。'));
  } else if (part.reduced && index !== null) {
    wrap.append(el('div', 'tool-output-banner', '这是 Runtime 保存的完整输出片段。'));
  }
  if (part.lost) {
    wrap.append(el('div', 'tool-output-banner lost', '原始输出没有保存完整，被省略的部分无法恢复。'));
  }
  const body = el('div', 'tool-output-body');
  if (part.loading && !part.text) body.append(el('div', 'review-status', '正在读取完整输出…'));
  else if (part.unavailable || (part.error && !part.text)) {
    const status = el('div', 'review-status error');
    status.append(el('span', undefined, part.error ?? '完整输出当前不可用。'));
    const retry = el('button', 'button secondary small', '重试');
    retry.type = 'button';
    retry.addEventListener('click', () => void loadToolOutput(tab, index));
    status.append(retry);
    body.append(status);
  } else {
    const pre = el('pre', 'tool-output-pre');
    pre.textContent = safeToolText(part.text) || '（无输出）';
    body.append(pre);
    if (part.text && part.hasMore) {
      const more = el('div', 'tool-output-footer');
      more.append(el('span', 'tool-output-meta', `已加载 ${Math.ceil(part.text.length / 1024)} KB / 共 ${Math.ceil(part.total / 1024)} KB`));
      const load = el('button', 'button secondary small', '加载更多');
      load.type = 'button';
      load.disabled = part.loading;
      load.addEventListener('click', () => void loadToolOutput(tab, index, { append: true }));
      more.append(load);
      body.append(more);
    } else if (part.total > 0) {
      body.append(el('div', 'tool-output-meta', `共 ${Math.ceil(part.total / 1024)} KB`));
    }
  }
  wrap.append(body);
  if (part.references.length) {
    const refs = el('div', 'tool-output-references');
    refs.append(el('span', 'tool-output-refs-title', '完整输出引用'));
    for (const reference of part.references) {
      const chip = el('button', 'tool-output-ref');
      chip.type = 'button';
      chip.disabled = reference.available === false;
      chip.append(iconNode('terminal', { size: 13 }), el('span', undefined, toolOutputReferenceLabel(reference)));
      chip.addEventListener('click', () => {
        tabView.active = `artifact:${reference.index}`;
        deps.renderRightbar();
        void loadToolOutput(tab, reference.index);
      });
      refs.append(chip);
    }
    wrap.append(refs);
  }
  return wrap;
}

async function referenceWorkspaceFile(path) {
  const sessionId = deps.current?.session.id;
  if (!sessionId || !deps.sessionFileRoot()) return;
  await deps.action(async () => {
    const normalized = deps.api.platform === 'win32' ? path.replaceAll('\\', '/') : path;
    const parent = normalized.slice(0, Math.max(0, normalized.lastIndexOf('/')));
    const listing = await deps.api.filesList({ sessionId, path: parent });
    if (deps.current?.session.id !== sessionId) return;
    if (!listing.entries.some(entry => entry.path === path && entry.kind === 'file' && !entry.external)) {
      throw new Error('无法确认此文件位于当前工作区，请从文件列表重新打开');
    }
    const input = deps.$('message');
    const prefix = input.value && !input.value.endsWith('\n') ? '\n' : '';
    input.value += prefix + '工作区文件：' + JSON.stringify(path);
    input.dispatchEvent(new Event('input', { bubbles: true }));
    if (innerWidth < 1024) deps.closeRightbar();
    input.focus();
  }, { onError: message => toast(message, { tone: 'error' }), clearGlobal: false });
}

function previewView(tab) {
  const view = el('div', 'preview-view');
  const path = tab.path ?? '';
  const renderers = tab.renderers?.length ? tab.renderers : deps.previewRenderers(path);
  const selected = renderers.find(item => item.id === tab.renderer) ?? renderers[0];
  const toolbar = el('div', 'preview-toolbar');
  const pathNode = el('div', 'preview-path');
  if (path) {
    const last = path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
    pathNode.append(document.createTextNode(path.slice(0, path.length - last.length)), el('span', 'preview-path-name', last));
  } else pathNode.textContent = '未选择文件';
  pathNode.title = path;
  const renderer = el('button', 'preview-renderer', selected.label);
  renderer.type = 'button';
  renderer.setAttribute('aria-label', '打开方式');
  renderer.title = selected.label;
  renderer.addEventListener('click', () => openMenu({
    anchor: renderer, width: 180, align: 'end',
    items: renderers.map(item => ({ label: item.label, checked: item.id === selected.id, onSelect: () => { tab.renderer = item.id; deps.persistRightbar(); deps.renderRightbar(); void deps.loadPreview(tab); } })),
  }));
  const wrap = iconButton('wrap', '自动换行', { size: 15, tooltip: tab.wrap ? '关闭自动换行' : '自动换行' });
  wrap.setAttribute('aria-pressed', String(!!tab.wrap));
  wrap.hidden = !deps.previewIsText(selected.id) || selected.id === 'csv';
  wrap.addEventListener('click', () => { tab.wrap = !tab.wrap; deps.persistRightbar(); deps.renderRightbar(); });
  const copy = iconButton('copy', '复制文件内容', { size: 15, tooltip: '复制文件内容' });
  copy.disabled = !deps.previewIsText(selected.id) || tab.content === undefined;
  copy.addEventListener('click', async () => {
    if (tab.content === undefined) return;
    const ok = await copyText(deps.api, tab.content, { quiet: true, showFailure: true });
    toast(ok ? '已复制文件内容' : '复制失败', { tone: ok ? 'success' : 'error', holdMs: 1600 });
  });
  const diffFile = deps.previewDiffFile(path);
  const review = iconButton('diff', '查看本轮改动', { size: 15, tooltip: '查看本轮改动' });
  review.hidden = !diffFile;
  review.addEventListener('click', () => {
    const changes = deps.openRightbarTab('changes');
    if (!changes) return;
    changes.selected = diffFile.path;
    deps.persistRightbar();
    deps.renderRightbar();
  });
  const reload = iconButton('refresh', '重新读取文件', { size: 15, tooltip: '重新读取文件' });
  reload.disabled = !deps.previewIsText(selected.id) && !deps.previewIsImage(selected.id);
  reload.addEventListener('click', () => void deps.loadPreview(tab, { force: true }));
  const open = el('div', 'open-in-app-pane');
  const reference = iconButton('paperclip', '引用到消息', { size: 15, tooltip: '引用到消息' });
  reference.disabled = !path || !deps.sessionFileRoot();
  reference.addEventListener('click', () => void referenceWorkspaceFile(path));
  toolbar.append(pathNode, renderer, wrap, copy, reference, review, reload, open);
  deps.renderOpenInAppInto(open, path, 'file');
  const body = el('div', `preview-body${tab.wrap ? ' wrap' : ''}`);

  const loadingState = () => {
    if (!tab.loading && !tab.error) void deps.loadPreview(tab);
    if (tab.error) {
      const status = el('div', 'review-status error');
      status.append(el('span', undefined, tab.error));
      const retry = el('button', 'button secondary small', '重试');
      retry.type = 'button';
      retry.addEventListener('click', () => void deps.loadPreview(tab, { force: true }));
      status.append(retry);
      return status;
    }
    return el('div', 'review-status', deps.previewIsImage(selected.id) ? '正在读取图片…' : '正在读取文件…');
  };

  if (deps.previewIsImage(selected.id)) {
    if (tab.loading || tab.image === undefined || tab.error) body.append(loadingState());
    else {
      const image = el('img', 'preview-image');
      image.src = tab.image;
      image.alt = path.split(/[\\/]/).filter(Boolean).at(-1) ?? '图片预览';
      image.addEventListener('error', () => {
        body.replaceChildren(el('div', 'review-status error', '图片无法解码或已损坏'));
      });
      const frame = el('div', 'preview-image-frame');
      frame.append(image, el('div', 'preview-image-meta', `${tab.imageMime ?? ''} · ${selected.label}`));
      body.append(frame);
    }
  } else if (!deps.previewIsText(selected.id)) {
    body.append(deps.previewUnavailable(selected.label, path));
  } else if (tab.loading || tab.content === undefined || tab.error) {
    body.append(loadingState());
  } else if (selected.id === 'markdown') {
    const markdown = el('div', 'markdown');
    renderMarkdown(markdown, tab.content, {
      onLink: deps.openMessageLink,
      onImage: (placeholder, src) => {
        const reference = deps.localFileReference(src);
        if (!reference || !deps.current?.session?.id) return;
        deps.api.filesImage({ sessionId: deps.current.session.id, path: reference.path }).then(result => {
          const image = el('img', 'preview-md-image');
          image.src = result.dataUrl;
          image.alt = placeholder.dataset.alt ?? reference.path;
          placeholder.replaceWith(image);
        }).catch(() => {
          placeholder.textContent = `[图片无法加载：${placeholder.dataset.alt ?? reference.path}]`;
        });
      },
    });
    body.append(markdown);
  } else if (selected.id === 'csv') body.append(deps.previewCsvBody(tab.content, path));
  else if (selected.id === 'code') body.append(deps.previewCodeBody(tab.content, path));
  else body.append(el('pre', undefined, tab.content));
  if (tab.truncated) body.append(el('div', 'preview-truncated', '文件超过 1 MiB，仅显示开头 1 MiB。'));

  if (tab.targetLine) {
    requestAnimationFrame(() => {
      const target = body.querySelector(`.preview-code-line[data-line="${tab.targetLine}"]`);
      if (!target) return;
      const end = Math.max(tab.targetLine, Math.min(tab.targetLineEnd ?? tab.targetLine, tab.targetLine + 200));
      for (let line = tab.targetLine; line <= end; line += 1) {
        body.querySelector(`.preview-code-line[data-line="${line}"]`)?.classList.add('target-line');
      }
      target.scrollIntoView({ block: 'center' });
    });
  }
  view.append(toolbar, body);
  return view;
}

function planView() {
  const steps = deps.current?.plan?.steps ?? [];
  if (!steps.length) {
    const empty = el('div', 'right-empty');
    empty.append(el('h3', undefined, '暂无执行计划'), el('p', undefined, 'Agent 创建计划后，步骤会显示在这里。'));
    return empty;
  }
  const view = el('div', 'plan-view');
  const stateLabel = deps.current?.plan?.state === 'completed' ? '（已完成）' : deps.current?.plan?.state === 'interrupted' ? '（已中断）' : '';
  view.append(el('h2', 'plan-title', `计划${stateLabel}`));
  for (const step of steps) {
    const row = el('div', 'plan-step-row');
    row.dataset.planStatus = step.status;
    row.append(el('span', 'step-mark', { pending: '○', running: '●', done: '✓', failed: '✕', skipped: '–', abandoned: '⊘' }[step.status] ?? '?'));
    row.append(el('span', 'step-text', step.description), el('span', 'step-status', planStepLabel(step.status)));
    view.append(row);
  }
  return view;
}

function subagentView() {
  const children = deps.current?.children ?? [];
  const view = el('div', 'subagent-list');
  if (!children.length) {
    const empty = el('div', 'right-empty');
    empty.append(el('h3', undefined, '暂无子智能体'), el('p', undefined, 'Agent 委派子任务后，这里会显示协作分工总览。'));
    view.append(empty);
  }
  for (const child of children) {
    const card = el('div', 'subagent-card');
    const name = child.nickname || child.title || child.id;
    const lineage = el('div', 'subagent-lineage');
    const root = el('button', 'subagent-lineage-crumb', '主会话');
    root.type = 'button';
    root.title = '回到主会话';
    root.addEventListener('click', () => { deps.closeRightbar(); document.querySelector('#message')?.focus(); });
    lineage.append(root, iconNode('chevronRight', { size: 12 }), el('span', 'subagent-lineage-current', name));
    card.append(lineage);
    const head = el('button', 'subagent-head');
    head.type = 'button';
    head.setAttribute('aria-expanded', 'false');
    head.append(iconNode('bot', { size: 16 }), el('span', 'subagent-name', name));
    const state = deps.childIsSettled(child) ? (child.ok === false ? '失败' : '已完成') : child.phase || '运行中';
    const badge = el('span', 'subagent-state', state);
    badge.dataset.status = deps.childIsSettled(child) ? child.ok === false ? 'failed' : 'done' : 'running';
    head.append(badge);
    head.append(iconNode('chevronRight', { size: 12, className: 'subagent-expand' }));
    card.append(head);
    const detail = deps.childIsSettled(child) ? child.role : child.phase || child.tool || child.preview || child.detail || child.role;
    if (detail) card.append(el('div', 'subagent-detail', String(detail)));
    if (child.input_tokens || child.output_tokens) {
      card.append(el('div', 'subagent-usage', `输入 ${child.input_tokens ?? 0} · 输出 ${child.output_tokens ?? 0}`));
    }
    const extra = el('div', 'subagent-extra');
    if (child.purpose) extra.append(el('div', 'subagent-purpose', String(child.purpose)));
    if (child.summary) {
      extra.append(el('strong', undefined, '结果摘要'), el('div', 'subagent-purpose', child.summary));
    }
    const readonly = el('div', 'subagent-readonly');
    readonly.setAttribute('role', 'status');
    readonly.append(
      el('strong', undefined, '主对话只读下钻'),
      el('span', undefined, '点击在主对话中查看委派事实；Runtime 未提供子会话输入接口。'),
    );
    extra.append(readonly);
    card.append(extra);
    head.addEventListener('click', () => { deps.openAgentDrilldown(child); });
    view.append(card);
  }
  const binding = deps.botNav.active();
  const group = binding?.group;
  if (group) {
    const section = el('section', 'collab-bot-members');
    section.append(el('h3', 'collab-bot-title', 'Bot 协作者'));
    for (const member of group.members ?? []) {
      const bot = deps.botNav.bots().find(item => item.id === member);
      const name = deps.botNav.memberName(member);
      const sid = group.sessions?.[member];
      const row = el('button', 'collab-bot-row');
      row.type = 'button';
      const [state, tone] = sid ? ['已绑定独立会话', 'done'] : ['尚无独立会话', 'warning'];
      row.append(iconNode('bot', { size: 15 }), el('span', 'collab-bot-name', name), el('span', 'collab-bot-state', state));
      row.dataset.tone = tone;
      row.disabled = !sid || !bot;
      if (sid && bot) {
        row.addEventListener('click', () => {
          void deps.openBotSession(sid, group.workspace ?? deps.current?.session.repository ?? null, {
            shortcut: true, valid: () => deps.current?.session.id !== sid || true, kind: deps.currentExecutionKind || 'project',
            source: deps.botNav.source(), label: name, view: { selectedBot: bot.id, groupId: group.id },
          });
        });
      }
      section.append(row);
    }
    view.append(section);
  }
  return view;
}
  return {
    get toolOutputRequests() { return toolOutputRequests; },
    get toolOutputViews() { return toolOutputViews; },
    openToolOutput,
    toolOutputView,
    previewView,
    planView,
    subagentView,
  };
}