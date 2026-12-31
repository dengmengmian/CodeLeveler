import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import {
  MAIN_DESTINATION_LABEL,
  FOLLOW_MAIN_STATUS,
  MAIN_ADDRESS_GUIDE,
  FORWARD_RECEIPT_TEXT,
  ATTACHMENT_BLOCKED_ERROR,
  EMPTY_ADDRESS_ERROR,
  parseMainAddress,
  planMainForward,
  composerAddressState,
  parentStatusLabel,
  formatParentStatus,
  previewForwardBody,
  formatForwardReceipt,
  forwardErrorMessage,
  sameDraftOwner,
  shouldClearForwardedDraft,
  canClearAfterForward,
} from '../src/side-parent.mjs';

test('desktop host serves side-parent.mjs to the renderer', () => {
  const source = readFileSync(fileURLToPath(new URL('../src/main.cjs', import.meta.url)), 'utf8');
  const match = /const assets=new Set\(\[([^\]]*)\]\)/.exec(source);
  assert.ok(match, 'main.cjs declares the protocol asset allowlist');
  assert.ok(match[1].split(',').includes("'side-parent.mjs'"), 'main.cjs assets include side-parent.mjs');
});

test('explicit /main command forwards only its body', () => {
  assert.deepEqual(parseMainAddress('/main 写个 hello'), { kind: 'valid', form: 'slash-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('  /main   hello world  '), { kind: 'valid', form: 'slash-main', body: 'hello world' });
  assert.deepEqual(parseMainAddress('/main 第一行\n第二行'), { kind: 'valid', form: 'slash-main', body: '第一行\n第二行' });
  assert.deepEqual(parseMainAddress('/main\nhello'), { kind: 'valid', form: 'slash-main', body: 'hello' });
});

test('/main rejects empty body and does not match other slash commands', () => {
  assert.deepEqual(parseMainAddress('/main'), { kind: 'empty', form: 'slash-main' });
  assert.deepEqual(parseMainAddress('/main   '), { kind: 'empty', form: 'slash-main' });
  assert.equal(parseMainAddress('/mainline hello'), null);
  assert.equal(parseMainAddress('/side-parent hello'), null);
  assert.equal(parseMainAddress('/btw hello'), null);
});

test('@主对话 command requires a separator and non-empty body', () => {
  assert.deepEqual(parseMainAddress('@主对话 写个 hello'), { kind: 'valid', form: 'at-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('@主对话\n写个 hello'), { kind: 'valid', form: 'at-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('@主对话'), { kind: 'empty', form: 'at-main' });
  assert.deepEqual(parseMainAddress('@主对话   '), { kind: 'empty', form: 'at-main' });
  assert.equal(parseMainAddress('@主对话你好'), null);
});

test('Chinese recipient commands share one explicit notify grammar', () => {
  assert.deepEqual(parseMainAddress('通知主对话，写个 hello'), { kind: 'valid', form: 'notify-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('通知主对话,写个 hello'), { kind: 'valid', form: 'notify-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('通知主对话：写个 hello'), { kind: 'valid', form: 'notify-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('通知主对话:写个 hello'), { kind: 'valid', form: 'notify-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('通知主对话 写个 hello'), { kind: 'valid', form: 'notify-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('请通知主线程：写个 hello'), { kind: 'valid', form: 'notify-thread', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('请通知主线程:写个 hello'), { kind: 'valid', form: 'notify-thread', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('请通知主对话：写个 hello'), { kind: 'valid', form: 'notify-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('请你通知主会话，写个 hello'), { kind: 'valid', form: 'notify-session', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('你通知主对话 写个 hello'), { kind: 'valid', form: 'notify-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('那你通知主线程，现在写个 hello'), { kind: 'valid', form: 'notify-thread', body: '现在写个 hello' });
  assert.deepEqual(parseMainAddress('让主对话写个 hello'), { kind: 'valid', form: 'let-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('让主对话 写个 hello'), { kind: 'valid', form: 'let-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('让主对话，写个 hello'), { kind: 'valid', form: 'let-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('让主线程检查构建'), { kind: 'valid', form: 'let-thread', body: '检查构建' });
});

test('explicit notify accepts an unseparated action body without guessing verbs', () => {
  assert.deepEqual(parseMainAddress('通知主对话去做一下回归'), { kind: 'valid', form: 'notify-main', body: '去做一下回归' });
  assert.deepEqual(parseMainAddress('通知主对话执行回归'), { kind: 'valid', form: 'notify-main', body: '执行回归' });
  assert.deepEqual(parseMainAddress('通知主对话写个 hello'), { kind: 'valid', form: 'notify-main', body: '写个 hello' });
  assert.deepEqual(parseMainAddress('请通知主线程检查构建'), { kind: 'valid', form: 'notify-thread', body: '检查构建' });
  assert.deepEqual(parseMainAddress('通知主会话了解最新情况'), { kind: 'valid', form: 'notify-session', body: '了解最新情况' });
  assert.equal(parseMainAddress('通知主对话是什么意思'), null);
  assert.equal(parseMainAddress('通知主对话是什么意思？'), null);
  assert.equal(parseMainAddress('通知主对话了吗'), null);
  assert.equal(parseMainAddress('通知主对话了'), null);
  assert.equal(parseMainAddress('通知主对话框，写个 hello'), null);
  assert.equal(parseMainAddress('通知主对话'), null);
});

test('Chinese recipient commands reject empty bodies', () => {
  for (const raw of [
    '通知主对话，', '通知主对话，   ', '通知主对话：', '请通知主线程：', '那你通知主线程，',
    '你通知主会话:', '让主对话', '让主线程   ',
  ]) {
    const parsed = parseMainAddress(raw);
    assert.equal(parsed?.kind, 'empty', raw);
  }
});

test('ordinary mentions, negations, quotes, code and questions are never commands', () => {
  const rejected = [
    '',
    '   ',
    '主对话还在运行吗？',
    '你通知主对话了吗？',
    '我想让主对话写个 hello',
    '顺便通知主对话一下',
    '通知主对话了吗？',
    '通知主对话框，写个 hello',
    '通知主对话了',
    '你通知主对话了吗？',
    '可以通知主线程：写个 hello',
    '请通知主对话',
    '我想请你通知主对话：写个 hello',
    '那我通知主对话，写个 hello',
    '不要让主对话写',
    '不要通知主对话，写个 hello',
    '别让主对话写个 hello',
    '别通知主对话，写个 hello',
    '不让主对话写',
    '“让主对话写个 hello”',
    '"@主对话 写个 hello"',
    '「/main 写个 hello」',
    '`/main 写个 hello`',
    '```\n/main 写个 hello\n```',
    '    /main 写个 hello',
    '让主对话写个 hello 吗？',
    '让主对话写个 hello？',
    '让主对话写个 hello 好吗',
    '让主对话写个 hello 好不好',
    '让主对话写个 hello 能不能',
    '让主对话写个hello是什么意思',
    '让主线程来做这件事的风险有哪些',
    '让主对话写个 hello 有什么风险',
    '可以让主对话写个 hello',
    '请让主对话写个 hello',
    '我觉得应该让主对话写个 hello',
    '主对话，帮我写个 hello',
    '能不能让主对话写个 hello',
  ];
  for (const raw of rejected) assert.equal(parseMainAddress(raw), null, raw);
});

test('planMainForward routes only explicit no-attachment direct sends', () => {
  assert.equal(planMainForward('被主对话引用的一段话'), null);
  assert.deepEqual(planMainForward('/main'), { action: 'reject', code: 'empty', message: EMPTY_ADDRESS_ERROR });
  assert.deepEqual(planMainForward('/main 写个 hello', { attachments: 1 }), {
    action: 'reject', code: 'attachments', message: ATTACHMENT_BLOCKED_ERROR,
  });
  assert.deepEqual(planMainForward('/main 写个 hello', { attachments: 0, uploadPending: true }), {
    action: 'reject', code: 'attachments', message: ATTACHMENT_BLOCKED_ERROR,
  });
  assert.deepEqual(planMainForward('/main 写个 hello', { attachments: 0, uploadPending: false }), {
    action: 'forward', body: '写个 hello',
  });
  assert.deepEqual(planMainForward('让主对话写个 hello', { attachments: [] }), {
    action: 'forward', body: '写个 hello',
  });
});

test('composer address state shows destination only for explicit addressing', () => {
  const normal = composerAddressState('普通旁问');
  assert.equal(normal.addressed, false);
  assert.equal(normal.destination, null);
  assert.equal(normal.status, FOLLOW_MAIN_STATUS);
  assert.equal(normal.status, '跟随主对话 · 独立执行');
  assert.equal(normal.guide, MAIN_ADDRESS_GUIDE);
  assert.match(normal.guide, /\/main/);

  const addressed = composerAddressState('/main 写个 hello');
  assert.equal(addressed.addressed, true);
  assert.equal(addressed.ready, true);
  assert.equal(addressed.destination, '将发送给主对话');
  assert.equal(addressed.destination, MAIN_DESTINATION_LABEL);
  assert.equal(addressed.status, '将发送给主对话');

  const empty = composerAddressState('/main   ');
  assert.equal(empty.addressed, true);
  assert.equal(empty.ready, false);
  assert.equal(empty.empty, true);
  assert.equal(empty.destination, '将发送给主对话');
});

test('parent status is displayed as real Chinese status, never as a command completion claim', () => {
  assert.equal(parentStatusLabel('running'), '运行中');
  assert.equal(parentStatusLabel('waiting_user'), '等待你处理');
  assert.equal(parentStatusLabel('answered'), '已回答');
  assert.equal(parentStatusLabel('interrupted'), '已中断');
  assert.equal(parentStatusLabel('completed'), '已完成');
  assert.equal(parentStatusLabel('failed'), '失败');
  assert.equal(parentStatusLabel(null), '未知');
  assert.equal(parentStatusLabel('some_future_state'), '未知');
  assert.equal(formatParentStatus('running'), '主对话：运行中');
  assert.equal(formatParentStatus('answered'), '主对话：已回答');
  assert.doesNotMatch(formatParentStatus('answered'), /执行完成|指令完成/);
});

test('forward receipt states acceptance but not execution completion and carries a compact preview', () => {
  const receipt = formatForwardReceipt('写个 hello');
  assert.equal(receipt.text, FORWARD_RECEIPT_TEXT);
  assert.equal(receipt.text, '主对话已接收 · 等待执行结果');
  assert.equal(receipt.preview, '写个 hello');
  assert.doesNotMatch(receipt.text, /已完成|执行完成/);

  const long = formatForwardReceipt('第一行\n  第二行\t第三行 ' + '很长的内容'.repeat(20));
  assert.equal(long.preview.startsWith('第一行 第二行 第三行'), true);
  assert.ok(long.preview.endsWith('…'));
  assert.ok(Array.from(long.preview).length <= 49);

  assert.equal(previewForwardBody('短内容', 3), '短内容');
  assert.equal(previewForwardBody('abcdef', 3), 'abc…');
});

test('forward errors keep their message and mark unknown outcomes without retry', () => {
  assert.equal(forwardErrorMessage(new Error('主对话未就绪')), '主对话未就绪');
  assert.equal(forwardErrorMessage(null), '发送给主对话失败');
  const unknown = forwardErrorMessage({ code: 'unknown', message: '连接中断' });
  assert.match(unknown, /草稿已保留/);
  assert.match(unknown, /不要重复发送/);
  const outcomeUnknown = forwardErrorMessage({ code: 'outcome_unknown', message: '连接中断' });
  assert.match(outcomeUnknown, /草稿已保留/);
  assert.match(outcomeUnknown, /不要重复发送/);
  const outcomeUnknownBare = forwardErrorMessage({ code: 'outcome_unknown' });
  assert.match(outcomeUnknownBare, /草稿已保留/);
  assert.match(outcomeUnknownBare, /不要重复发送/);
});

test('draft clearing requires the same owner and an unedited draft', () => {
  const snapshot = {
    value: '/main 写个 hello',
    owner: { draftKey: 'side:1:2', sessionId: '2', sourceId: '1', workspaceId: null },
  };
  const same = {
    value: '/main 写个 hello',
    owner: { draftKey: 'side:1:2', sessionId: '2', sourceId: '1', workspaceId: null },
  };
  assert.equal(sameDraftOwner(snapshot.owner, same.owner), true);
  assert.equal(shouldClearForwardedDraft(same.value, snapshot.value), true);
  assert.equal(canClearAfterForward(snapshot, same), true);

  assert.equal(shouldClearForwardedDraft('/main 写个 hello 继续', snapshot.value), false);
  assert.equal(shouldClearForwardedDraft('/main 写个 hello ', snapshot.value), false);
  assert.equal(canClearAfterForward(snapshot, { ...same, value: '新的草稿' }), false);

  const otherSession = { ...same, owner: { ...same.owner, sessionId: '3' } };
  assert.equal(sameDraftOwner(snapshot.owner, otherSession.owner), false);
  assert.equal(canClearAfterForward(snapshot, otherSession), false);

  const otherSource = { ...same, owner: { ...same.owner, sourceId: '9' } };
  assert.equal(canClearAfterForward(snapshot, otherSource), false);

  const otherDraft = { ...same, owner: { ...same.owner, draftKey: 'side:1:3' } };
  assert.equal(canClearAfterForward(snapshot, otherDraft), false);

  const otherWorkspace = { ...same, owner: { ...same.owner, workspaceId: 'w' } };
  assert.equal(canClearAfterForward(snapshot, otherWorkspace), false);
});
