// Shared dock and popover content. The caller owns panel geometry, visibility
// and focus on dismissal. No additional Runtime subscription or timer.
import { buildSummary } from './summary.mjs';
import { botMessageText } from './bots.mjs';
import { planStepLabel, taskDisplayStatus } from './presentation.mjs';
import { fileIcon } from './icons.mjs';
import { el, iconButton, iconNode } from './ui.mjs';

const MARKS = { done: '✓', pending: '○', running: '◉', failed: '✕', skipped: '–' };
const ICONS = { child: 'bot', 'child-info': 'bot', background: 'terminal', terminal: 'terminal', changes: 'branch', url: 'globe' };

export function createSummaryView(deps, { openRightbarTab, openAgentDrilldown, openPreviewForPath, afterSummaryNavigation }) {
  let owner = '';
  const expanded = new Set();
  function sections(child, terminals) {
    const current = deps.current;
    if (!current?.session?.id) return [];
    const session = current.session;
    const key = JSON.stringify([deps.currentSource, session.id, child?.id]);
    if (key !== owner) {
      expanded.clear();
      owner = key;
    }
    if (child) return buildSummary({ session, child });
    const goal = deps.currentGoalStatus();
    return buildSummary({
      ...current, terminals, status: taskDisplayStatus(current),
      goal: goal && { ...goal, objective: botMessageText(goal.objective, deps.botLocale()) },
      projectName: session.repository && deps.workspaceDisplayName(session.repository),
      presentedFiles: deps.presentedFiles(), attachments: deps.attachments(),
      cleared: deps.clearedJobsFor(session.id),
    });
  }

  function open(item) {
    if (item.kind === 'image') { deps.openImageLightbox([item.ref]); return; }
    if (item.kind === 'child') openAgentDrilldown(item.id);
    if (item.kind === 'background') openRightbarTab('background', { taskId: item.id });
    if (item.kind === 'terminal') openRightbarTab('terminal', { terminalId: item.id });
    if (item.kind === 'changes') openRightbarTab('changes', { source: 'confirmed', toolIds: item.toolIds, title: '会话更改', sessionChanges: true });
    if (item.kind === 'file') openPreviewForPath(item.path);
    if (item.kind === 'url') void deps.openMessageLink(item.url);
    afterSummaryNavigation();
  }

  function addImage(row, item) {
    const thumb = el('span', 'summary-thumbnail');
    thumb.append(iconNode('image', { size: 16 }));
    row.append(thumb);
    deps.storedImageData(item.ref).then(url => {
      const image = el('img');
      image.alt = '';
      image.src = url;
      thumb.replaceChildren(image);
    }).catch(() => {
      row.append(el('span', 'summary-item-status', '图片不可用'));
      row.dataset.tone = 'error';
    });
  }

  function planStep(item, phase) {
    const row = el('div', 'plan-step-row');
    row.dataset.planStatus = item.status;
    const live = phase === 'running' && item.status === 'running';
    if (live) row.setAttribute('aria-current', 'step');
    const status = !live && item.status === 'running' ? '上次执行步骤' : planStepLabel(item.status);
    const mark = el('span', 'step-mark', !live && item.status === 'running' ? '◌' : MARKS[item.status] ?? '?');
    mark.setAttribute('aria-hidden', 'true');
    row.title = status;
    row.append(mark, el('span', 'sr-only', status), el('span', 'step-text', item.label));
    return row;
  }

  function render(panel, model) {
    if (!model.length) {
      panel.append(el('p', 'summary-empty', '当前会话暂无摘要。'));
      return;
    }
    for (const section of model) {
      const node = el('section', 'summary-section');
      node.dataset.section = section.id;
      node.setAttribute('aria-label', section.title);
      const head = el('div', 'summary-section-head');
      const list = el('div', 'summary-items');
      node.append(head, list);
      panel.append(node);
      const button = (className, text, name, onClick) => {
        const control = el('button', className, text);
        control.type = 'button';
        control.dataset.summaryFocus = section.id + ':' + name;
        if (onClick) control.addEventListener('click', onClick);
        return control;
      };
      const toggle = (control, key, body, initial = false) => {
        const paint = () => {
          const visible = expanded.has(key) !== initial;
          control.setAttribute('aria-expanded', String(visible));
          body.hidden = !visible;
          return visible;
        };
        control.addEventListener('click', () => {
          if (expanded.has(key)) expanded.delete(key);
          else expanded.add(key);
          paint();
        });
        paint();
      };
      if (section.action === 'collab' || (section.action === 'background' && section.items.some(item => item.kind !== 'terminal'))) {
        head.append(button('summary-section-link', section.title, 'link', () => {
          if (section.action === 'collab') openRightbarTab('subagent');
          else openRightbarTab('background');
          afterSummaryNavigation();
        }));
      } else head.append(el('span', 'summary-section-title', section.title));

      if (section.id === 'sources') {
        const add = iconButton('plus', '添加附件到草稿', { size: 14, tooltip: '添加附件到草稿', onClick: () => {
          if (!deps.$('attachment-add').disabled) void deps.uploadAttachment();
        } });
        add.dataset.summaryFocus = 'add';
        add.disabled = deps.$('attachment-add').disabled || deps.uploadPending();
        head.append(add);
      }
      if (section.id === 'plan') {
        const { phase, done, total } = section.progress;
        node.dataset.state = phase;
        if (!['active', 'running', 'completed'].includes(phase)) {
          head.append(el('span', 'summary-plan-state', deps.LABELS[phase] ?? phase));
        }
        head.append(el('span', 'summary-plan-progress', `${done}/${total}`));
        if (total > 4) {
          const fold = iconButton('chevronDown', '展开或收起执行计划', { size: 14 });
          fold.dataset.summaryFocus = 'plan:fold';
          toggle(fold, 'plan', list, true);
          head.append(fold);
        }
        for (const item of section.items) list.append(planStep(item, phase));
        continue;
      }
      if (section.id === 'goal') {
        node.dataset.phase = section.phase;
        head.append(el('span', 'summary-item-status', section.status));
        const [goal] = section.items;
        const body = el('div', 'summary-goal', goal.label);
        list.append(body);
        if (goal.label.length > 90 || goal.label.includes('\n')) {
          const more = button('summary-more', '', 'goal', () => {
            if (expanded.has('goal')) expanded.delete('goal');
            else expanded.add('goal');
            paint();
          });
          function paint() {
            const all = expanded.has('goal');
            body.classList.toggle('clamped', !all);
            more.textContent = all ? '收起' : '展开完整目标';
            more.setAttribute('aria-expanded', String(all));
          }
          paint();
          list.append(more);
        }
        if (goal.detail && goal.detail !== goal.label) list.append(el('span', 'summary-item-detail', goal.detail));
        continue;
      }

      function appendItem(parent, item) {
        const plain = ['attachment', 'child-info', 'result'].includes(item.kind);
        const row = plain ? el('div', 'summary-item')
          : button('summary-item', undefined, item.kind + ':' + item.id, () => { if (!item.children) open(item); });
        row.dataset.kind = item.kind;
        if (item.tone) row.dataset.tone = item.tone;
        row.title = item.title || [item.label, item.detail].filter(Boolean).join('\n');
        if (item.kind === 'image') addImage(row, item);
        else if (item.kind === 'file' || item.kind === 'attachment') row.append(fileIcon(item.label));
        else if (item.children) {
          for (const child of item.children.slice(0, 3)) row.append(iconNode(ICONS[child.kind], { size: 15 }));
        } else if (ICONS[item.kind]) row.append(iconNode(ICONS[item.kind], { size: 15 }));
        row.append(el('span', 'summary-item-label', item.label));
        if (item.kind === 'changes') {
          if (item.added === null) row.append(el('span', 'summary-item-status', `${item.count} 个文件`));
          else row.append(el('span', 'summary-added', '+' + item.added), el('span', 'summary-removed', '−' + item.removed));
        }
        if (item.status) row.append(el('span', 'summary-item-status', item.status));
        parent.append(row);
        if (item.kind === 'child-info' && item.detail && item.detail !== item.label) parent.append(el('div', 'summary-item-detail', item.detail));
        if (item.children) {
          const nested = el('div', 'summary-nested');
          row.append(iconNode('chevronDown', { size: 13 }));
          toggle(row, section.id + ':completed', nested);
          const reveal = () => {
            if (nested.hidden || nested.childElementCount) return;
            for (const child of item.children) appendItem(nested, child);
          };
          row.addEventListener('click', reveal);
          reveal();
          parent.append(nested);
        }
      }

      for (const item of section.preview) appendItem(list, item);
      if (section.items.length > section.preview.length) {
        const rest = el('div', 'summary-overflow');
        const more = button('summary-more', '', 'more');
        function paintOverflow() {
          const all = expanded.has(section.id);
          if (all && !rest.childElementCount) {
            for (const item of section.items.slice(section.preview.length)) appendItem(rest, item);
          }
          more.textContent = all ? '收起' : `查看全部（${section.total}）`;
        }
        toggle(more, section.id, rest);
        more.addEventListener('click', paintOverflow);
        paintOverflow();
        list.append(rest, more);
      }
    }
  }
  return { sections, render };
}
