import { Terminal } from '../node_modules/@xterm/xterm/lib/xterm.mjs';
import { FitAddon } from '../node_modules/@xterm/addon-fit/lib/addon-fit.mjs';

import { styleTerminal, enhanceTerminal } from './terminal-rendering.mjs';
import { installNavigation } from './terminal-navigation.mjs';
import { installTerminalActions } from './terminal-actions.mjs';

// Each tab owns one emulator; DOM redraws only move this node. Processes and
// their lifecycle remain exclusively owned by the existing ExecutionHost.
export class DesktopTerminals {
  constructor(api, onTitle, options = {}) {
    this.options = options; this.api = api; this.onTitle = onTitle; this.entries = new Map();
    // One delivery callback owns the transition from "tab mounted" to "user
    // shell admitted". The Runtime still owns the PTY; this class only binds
    // an existing execution id to a view, or asks the renderer to start one.
    this.onStatus = options.onStatus ?? (() => {});
    this.startExecution = options.startExecution ?? null;
    this.onExecutionExit = options.onExecutionExit ?? (() => {});
    this.themeObserver = new MutationObserver(() => this.refresh());
    this.themeObserver.observe(document.documentElement, { attributes: true, attributeFilter: ['style', 'class', 'data-theme'] });
  }
  statusOf(tab, session) {
    if (!tab?.terminalId || !session?.id) return null;
    const key = tab.mode === 'user-shell' ? `${session.id}:exec:${tab.terminalId}` : `${session.id}:${tab.terminalId}`;
    return this.entries.get(key)?.status ?? null;
  }
  focus(tab, session) {
    if (!tab?.terminalId || !session?.id) return false;
    const key = tab.mode === 'user-shell' ? `${session.id}:exec:${tab.terminalId}` : `${session.id}:${tab.terminalId}`;
    const entry = this.entries.get(key);
    if (!entry || entry.closed || entry.status !== 'running' || !entry.view.isConnected) return false;
    entry.term.focus();
    return true;
  }
  view(tab, session) {
    // A composer `!command` that needs a terminal is an execution, not a
    // second terminal shell: the Runtime's user-shell PTY is the process.
    if (tab.mode === 'user-shell') return this.executionView(tab, session);
    if (!session?.id || !session.repository) {
      const node = document.createElement('div'); node.className = 'terminal-offline';
      node.textContent = '请先打开有工作区的会话，再新建终端'; return node;
    }
    tab.terminalId ??= crypto.randomUUID();
    const key = `${session.id}:${tab.terminalId}`;
    let entry = this.entries.get(key);
    if (!entry) { entry = this.create(tab, session); this.entries.set(key, entry); }
    requestAnimationFrame(() => { this.fit(entry); if (entry.status === 'running' && entry.view.isConnected && document.activeElement === document.body) entry.term.focus(); });
    return entry.view;
  }
  create(tab, session) {
    const view = document.createElement('div'); view.className = 'terminal-view'; view.dataset.terminalId = tab.terminalId;
    const screen = document.createElement('div'); screen.className = 'terminal-screen';
    const status = document.createElement('div'); status.className = 'terminal-status'; status.setAttribute('role', 'status');
    const detail = document.createElement('span'); detail.className = 'terminal-status-detail';
    const retry = document.createElement('button'); retry.type = 'button'; retry.textContent = '重新查询状态'; retry.hidden = true;
    const errorBox = document.createElement('details'); errorBox.className = 'terminal-error'; errorBox.hidden = true;
    const errorSummary = document.createElement('summary'); errorSummary.textContent = '技术详情';
    const errorPre = document.createElement('pre'); errorPre.className = 'terminal-error-text';
    const errorCopy = document.createElement('button'); errorCopy.type = 'button'; errorCopy.className = 'terminal-error-copy'; errorCopy.textContent = '复制错误信息';
    errorBox.append(errorSummary, errorPre, errorCopy);
    status.append(detail, retry); view.append(screen, status, errorBox);
    const term = new Terminal({ cursorBlink: true, scrollback: 5000, allowProposedApi: true, allowTransparency: false });
    const fit = new FitAddon(); term.loadAddon(fit);
    const entry = { tab, view, screen, detail, retry, errorBox, errorPre, term, fit, status: 'starting', cursor: 0, closed: false, shell: '', created: false, createFailed: false, createRejected: false, params: { session_id: session.id, terminal_id: tab.terminalId }, writes: Promise.resolve() };
    this.setStatus(entry, 'starting');
    this.mount(entry);
    // Keep terminal keys (Ctrl+C, arrows, Escape) inside the terminal. Native
    // copy/paste still works through xterm's textarea and Electron's menu.
    screen.addEventListener('keydown', event => event.stopPropagation());
    screen.addEventListener('pointerdown', () => term.focus());
    term.onData(data => this.write(entry, new TextEncoder().encode(data)));
    term.onBinary(data => this.write(entry, Uint8Array.from(data, char => char.charCodeAt(0))));
    term.onResize(({ cols, rows }) => {
      if (entry.status !== 'running') return;
      this.api.resizeTerminal({ ...entry.params, cols, rows }).catch(error => this.unknown(entry, error));
    });
    entry.observer = new ResizeObserver(() => this.fit(entry)); entry.observer.observe(screen);
    retry.addEventListener('click', () => {
      retry.hidden = true;
      if (entry.createFailed) void this.start(entry); else void this.observe(entry);
    });
    errorCopy.addEventListener('click', () => {
      const text = entry.errorPre.textContent ?? '';
      Promise.resolve(this.api.copyText?.(text)).then(() => {
        errorCopy.textContent = '已复制';
        setTimeout(() => { errorCopy.textContent = '复制错误信息'; }, 1200);
      }).catch(() => { errorCopy.textContent = '复制失败'; });
    });
    // Rebinding a persisted tab must never start a new shell.
    if (tab.restored) {
      entry.created = true;
      entry.started = this.observe(entry);
    } else this.start(entry);
    return entry;
  }
  /** Wait for attachment to obtain real terminal dimensions, never 0 x 0.
   * A create the runtime rejected is not retried on close: it never existed. */
  start(entry) {
    entry.createFailed = false;
    entry.createRejected = false;
    entry.started = new Promise(resolve => requestAnimationFrame(resolve)).then(() => {
      this.fit(entry);
      const { cols, rows } = entry.term;
      return this.api.createTerminal({ ...entry.params, cols, rows }).then(result => {
        const wasStarting = entry.status === 'starting';
        entry.created = true;
        this.apply(entry, result);
        if (entry.status === 'running' && !entry.closed && !entry.closing) {
          if (entry.term.cols !== cols || entry.term.rows !== rows) {
            this.api.resizeTerminal({ ...entry.params, cols: entry.term.cols, rows: entry.term.rows })
              .catch(error => this.unknown(entry, error));
          }
          if (wasStarting && entry.view.isConnected && document.activeElement === document.body && !document.querySelector('dialog[open]')) entry.term.focus();
        }
        if (!entry.closed && !entry.closing) void this.observe(entry);
      }).catch(error => {
        entry.createFailed = true;
        entry.createRejected = error?.kind === 'rejected' || error?.code === 'terminal_unsupported' || error?.code === 'terminal_not_found';
        this.unknown(entry, error);
      });
    });
    return entry.started;
  }
  setStatus(entry, status, message = '') {
    if (entry.status !== status) queueMicrotask(() => this.onStatus());
    entry.status = status; entry.view.dataset.status = status;
    entry.term.options.disableStdin = status !== 'running';
    const labels = { starting: '正在启动…', running: '运行中', killing: '正在关闭…', exited: '已退出', killed: '已关闭', unknown: '状态未知' };
    entry.detail.textContent = `${entry.shell ? `${entry.shell} · ` : ''}${labels[status] ?? status}${message ? ` · ${message}` : ''}`;
    entry.retry.hidden = status !== 'unknown';
    if (status !== 'unknown') { entry.errorBox.hidden = true; entry.errorPre.textContent = ''; }
  }
  unknown(entry, error) {
    clearTimeout(entry.timer);
    const raw = String(error?.message ?? error ?? '未知错误');
    this.setStatus(entry, 'unknown', friendlyTerminalError(error));
    entry.errorPre.textContent = raw;
    entry.errorBox.hidden = false;
    entry.retry.hidden = false;
    entry.retry.textContent = entry.createFailed ? '重试创建终端' : '重新查询状态';
  }
  apply(entry, result) {
    if (result.truncated) {
      // Queue CAN + RIS after pending writes. A synchronous reset would let
      // older, not-yet-parsed text reappear in the freshly reset buffer.
      entry.term.write('\x18\x1bc', () => entry.actions?.reset());
      entry.term.writeln('[较早的终端输出已超出保留范围，已重置显示]\r\n');
    }
    if (result.data_base64) entry.term.write(Uint8Array.from(atob(result.data_base64), char => char.charCodeAt(0)));
    if (Number.isSafeInteger(result.next_cursor)) entry.cursor = result.next_cursor;
    if (result.shell) {
      entry.shell = result.shell.split(/[\\/]/).at(-1);
      if (entry.tab.title !== entry.shell) { entry.tab.title = entry.shell; this.onTitle(); }
    }
    this.setStatus(entry, result.output_error && ['running', 'killing'].includes(result.status) ? 'unknown' : result.status, result.output_error ?? (result.exit_code != null ? `退出码 ${result.exit_code}` : ''));
  }
  async observe(entry) {
    if (entry.closed || entry.closing) return;
    try {
      const result = await this.api.observeTerminal({ ...entry.params, cursor: entry.cursor, max_bytes: 65536 });
      if (entry.closed || entry.closing) return;
      entry.retryDelay = 0;
      this.apply(entry, result);
      if (['running', 'killing'].includes(entry.status)) entry.timer = setTimeout(() => this.observe(entry), 75);
    } catch (error) {
      if (entry.closed || entry.closing) return;
      // A transport outage is not a terminal fact: the PTY lives in the
      // Execution Host, not in the bridge. Keep polling through the reconnect
      // instead of marking the terminal dead.
      if (entry.created && retryableTerminalError(error)) {
        clearTimeout(entry.timer);
        entry.retryDelay = Math.min(5000, (entry.retryDelay ?? 500) * 2);
        this.setStatus(entry, 'starting', '连接中断，正在重试…');
        entry.timer = setTimeout(() => this.observe(entry), entry.retryDelay);
        return;
      }
      this.unknown(entry, error);
    }
  }
  write(entry, bytes) {
    if (entry.status !== 'running') return;
    // Sequential writes preserve input ordering. A failed/unknown delivery stops
    // queued input; replaying any of it could execute a command twice.
    for (let offset = 0; offset < bytes.length; offset += 16384) {
      const data_base64 = btoa(String.fromCharCode(...bytes.subarray(offset, offset + 16384)));
      entry.writes = entry.writes.then(async () => {
        if (entry.status !== 'running') return;
        try { await this.api.writeTerminal({ ...entry.params, data_base64 }); }
        catch (error) { this.unknown(entry, error); }
      });
    }
  }
  /* ------------------------------------------------ interactive user shell */

  executionView(tab, session) {
    if (!session?.id) {
      const node = document.createElement('div'); node.className = 'terminal-offline';
      node.textContent = '请先打开有工作区的会话，再运行命令'; return node;
    }
    tab.terminalId ??= crypto.randomUUID();
    const key = `${session.id}:exec:${tab.terminalId}`;
    let entry = this.entries.get(key);
    if (!entry) { entry = this.createExecution(tab, session); this.entries.set(key, entry); }
    requestAnimationFrame(() => {
      if (entry.closed) return;
      this.fit(entry);
      if (entry.status === 'running' && entry.view.isConnected && document.activeElement === document.body) entry.term.focus();
      // A freshly opened tab starts its command only after the emulator has
      // real dimensions. An attached tab (reload, another pane) never starts
      // a second execution.
      if (!entry.executionId && !entry.startRequested) this.requestStart(entry);
    });
    return entry.view;
  }

  createExecution(tab, session) {
    const view = document.createElement('div'); view.className = 'terminal-view user-shell-view'; view.dataset.terminalId = tab.terminalId;
    const screen = document.createElement('div'); screen.className = 'terminal-screen';
    const status = document.createElement('div'); status.className = 'terminal-status'; status.setAttribute('role', 'status');
    const detail = document.createElement('span'); detail.className = 'terminal-status-detail';
    const retry = document.createElement('button'); retry.type = 'button'; retry.textContent = '关闭'; retry.hidden = false;
    const errorBox = document.createElement('details'); errorBox.className = 'terminal-error'; errorBox.hidden = true;
    const errorSummary = document.createElement('summary'); errorSummary.textContent = '技术详情';
    const errorPre = document.createElement('pre'); errorPre.className = 'terminal-error-text';
    const errorCopy = document.createElement('button'); errorCopy.type = 'button'; errorCopy.className = 'terminal-error-copy'; errorCopy.textContent = '复制错误信息';
    errorBox.append(errorSummary, errorPre, errorCopy);
    status.append(detail, retry); view.append(screen, status, errorBox);
    const term = new Terminal({ cursorBlink: true, scrollback: 5000, allowProposedApi: true, allowTransparency: false });
    const fit = new FitAddon(); term.loadAddon(fit);
    const entry = {
      tab, view, screen, detail, retry, errorBox, errorPre, term, fit,
      status: 'starting',
      cursor: 0, closed: false, shell: '', created: true, mode: 'user-shell',
      commandId: tab.commandId, command: tab.command, executionId: tab.executionId ?? null,
      startRequested: false, finished: tab.finished === true, startRejected: false,
      params: { session_id: session.id }, writes: Promise.resolve(),
    };
    // A restored tab proves nothing about the process until the Runtime
    // snapshot says so. Only a tab the current renderer just started may
    // claim to be running, and no tab is ever restarted by mounting.
    const initial = tab.finished ? (tab.finishedStatus ?? 'unknown')
      : (tab.running ? 'running' : 'starting');
    this.setExecutionStatus(entry, initial, tab.finishedDetail ?? '');
    this.mount(entry);
    screen.addEventListener('keydown', event => event.stopPropagation());
    screen.addEventListener('pointerdown', () => term.focus());
    term.onData(data => this.executionWrite(entry, new TextEncoder().encode(data)));
    term.onBinary(data => this.executionWrite(entry, Uint8Array.from(data, char => char.charCodeAt(0))));
    term.onResize(({ cols, rows }) => {
      if (entry.status !== 'running' || !entry.executionId) return;
      this.api.userShellInput({ session_id: entry.params.session_id, execution_id: entry.executionId, input: { operation: 'resize', cols, rows } })
        .catch(() => { /* resize is idempotent; the next size change retries */ });
    });
    entry.observer = new ResizeObserver(() => this.fit(entry)); entry.observer.observe(screen);
    retry.addEventListener('click', () => this.close(entry.tab, entry.params.session_id).catch(() => {}));
    errorCopy.addEventListener('click', () => {
      const text = entry.errorPre.textContent ?? '';
      Promise.resolve(this.api.copyText?.(text)).then(() => {
        errorCopy.textContent = '已复制';
        setTimeout(() => { errorCopy.textContent = '复制错误信息'; }, 1200);
      }).catch(() => { errorCopy.textContent = '复制失败'; });
    });
    return entry;
  }

  requestStart(entry) {
    if (entry.closed || entry.startRequested) return;
    entry.startRequested = true;
    if (!this.startExecution) { this.executionError(entry, new Error('当前窗口无法启动用户终端')); return; }
    Promise.resolve()
      .then(() => this.startExecution(entry.tab, entry.term.cols, entry.term.rows))
      .catch(error => {
        // A definitive refusal leaves no process; an unknown delivery may
        // have started one. Neither is retried: the tab shows what happened.
        entry.startRejected = /^runtime error:/.test(String(error?.message ?? error));
        this.executionError(entry, error);
      });
  }

  setExecutionStatus(entry, status, message = '') {
    if (entry.status !== status) queueMicrotask(() => this.onStatus());
    entry.status = status; entry.view.dataset.status = status;
    entry.term.options.disableStdin = status !== 'running';
    const labels = { starting: '正在启动…', running: '终端运行中', killing: '正在停止…', exited: '已退出', killed: '已停止', unknown: '状态未知' };
    entry.detail.textContent = `${labels[status] ?? status}${message ? ` · ${message}` : ''}`;
    if (status !== 'unknown') { entry.errorBox.hidden = true; entry.errorPre.textContent = ''; }
  }

  executionError(entry, error) {
    const raw = String(error?.message ?? error ?? '未知错误');
    this.setExecutionStatus(entry, 'unknown', '启动失败');
    entry.errorPre.textContent = raw;
    entry.errorBox.hidden = false;
  }

  /** Bind the Runtime's execution id to the tab that requested it, or mark a
   * restored tab running once the Runtime's snapshot says that is true. */
  bindExecution(originCommandId, executionId) {
    if (!executionId) return;
    for (const entry of this.entries.values()) {
      if (entry.mode !== 'user-shell') continue;
      if (entry.commandId !== originCommandId && entry.executionId !== executionId) continue;
      entry.executionId = executionId;
      entry.tab.executionId = executionId;
      entry.tab.running = true;
      delete entry.tab.finished;
      delete entry.tab.finishedStatus;
      delete entry.tab.finishedDetail;
      entry.finished = false;
      this.setExecutionStatus(entry, 'running');
      requestAnimationFrame(() => { this.fit(entry); entry.term.focus(); });
    }
  }

  executionOutput(executionId, dataBase64) {
    if (typeof dataBase64 !== 'string' || !dataBase64) return;
    const bytes = Uint8Array.from(atob(dataBase64), char => char.charCodeAt(0));
    for (const entry of this.entries.values()) {
      if (entry.mode === 'user-shell' && entry.executionId === executionId) { entry.term.write(bytes); return; }
    }
  }

  executionExited(event) {
    for (const entry of this.entries.values()) {
      if (entry.mode !== 'user-shell' || entry.executionId !== event.execution_id) continue;
      const cancelled = event.status === 'cancelled';
      const status = cancelled ? 'killed' : 'exited';
      const detail = cancelled ? '已停止' : (Number.isInteger(event.exit_code) ? `退出码 ${event.exit_code}` : '已结束');
      entry.finished = true;
      entry.tab.running = false;
      entry.tab.finished = true; entry.tab.finishedStatus = status; entry.tab.finishedDetail = detail;
      this.setExecutionStatus(entry, status, detail);
      this.onExecutionExit(entry, event);
    }
  }

  /** Apply the Runtime's snapshot verdict to a tab that may or may not be
   * mounted right now. The tab record is the durable view of the execution. */
  applyFinished(tab, status, detail) {
    for (const entry of this.entries.values()) {
      if (entry.mode !== 'user-shell' || entry.tab !== tab) continue;
      entry.finished = true;
      this.setExecutionStatus(entry, status, detail);
    }
  }

  markExecutionUnknown(tab, message) {
    for (const entry of this.entries.values()) {
      if (entry.mode !== 'user-shell' || entry.tab !== tab) continue;
      this.setExecutionStatus(entry, 'unknown', message);
    }
  }

  executionWrite(entry, bytes) {
    if (entry.status !== 'running' || !entry.executionId || entry.finished) return;
    // One terminal step is never replayed. A failed write marks the input as
    // unknown and stops accepting more bytes; the process may still be alive.
    for (let offset = 0; offset < bytes.length; offset += 16384) {
      const data_base64 = btoa(String.fromCharCode(...bytes.subarray(offset, offset + 16384)));
      entry.writes = entry.writes.then(async () => {
        if (entry.status !== 'running') return;
        try {
          await this.api.userShellInput({ session_id: entry.params.session_id, execution_id: entry.executionId, input: { operation: 'write', data_base64 } });
        } catch (error) {
          this.executionError(entry, error);
        }
      });
    }
  }

  async closeExecution(tab, sessionId) {
    const entry = this.entries.get(`${sessionId}:exec:${tab.terminalId}`);
    if (!entry) return;
    if (entry.closing) return entry.closing;
    entry.closing = (async () => {
      clearTimeout(entry.timer);
      if (entry.executionId && !entry.finished) {
        this.setExecutionStatus(entry, 'killing');
        try { await this.api.cancelUserShell({ session_id: entry.params.session_id, execution_id: entry.executionId }); }
        catch { /* the exit event is the authority; the tab still closes */ }
      }
      this.disposeExecution(entry);
    })().finally(() => { entry.closing = null; });
    return entry.closing;
  }

  disposeExecution(entry) {
    entry.closed = true;
    entry.observer?.disconnect();
    entry.actions?.dispose();
    entry.navigation?.dispose();
    entry.rendering?.dispose();
    entry.term.dispose();
    this.entries.delete(`${entry.params.session_id}:exec:${entry.tab.terminalId}`);
  }

  mount(entry) {
    const { term, screen, view } = entry;
    const gpu = this.style(entry);
    term.open(screen);
    entry.rendering = enhanceTerminal(term, screen, gpu, () => this.fit(entry));
    entry.actions = installTerminalActions(entry, this.api, this.options);
    entry.navigation = installNavigation({ term, screen, view, openFile: entry.actions.openFile, openUrl: entry.actions.openUrl });
  }
  style(entry) {
    const css = getComputedStyle(document.documentElement);
    styleTerminal(entry.term, css);
    const gpu = css.getPropertyValue('--terminal-gpu').trim() !== '0';
    entry.rendering?.setGpu(gpu);
    return gpu;
  }
  fit(entry) {
    if (!entry.screen.isConnected || !entry.screen.clientWidth || !entry.screen.clientHeight || entry.closed) return;
    entry.fit.fit();
  }
  refresh() { for (const entry of this.entries.values()) { this.style(entry); this.fit(entry); } }
  async close(tab, sessionId) {
    if (tab.mode === 'user-shell') return this.closeExecution(tab, sessionId);
    const entry = this.entries.get(`${sessionId}:${tab.terminalId}`);
    if (!entry) return;
    if (entry.closing) return entry.closing;
    if (entry.createFailed && entry.createRejected) {
      // The runtime refused admission, so no process exists to stop.
      this.dispose(entry, sessionId, tab.terminalId);
      return;
    }
    entry.closing = (async () => {
      await entry.started;
      clearTimeout(entry.timer); this.setStatus(entry, 'killing');
      try {
        const result = await this.api.closeTerminal(entry.params);
        this.apply(entry, result);
        if (!['exited', 'killed'].includes(result.status)) throw new Error('尚未确认终端进程退出');
        this.dispose(entry, sessionId, tab.terminalId);
      } catch (error) {
        // The host authoritatively has no such process: there is nothing left
        // to stop, so the tab closes instead of keeping a dead id.
        if (error?.code === 'terminal_not_found') {
          this.dispose(entry, sessionId, tab.terminalId);
          return;
        }
        this.unknown(entry, error); throw error;
      }
      finally { entry.closing = null; }
    })();
    return entry.closing;
  }
  dispose(entry, sessionId, terminalId) {
    clearTimeout(entry.timer);
    entry.closed = true;
    entry.observer?.disconnect();
    entry.actions?.dispose();
    entry.navigation?.dispose();
    entry.rendering?.dispose();
    entry.term.dispose();
    this.entries.delete(`${sessionId}:${terminalId}`);
  }
}

/** Operator-facing summary; the raw runtime text stays under 技术详情. */
export function retryableTerminalError(error) {
  return ['outcome_unknown', 'not_sent', 'transport', 'closed'].includes(error?.kind);
}

export function friendlyTerminalError(error) {
  if (error?.code === 'terminal_unsupported') return '当前执行宿主不支持终端（可能仍有旧版本进程在运行），请结束后端旧进程后重试';
  if (error?.code === 'terminal_not_found') return '终端进程已不存在';
  return '终端操作失败，输入未自动重发';
}
