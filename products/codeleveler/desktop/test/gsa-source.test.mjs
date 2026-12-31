import test from 'node:test';
import assert from 'node:assert/strict';
import { readSrc } from './renderer-source.mjs';

test('GSA desktop control flow uses structured fields instead of display labels or diagnostic prose', () => {
  const knowledge = readSrc('knowledge.mjs');
  assert.match(knowledge, /\['总笔记', counts\.nodes \?\? 0, 'notes'\]/);
  assert.match(knowledge, /\['待确认提案', counts\.proposals_pending \?\? 0, 'approvals'\]/);
  assert.match(knowledge, /for \(const \[label, value, targetTab\] of statItems\)/);
  assert.match(knowledge, /addEventListener\('click', \(\) => switchTab\(targetTab\)\)/);
  assert.doesNotMatch(knowledge, /label\.includes\('提案'\)|label\.includes\('事项'\)/);
  assert.match(knowledge, /commandType: command\.type/);
  assert.match(knowledge, /state\.actionPending\?\.commandType === 'import_mind_space_asset'/);
  assert.doesNotMatch(knowledge, /actionPending\?\.label === '导入资料'/);
  assert.match(knowledge, /busyEllipsis = true/);
  assert.doesNotMatch(knowledge, /label !== '重新评估'/);

  const schedules = readSrc('schedules.mjs');
  assert.match(schedules, /badges\[0\]\.code !== 'enabled'/);
  assert.doesNotMatch(schedules, /badges\[0\]\.label !== '已启用'/);

  const presentation = readSrc('presentation.mjs');
  assert.doesNotMatch(presentation, /summary === '任务执行失败'/);
  assert.doesNotMatch(presentation, /message\.includes\('附件仅支持 PNG'\)/);
  assert.match(presentation, /code==='attachment_not_image'/);

  const connection = readSrc('connection-state.mjs');
  assert.doesNotMatch(connection, /did not answer snapshot\|timed out\|outcome unknown/);
  assert.match(connection, /error\.kind === 'outcome_unknown'/);
  assert.doesNotMatch(connection, /timed out\|outcome unknown\|did not answer\|reconnecting\|not sent/i);

  const terminal = readSrc('terminal.mjs');
  assert.doesNotMatch(terminal, /Execution Host missing terminal\\\.pty/);
  assert.doesNotMatch(terminal, /unknown hosted task/);
  assert.match(terminal, /error\?\.code === 'terminal_not_found'/);
  assert.match(terminal, /error\?\.kind === 'rejected'/);

  const sidebar = readSrc('bot-sidebar.mjs');
  assert.doesNotMatch(sidebar, /Permission denied \(os error 13\)/);
  assert.match(sidebar, /e\?\.code !== 'EACCES'/);

  const lifecycle = readSrc('renderer-lifecycle.mjs');
  assert.doesNotMatch(lifecycle, /message\.includes\('version conflict'\)/);
  assert.match(lifecycle, /result\.error\.code === 'version_conflict'/);

  const main = readSrc('main.cjs');
  assert.doesNotMatch(main, /No such file or directory|os error 2/i);
  assert.match(main, /error\?\.code==='ENOENT'/);
  assert.match(main, /__levelerIpcError/);
  assert.match(main, /error\.code\?\{code:error\.code\}/);

  const preload = readSrc('preload.cjs');
  assert.match(preload, /__levelerIpcError/);
  assert.match(preload, /restoreIpcError/);
  assert.match(preload, /\['kind', 'code', 'state', 'nextStep'\]/);

  const ingress = readSrc('attachment-ingress.cjs');
  for (const code of ['attachment_too_large', 'attachment_not_image', 'attachment_changed', 'attachment_not_regular']) {
    assert.match(ingress, new RegExp(code));
  }
});
