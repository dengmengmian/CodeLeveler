import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const { installUserShellIpc } = require('../src/user-shell-ipc.cjs');

const execution = 'ush-3f1a2b3c-4d5e-6f70-8192-a3b4c5d6e7f8';
const write = { session_id: 's1', execution_id: execution, input: { operation: 'write', data_base64: Buffer.from('pä\n').toString('base64') } };
const resize = { session_id: 's1', execution_id: execution, input: { operation: 'resize', cols: 120, rows: 40 } };

function harness() {
  const handlers = new Map();
  const calls = [];
  const bridge = { request: async (method, params) => { calls.push({ method, params }); return { ok: true }; } };
  const ipc = installUserShellIpc({ handle: (channel, handler) => handlers.set(channel, handler), bridge });
  return { handlers, calls, ipc };
}

test('terminal input and resize travel exactly once to the runtime', async () => {
  const h = harness();
  assert.deepEqual(await h.handlers.get('desktop:user-shell-input')(write), { ok: true });
  assert.deepEqual(await h.handlers.get('desktop:user-shell-input')(resize), { ok: true });
  assert.deepEqual(h.calls.map(call => call.method), ['user_shell_input', 'user_shell_input']);
  assert.equal(h.calls[0].params.input.data_base64, write.input.data_base64);
});

test('malformed input never reaches the runtime', async () => {
  const h = harness();
  const handler = h.handlers.get('desktop:user-shell-input');
  const bad = [
    null,
    [],
    'x',
    { ...write, extra: 1 },
    { session_id: '', execution_id: execution, input: write.input },
    { session_id: 's1', execution_id: '', input: write.input },
    { session_id: 's1', execution_id: 'nope', input: write.input },
    { session_id: 's1', execution_id: execution, input: null },
    { session_id: 's1', execution_id: execution, input: { operation: 'write', data_base64: '' } },
    { session_id: 's1', execution_id: execution, input: { operation: 'write', data_base64: 'not base64!' } },
    { session_id: 's1', execution_id: execution, input: { operation: 'write', data_base64: Buffer.alloc(65537).toString('base64') } },
    { session_id: 's1', execution_id: execution, input: { operation: 'write', data_base64: write.input.data_base64, extra: 1 } },
    { session_id: 's1', execution_id: execution, input: { operation: 'resize', cols: 0, rows: 24 } },
    { session_id: 's1', execution_id: execution, input: { operation: 'resize', cols: 80, rows: 1001 } },
    { session_id: 's1', execution_id: execution, input: { operation: 'resize', cols: 80.5, rows: 24 } },
    { session_id: 's1', execution_id: execution, input: { operation: 'signal' } },
  ];
  for (const request of bad) await assert.rejects(handler(request), undefined, JSON.stringify(request));
  assert.equal(h.calls.length, 0);
});

test('cancelling one execution is a scoped, single request', async () => {
  const h = harness();
  assert.deepEqual(await h.handlers.get('desktop:cancel-user-shell')({ session_id: 's1', execution_id: execution }), { ok: true });
  assert.deepEqual(h.calls, [{ method: 'cancel_user_shell', params: { session_id: 's1', execution_id: execution } }]);
  for (const request of [null, {}, { session_id: 's1' }, { session_id: '', execution_id: execution }, { session_id: 's1', execution_id: execution, force: true }]) {
    await assert.rejects(h.handlers.get('desktop:cancel-user-shell')(request));
  }
  assert.equal(h.calls.length, 1);
});

test('a quitting desktop cancels only the interactive executions it admitted', async () => {
  const h = harness();
  h.ipc.track('cmd-1', 's1');
  h.ipc.observe({ event: 'runtime', session_id: 's1', data: { type: 'user_shell_started', execution_id: execution, origin_command_id: 'cmd-1' } });
  h.ipc.track('cmd-2', 's1');
  h.ipc.untrack('cmd-2');
  h.ipc.observe({ event: 'runtime', session_id: 's1', data: { type: 'user_shell_started', execution_id: 'ush-other', origin_command_id: 'cmd-2' } });
  await h.ipc.shutdown();
  assert.deepEqual(h.calls.filter(call => call.method === 'cancel_user_shell').map(call => call.params.execution_id), [execution]);
});

test('an exited execution is not cancelled again at shutdown', async () => {
  const h = harness();
  h.ipc.track('cmd-1', 's1');
  h.ipc.observe({ event: 'runtime', session_id: 's1', data: { type: 'user_shell_started', execution_id: execution, origin_command_id: 'cmd-1' } });
  h.ipc.observe({ event: 'runtime', session_id: 's1', data: { type: 'user_shell_exited', execution_id: execution } });
  await h.ipc.shutdown();
  assert.equal(h.calls.filter(call => call.method === 'cancel_user_shell').length, 0);
});
