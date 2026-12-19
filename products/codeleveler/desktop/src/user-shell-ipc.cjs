// Desktop IPC for the input side of an interactive user shell. The Runtime
// owns the PTY and the execution identity; this adapter only proves the shape
// and forwards one write or resize. Bytes are never logged or persisted here.
const EXECUTION = /^ush-[A-Za-z0-9-]{1,120}$/;

function boundedString(value, max) {
  return typeof value === 'string' && value.length > 0 && value.length <= max;
}

function exactKeys(value, keys) {
  return !!value && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

function validInput(input) {
  if (!input || typeof input !== 'object' || Array.isArray(input)) return false;
  if (input.operation === 'write') {
    if (!exactKeys(input, ['operation', 'data_base64'])) return false;
    if (typeof input.data_base64 !== 'string' || !input.data_base64
      || input.data_base64.length > 87384
      || !/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(input.data_base64)) return false;
    const bytes = Buffer.from(input.data_base64, 'base64');
    return bytes.length >= 1 && bytes.length <= 65536;
  }
  if (input.operation === 'resize') {
    return exactKeys(input, ['operation', 'cols', 'rows'])
      && [input.cols, input.rows].every(value => Number.isInteger(value) && value >= 1 && value <= 1000);
  }
  return false;
}

function validIdentity(request, keys) {
  return exactKeys(request, keys)
    && boundedString(request.session_id, 128)
    && typeof request.execution_id === 'string'
    && EXECUTION.test(request.execution_id);
}

function installUserShellIpc({ handle, bridge }) {
  // Only interactive executions this Desktop admitted are tracked. Plain
  // `!command` runs have no client input and may legitimately outlive the
  // window; another client's interactive execution is never ours to end.
  const commands = new Map();
  const executions = new Map();
  handle('desktop:user-shell-input', async request => {
    if (!validIdentity(request, ['session_id', 'execution_id', 'input']) || !validInput(request.input)) {
      throw new Error('Invalid user shell input');
    }
    // The request is forwarded exactly once. A lost response is an unknown
    // write, never a reason to replay the person's keystrokes.
    return bridge.request('user_shell_input', {
      session_id: request.session_id,
      execution_id: request.execution_id,
      input: request.input,
    });
  });
  handle('desktop:cancel-user-shell', async request => {
    if (!validIdentity(request, ['session_id', 'execution_id'])) throw new Error('Invalid user shell cancellation');
    return bridge.request('cancel_user_shell', {
      session_id: request.session_id,
      execution_id: request.execution_id,
    });
  });
  return {
    /** Note a delivery that may become an interactive execution. */
    track(commandId, sessionId) {
      if (typeof commandId === 'string' && commandId && typeof sessionId === 'string' && sessionId) commands.set(commandId, sessionId);
    },
    /** A definitive refusal means no execution will ever answer this id. */
    untrack(commandId) {
      commands.delete(commandId);
    },
    /** Learn the Runtime's execution id from the start event it echoes. */
    observe(frame) {
      if (frame?.event !== 'runtime' || !frame.data) return;
      const event = frame.data;
      if (event.type === 'user_shell_started' && event.origin_command_id) {
        const session = commands.get(event.origin_command_id);
        commands.delete(event.origin_command_id);
        if (session && session === frame.session_id && typeof event.execution_id === 'string') {
          executions.set(event.execution_id, session);
        }
        return;
      }
      if (event.type === 'user_shell_exited' && typeof event.execution_id === 'string') executions.delete(event.execution_id);
    },
    /** A quitting Desktop ends the interactive executions it still owns. */
    async shutdown() {
      const owned = [...executions.entries()];
      commands.clear();
      executions.clear();
      await Promise.allSettled(owned.map(([execution_id, session_id]) => bridge.request('cancel_user_shell', { session_id, execution_id })));
    },
  };
}

module.exports = { installUserShellIpc };
