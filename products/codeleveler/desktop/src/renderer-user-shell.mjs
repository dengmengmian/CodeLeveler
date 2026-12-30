// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: user direct shell.
// Factory with explicit live-binding accessors passed through `deps`.
import { connectionUsable } from './connection-state.mjs';
import { classifyUserShell } from './user-shell.mjs';
import { commandEnvelope } from './state.mjs';
export function createUserShellModule(deps) {
/* ------------------------------------------------------- user direct shell */

/** `!command` is the person's own execution. It never becomes a model
 * message, never waits behind message delivery, and its command text is only
 * ever sent to the Runtime that owns the session's host execution. */
async function submitUserShellCommand(draftText, command) {
  if (deps.composerSubmitting) return;
  if (deps.agentDrilldown) { deps.composerError('此子 Agent 只读：Runtime 未提供独立会话输入接口'); return; }
  if (!connectionUsable(deps.connectionState)) { deps.composerError('Runtime 连接不可用，命令未发送；请重试连接'); return; }
  if (!deps.current) { deps.composerError('请先打开或新建会话，再执行用户命令'); return; }
  if (deps.uncertain) { deps.composerError('上一个操作结果未知，请先刷新确认'); return; }
  deps.composerError('');
  deps.composerSubmitting = true;
  deps.controls();
  try {
    if (classifyUserShell(command) === 'interactive') {
      openUserShellTerminal(draftText, command, deps.current.session.id);
    } else {
      await startPlainUserShell(draftText, command);
    }
  } catch (error) {
    deps.composerError(error.message);
  } finally {
    deps.composerSubmitting = false;
    deps.controls();
  }
}

async function startPlainUserShell(draftText, command) {
  const sessionId = deps.current.session.id;
  const envelope = commandEnvelope(sessionId, { type: 'run_user_shell', session_id: sessionId, command }, null);
  let result;
  try { result = await deps.api.deliver(envelope); }
  catch (error) { throw new Error(error.message); }
  if (!result.ok) {
    if (['outcome_unknown', 'transport'].includes(result.error.kind)) {
      // The command may be running. This client never replays it; the draft
      // leaves so a retry is not one keystroke away.
      deps.uncertain = envelope;
      clearSubmittedUserShell(draftText);
      deps.renderInteractions();
      throw new Error(`${result.error.message}（命令可能已开始，请先刷新确认）`);
    }
    throw new Error(result.error.message);
  }
  if (deps.uncertain?.command_id === envelope.command_id) deps.uncertain = null;
  clearSubmittedUserShell(draftText);
}

function openUserShellTerminal(draftText, command, sessionId) {
  const tab = deps.openRightbarTab('terminal', {
    mode: 'user-shell',
    command,
    commandId: crypto.randomUUID(),
    draftText,
    title: `! ${command.length > 26 ? `${command.slice(0, 26)}…` : command}`,
  });
  if (!tab) return;
  tab.sessionId = sessionId;
  deps.persistRightbar();
}

/** Called by the mounted terminal view once it has real dimensions. The
 * envelope identity is the correlation the Runtime echoes as
 * `origin_command_id`; command text is never the key. */
async function startUserShellTerminalExecution(tab, cols, rows) {
  const sessionId = tab.sessionId ?? deps.current?.session.id;
  if (!sessionId) throw new Error('会话已关闭，命令未发送');
  const envelope = {
    command_id: tab.commandId,
    session_id: sessionId,
    expected_version: null,
    issued_at: new Date().toISOString(),
    command: { type: 'run_interactive_shell', session_id: sessionId, command: tab.command, cols, rows },
  };
  let result;
  try { result = await deps.api.deliver(envelope); }
  catch (error) { throw new Error(error.message); }
  if (!result.ok) {
    if (['outcome_unknown', 'transport'].includes(result.error.kind)) {
      deps.uncertain = envelope;
      clearSubmittedUserShell(tab.draftText);
      deps.renderInteractions();
    }
    throw new Error(result.error.message);
  }
  if (deps.uncertain?.command_id === envelope.command_id) deps.uncertain = null;
  clearSubmittedUserShell(tab.draftText);
}

function clearSubmittedUserShell(draftText) {
  if (!draftText || deps.$('message').value.trim() !== draftText) return;
  deps.$('message').value = '';
  deps.clearDraft();
  deps.resizeComposer();
}

/** Keep every execution tab aligned with the Runtime's own snapshot and live
 * events. A missing execution after a reconnect is UNKNOWN, never a re-run. */
function reconcileUserShellTabs() {
  if (!deps.current) return;
  const shells = deps.current.session?.user_shells ?? [];
  for (const tab of Object.values(deps.rightbarTabs)) {
    if (tab.mode !== 'user-shell') continue;
    const shell = shells.find(item => (tab.executionId && item.id === tab.executionId)
      || (!tab.executionId && item.origin_command_id && item.origin_command_id === tab.commandId));
    if (!shell) {
      if (tab.executionId && !tab.finished) deps.terminals.markExecutionUnknown(tab, '执行状态未知');
      continue;
    }
    if (!tab.executionId) tab.executionId = shell.id;
    if (['running', 'background'].includes(shell.status)) {
      if (tab.finished) { tab.finished = false; delete tab.finishedStatus; delete tab.finishedDetail; }
      tab.running = true;
      deps.terminals.bindExecution(tab.commandId, shell.id);
      continue;
    }
    tab.running = false;
    const status = shell.status === 'cancelled' ? 'killed' : shell.status === 'unknown' ? 'unknown' : 'exited';
    const detail = shell.status === 'unknown' ? '结果未知'
      : shell.status === 'cancelled' ? '已停止'
        : Number.isInteger(shell.exit_code) ? `退出码 ${shell.exit_code}` : '已结束';
    tab.finished = true;
    tab.finishedStatus = status;
    tab.finishedDetail = detail;
    deps.terminals.applyFinished(tab, status, detail);
  }
}

function rerunUserShellInTerminal(command) {
  deps.action(async () => {
    if (!deps.current) throw new Error('请先打开或新建会话');
    openUserShellTerminal(`!${command}`, command, deps.current.session.id);
  }, { onError: deps.composerError, clearGlobal: false });
}
  return {
    submitUserShellCommand,
    startUserShellTerminalExecution,
    reconcileUserShellTabs,
    rerunUserShellInTerminal,
  };
}