import test from 'node:test';
import assert from 'node:assert/strict';
import { friendlyTerminalError, retryableTerminalError } from '../src/terminal.mjs';

test('terminal retry and failure copy come from structured kind/code, never message prose', () => {
  assert.equal(retryableTerminalError({ kind: 'outcome_unknown', message: 'lost' }), true);
  assert.equal(retryableTerminalError({ kind: 'not_sent', message: 'lost' }), true);
  assert.equal(retryableTerminalError({ kind: 'transport', message: 'lost' }), true);
  assert.equal(retryableTerminalError({ kind: 'closed', message: 'lost' }), true);
  assert.equal(retryableTerminalError({ kind: 'rejected', message: 'Runtime bridge disconnected' }), false);
  assert.equal(retryableTerminalError('Runtime bridge disconnected'), false);
  assert.equal(friendlyTerminalError({ code: 'terminal_unsupported', message: 'whatever' }), '当前执行宿主不支持终端（可能仍有旧版本进程在运行），请结束后端旧进程后重试');
  assert.equal(friendlyTerminalError({ code: 'terminal_not_found', message: 'whatever' }), '终端进程已不存在');
  assert.equal(friendlyTerminalError({ message: 'Execution Host missing terminal.pty' }), '终端操作失败，输入未自动重发');
  assert.equal(friendlyTerminalError({ message: 'unknown hosted task' }), '终端操作失败，输入未自动重发');
});
