import { el, iconButton, openMenu, copyText, toast } from './ui.mjs';
import { installCommandTracker, shellIntegration } from './terminal-command.mjs';

// The preview bridge checks the real file. Never pass it a URL, an absolute
// path, or traversal from a terminal, even for a link with an innocent label.
export function workspacePath(path, root) {
  if (!root || !path || path.length > 4096 || /[\x00-\x1f]/.test(path)) return null;
  const base = root.replaceAll('\\', '/').replace(/\/+$/, '') + '/';
  const input = path.replaceAll('\\', '/');
  const fold = value => /^[A-Za-z]:\//.test(base) ? value.toLowerCase() : value;
  const relative = fold(input).startsWith(fold(base)) ? input.slice(base.length) : input.replace(/^\.\//, '');
  if (/[:]/.test(relative) || relative.split('/').some(part => !part || part === '..' || part === '.')) return null;
  return relative;
}

export function terminalQuote(text, exitCode, analyze) {
  const label = Number.isInteger(exitCode) ? '终端输出（退出码 ' + exitCode + '）' : '终端输出';
  const task = analyze ? '请分析下面的终端输出，解释原因并给出下一步建议。\n\n' : '';
  return task + label + '\n' + text.split(/\r\n?|\n|\u2028|\u2029/).map(line => '> ' + line).join('\n');
}

export async function checkTerminalQuote(text, scan, stillCurrent) {
  if (text.length > 200000) throw new Error('内容过长，请缩短到 20 万字符以内。');
  let result;
  try { result = await scan(text); }
  catch { throw new Error('凭据扫描失败，请重试。'); }
  if (!Array.isArray(result?.findings)) throw new Error('凭据扫描结果无效，请重试。');
  if (result.findings.length) throw new Error('发现疑似凭据，请移除敏感信息后再添加。');
  if (!stillCurrent()) throw new Error('会话或内容已变化，未添加引用。');
}

// xterm selection text also includes concealed cells. Cover the whole
// selected rows since rectangular selections can run in either direction.
export function visibleSelection(term) {
  const range = term.getSelectionPosition();
  if (!range) return '';
  const buffer = term.buffer.active;
  const cell = buffer.getNullCell();
  for (let y = range.start.y; y <= range.end.y; y++) {
    const row = buffer.getLine(y);
    if (!row) return null;
    for (let x = 0; x < term.cols; x++) {
      if (row.getCell(x, cell)?.isInvisible()) return null;
    }
  }
  return term.getSelection();
}

// Nothing from the PTY becomes a draft until a person has reviewed it. In
// particular, OSC payloads and keyboard input are never used as commands.
export function installTerminalActions(entry, api, options) {
  const { term, view } = entry;
  const owner = options.currentOwner?.();
  const current = () => {
    const now = options.currentOwner?.();
    return owner && now && !entry.closed && view.isConnected && now.session === entry.params.session_id
      && now.session === owner.session && now.source === owner.source && now.root === owner.root;
  };
  const notice = message => toast(message, { tone: 'info', holdMs: 3200 });
  const tools = el('div', 'terminal-actions');
  const result = el('span', 'terminal-result');
  const tracker = entry.mode === 'user-shell' ? null : installCommandTracker(term, () => {
    const state = tracker.status();
    result.classList.toggle('failed', !!state?.exitCode);
    result.textContent = state?.running ? '执行中' : Number.isInteger(state?.exitCode) ? '退出码 ' + state.exitCode : '';
  });
  let dialog;
  function showReview(source, enable = false) {
    if (!current() || dialog?.open) return;
    const { output, exitCode } = source;
    if (!output?.trim()) return notice('请先选中终端里要引用的内容。');
    const modal = el('dialog', 'modal terminal-review');
    dialog = modal;
    const card = el('div', 'modal-card');
    const head = el('div', 'modal-head');
    const title = enable ? '启用命令识别' : '检查终端引用' + (Number.isInteger(exitCode) ? ' · 退出码 ' + exitCode : '');
    modal.setAttribute('aria-label', title);
    head.append(el('h2', undefined, title), iconButton('close', '关闭', { onClick: () => modal.close() }));
    const prompt = enable
      ? '仅在当前 shell 的空白提示符下填入。按回车后开始识别命令输出和退出码，关闭终端即失效。'
      : '请删除密码、密钥和私人信息。确认后内容会保存到当前会话草稿，由你决定何时发送。';
    const editor = el('textarea');
    editor.setAttribute('aria-label', enable ? '启用脚本' : '引用内容');
    editor.spellcheck = false;
    editor.readOnly = enable;
    editor.value = output;
    const error = el('div', 'review-warning');
    error.setAttribute('role', 'alert');
    const buttons = el('div', 'modal-actions');
    function button(label, handler, primary = false) {
      const node = el('button', primary ? 'button primary' : 'button secondary', label);
      node.type = 'button';
      node.addEventListener('click', handler);
      buttons.append(node);
    }
    button('复制', async () => {
      error.textContent = await copyText(api, editor.value, {quiet:true}) ? '已复制' : '复制失败';
    });
    async function add(analyze) {
      if (!current() || !editor.value.trim()) { error.textContent = '请选择当前终端的有效输出。'; return; }
      const text = terminalQuote(editor.value, exitCode, analyze);
      for (const button of buttons.children) button.disabled = true;
      error.textContent = '';
      try {
        await checkTerminalQuote(text, value => api.scanSecrets(value),
          () => modal.open && current() && text === terminalQuote(editor.value, exitCode, analyze));
        options.addQuote(text);
        modal.close();
        notice('已添加到输入框，尚未发送。');
      } catch (problem) { error.textContent = problem.message; }
      finally { for (const button of buttons.children) button.disabled = false; }
    }
    if (enable) {
      button('填入终端', () => {
        if (!current() || entry.status !== 'running' || term.buffer.active.type !== 'normal') {
          error.textContent = '请先返回运行中的 shell 提示符。'; return;
        }
        modal.close();
        term.focus();
        term.paste(output);
      }, true);
    } else {
      button('添加引用', () => add(false));
      button('请 AI 分析', () => add(true), true);
    }
    card.append(head, el('p', 'confirm-body', prompt), editor, error, buttons);
    modal.append(card);
    modal.addEventListener('keydown', event => event.stopPropagation());
    modal.addEventListener('close', () => { modal.remove(); if (dialog === modal) dialog = null; }, {once:true});
    document.body.append(modal);
    modal.showModal();
    editor.focus();
  }
  function review() {
    const selected = visibleSelection(term);
    if (selected === null) return notice('选区包含隐藏文字，请重新选择其他行。');
    if (selected) return showReview({output: selected});
    const latest = tracker?.latest();
    if (latest?.output.trim()) return showReview(latest);
    const script = tracker && !tracker.status() && shellIntegration(entry.shell);
    if (script && entry.status === 'running') return showReview({output: script}, true);
    notice('先选中需要的输出，再点击引用。');
  }
  function action(icon, label, handler) {
    const button = iconButton(icon, label, { size: 15, tooltip: label, onClick: handler });
    button.addEventListener('mousedown', event => event.preventDefault());
    return button;
  }
  const find = action('search', '查找终端', () => entry.navigation.find());
  const quote = action('sparkle', '引用或分析终端输出', review);
  const more = action('more', '终端操作', () => {
    const script = tracker && shellIntegration(entry.shell);
    const available = tracker?.status()?.available;
    const items = [
      { label: '复制所选内容', icon: 'copy', disabled: !term.hasSelection(), onSelect: () => {
        const text = visibleSelection(term);
        if (text) void copyText(api, text);
        else notice('无法复制含隐藏文字的选区。');
      } },
      { label: '引用所选内容', icon: 'sparkle', disabled: !term.hasSelection(), onSelect: review },
    ];
    if (tracker) {
      items.push({divider:true},
        { label: '复制上次输出', icon: 'copy', disabled: !available, onSelect: () => {
          const last = tracker.latest();
          if (last?.output) void copyText(api, last.output);
          else notice('没有可复制的输出。');
        } },
        { label: '引用上次输出', icon: 'sparkle', disabled: !available, onSelect: () => showReview(tracker.latest() ?? {}) });
      items.push({ label: '调回上一条命令', icon: 'history', shortcut: '↑',
        disabled: entry.status !== 'running' || tracker.status()?.running || term.buffer.active.type !== 'normal',
        onSelect: () => {
          if (!current() || entry.status !== 'running' || tracker.status()?.running || term.buffer.active.type !== 'normal') return;
          // Ask the shell for history. Never execute a string from the scrollback.
          term.focus();
          term.input(term.modes.applicationCursorKeysMode ? '\x1bOA' : '\x1b[A', true);
        } });
      if (script) {
        items.push({ label: '启用命令识别', icon: 'terminal', disabled: entry.status !== 'running' || !!tracker.status(), onSelect: () => showReview({ output: script }, true) });
      }
    } else if (entry.command && entry.finished && ['exited', 'killed'].includes(entry.status)) {
      items.push({ label: '重新填入命令', icon: 'history', onSelect: () => {
        if (!current()) return;
        try { options.addQuote('!' + entry.command, true); }
        catch (error) { notice(error.message); }
      } });
    }
    openMenu({ anchor: more, items, align: 'end', side: 'top' });
  });
  tools.append(result, find, quote, more);
  view.querySelector('.terminal-status').append(tools);
  return {
    openFile(path, line) {
      if (!current()) return;
      const relative = workspacePath(path, owner.root);
      if (relative) options.openFile(relative, line);
      else notice('只能预览当前工作区内的文件。');
    },
    async openUrl(text) {
      if (!current()) return;
      try {
        const url = new URL(text);
        if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password) throw new Error();
        await options.openUrl(url.href);
      } catch { notice('无法打开该链接。'); }
    },
    reset() { tracker?.reset(); },
    dispose() { tracker?.dispose(); dialog?.close(); },
  };
}
