import { performance } from 'node:perf_hooks';
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { projectSnapshot } from '../src/state.mjs';

const desktopRoot = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const readSrc = name => fs.readFileSync(path.join(desktopRoot, 'src', name), 'utf8');

test('DUX-12.2: header exposes a workspace-aware #header-terminal entry wired to openTerminalEntry', () => {
  const header = readSrc('renderer-header.mjs');
  const rightbar = readSrc('renderer-rightbar.mjs');
  const renderer = readSrc('renderer.mjs');
  assert.match(header, /terminalButton\.id = 'header-terminal'/);
  assert.match(header, /deps\.openTerminalEntry\?\.\(\)/);
  assert.match(header, /aria-keyshortcuts.*Control\+`/);
  assert.match(rightbar, /function openTerminalEntry\(\)/);
  assert.match(rightbar, /当前会话没有工作区，无法打开终端/);
  assert.match(renderer, /'openTerminalEntry'/);
});

test('DUX-12.1: openSideQuestionTab focuses side chat and focusSideChat retries until iframe mounts', () => {
  const rightbar = readSrc('renderer-rightbar.mjs');
  assert.match(rightbar, /async function openSideQuestionTab[\s\S]{0,600}focusSideChat\(tab\)/);
  assert.match(rightbar, /function focusSideChat\(tab\)[\s\S]{0,500}if \(sideChats\.focus\(chatTab\)\)/);
});

test('DUX-10: collapsed execution groups visibly display failure counts in .execution-status', () => {
  const conv = readSrc('renderer-conversation.mjs');
  assert.match(conv, /if \(view\.failed > 0\) statusHost\.append\(el\('span', 'execution-failure'/);
});

test('DUX-06: openTask guards post-history scroll restore and telemetry timer against rapid session switches', () => {
  const lifecycle = readSrc('renderer-lifecycle.mjs');
  assert.match(lifecycle, /if \(!deps\.historyLoaded\) await loadHistory\(\);\s*if \(version !== deps\.opening \|\| deps\.current\?\.session\?\.id !== openedSessionId\)/);
});

test('DUX-15: XL scale replay (10,000 messages, 2,000 tools) stays fast under O(turn) projection', () => {
  const entries = [];
  for (let i = 0; i < 5000; i += 1) {
    entries.push({ event: { type: 'turn_start' } });
    entries.push({ event: { type: 'user_message_added', message: { id: `u${i}`, role: 'user', text: `q${i}` } }, at: '2027-01-01T00:00:00Z' });
    if (i < 2000) {
      entries.push({ event: { type: 'tool_call_started', id: `t${i}`, name: 'read_file', arguments: { path: `f${i}.mjs` } } });
      entries.push({ event: { type: 'tool_call_completed', id: `t${i}`, name: 'read_file', success: i % 10 !== 0, preview: 'ok' } });
    }
    entries.push({ event: { type: 'assistant_message_started', message_id: `a${i}` } });
    entries.push({ event: { type: 'assistant_text_delta', message_id: `a${i}`, delta: `a${i}` } });
    entries.push({ event: { type: 'assistant_message_completed', message_id: `a${i}` } });
    entries.push({ event: { type: 'turn_answered' } });
  }
  const t0 = performance.now();
  const projected = projectSnapshot({ id: 'xl', status: 'idle' }, entries);
  const elapsed = performance.now() - t0;
  assert.equal(projected.messages.length, 10000);
  assert.equal(projected.tools.length, 2000);
  assert.ok(elapsed < 800, `XL replay took ${elapsed.toFixed(1)}ms; expected < 800ms`);
});
