import test from 'node:test';
import assert from 'node:assert/strict';
import {
  availabilityLabel, describeActionResult, localizeRuntimeError, parseStatusLabel, parseStatusNotice,
  visionUnavailableCopy, visualErrorCopy,
} from '../src/mindspace/errors.mjs';

test('availability codes produce friendly Chinese labels without leaking raw codes', () => {
  assert.equal(availabilityLabel('external_permission_denied'), '无法访问（权限不足）');
  assert.equal(availabilityLabel('permission_denied'), '无法访问（权限不足）');
  assert.equal(availabilityLabel('external_missing'), '已移动或不可用');
  assert.equal(availabilityLabel('external_changed'), '内容已变化');
  assert.equal(availabilityLabel('unreadable'), '无法读取');
  assert.equal(availabilityLabel('verified'), '可用');
  assert.equal(availabilityLabel('future_state'), '状态未知');
});

test('structured availability wins over raw English diagnostics', () => {
  const raw = 'cannot parse asset: external file is unavailable: source file cannot be opened: Permission denied (os error 13)';
  const denied = localizeRuntimeError({ availability: 'external_permission_denied', message: raw }, { context: 'asset' });
  assert.equal(denied.message, '无法访问该资料（权限不足）');
  assert.equal(denied.detail, raw);
  assert.ok(!denied.message.includes('Permission denied'));
  assert.ok(!denied.message.includes('不存在'));
  const missing = localizeRuntimeError({ availability: 'external_missing', message: raw }, { context: 'asset' });
  assert.equal(missing.message, '原始文件已移动或不可用');
  assert.ok(!missing.message.includes('权限'));
  const changed = localizeRuntimeError({ availability: 'external_changed', message: 'hash mismatch raw' }, { context: 'asset' });
  assert.equal(changed.message, '原件内容与记录不一致');
});

test('unstructured English diagnostics stay out of primary copy and become technical detail', () => {
  const raw = 'Permission denied (os error 13)';
  const asset = localizeRuntimeError(raw, { context: 'asset' });
  assert.equal(asset.message, '无法读取该资料');
  assert.equal(asset.detail, raw);
  assert.ok(!asset.message.includes('Permission'));
  // Without a structured permission code it must not be invented as missing.
  assert.ok(!asset.message.includes('不存在'));
  const generic = localizeRuntimeError('raw runtime failure text', { context: 'query' });
  assert.equal(generic.message, '暂时无法读取数据');
  assert.equal(generic.detail, 'raw runtime failure text');
  assert.ok(!generic.message.includes('raw runtime'));
});

test('bridge kinds distinguish unknown outcome, unsent request and closing app', () => {
  const unknown = localizeRuntimeError({ kind: 'outcome_unknown', message: 'Runtime request timed out; delivery may have occurred.' }, { context: 'action' });
  assert.match(unknown.message, /结果尚未确认/);
  assert.match(unknown.message, /不会自动重放/);
  assert.match(unknown.detail, /timed out/);
  const notSent = localizeRuntimeError({ kind: 'not_sent', message: 'Runtime bridge is reconnecting; the request was not sent' }, { context: 'action' });
  assert.match(notSent.message, /连接已中断，操作未发送/);
  assert.ok(!notSent.message.includes('尚未确认'));
  const closed = localizeRuntimeError({ kind: 'closed' }, { context: 'action' });
  assert.match(closed.message, /应用正在关闭/);
  const reconnect = localizeRuntimeError({ kind: 'disconnected' }, { context: 'connection' });
  assert.match(reconnect.message, /连接已中断，正在重新连接/);
});

test('visual error codes map to user copy and preserve unknown results', () => {
  assert.equal(localizeRuntimeError({ error_code: 'MODEL_NOT_CONFIGURED', message: 'no model selected' }, { context: 'vision' }).message, '当前没有可用的视觉模型');
  assert.equal(localizeRuntimeError({ error_code: 'VISUAL_ASSET_UNAVAILABLE', message: 'gone' }, { context: 'vision' }).message, '原始文件已移动或不可用');
  assert.equal(visualErrorCopy('VISUAL_PROVIDER_REJECTED', 'provider rejected the request').message, '视觉服务拒绝了请求');
  const unknown = visualErrorCopy('VISUAL_REMOTE_RESULT_UNKNOWN', 'remote state unknown');
  assert.match(unknown.message, /尚未确认/);
  assert.ok(!unknown.message.includes('失败'));
  assert.ok(!unknown.message.includes('成功'));
  const fallback = visualErrorCopy('SOME_NEW_CODE', 'raw provider payload');
  assert.equal(fallback.message, '视觉解析未完成');
  assert.equal(fallback.detail, 'SOME_NEW_CODE · raw provider payload');
});

test('vision availability copy uses structured codes and never echoes raw English', () => {
  const raw = 'No configured provider/model route supports image input (vision). Configure a vision-capable model or check the route protocol.';
  const none = visionUnavailableCopy({ code: 'NO_VISION_MODEL_CONFIGURED', reason: raw });
  assert.match(none.message, /当前没有可用的视觉模型/);
  assert.ok(!none.message.includes('No configured'));
  assert.equal(none.detail, raw);
  const wrongDefault = visionUnavailableCopy({ code: 'DEFAULT_MODEL_NOT_VISION' });
  assert.match(wrongDefault.message, /当前默认模型不支持图片输入/);
  const unknown = visionUnavailableCopy({ reason: raw });
  assert.match(unknown.message, /当前无法使用 OCR 或视觉理解/);
  assert.ok(!unknown.message.includes('Configure'));
  assert.equal(unknown.detail, raw);
});

test('action results use canonical Chinese copy by structured status and keep raw detail', () => {
  const saved = describeActionResult('保存笔记', { ok: true, status: 'applied', message: 'Note saved. Applied.' });
  assert.equal(saved.tone, 'success');
  assert.equal(saved.message, '保存笔记已完成');
  assert.equal(saved.detail, 'Note saved. Applied.');
  const unchanged = describeActionResult('保存笔记', { ok: true, status: 'unchanged', message: 'No change.' });
  assert.equal(unchanged.message, '保存笔记：内容未变化');
  const conflict = describeActionResult('提交提案', { ok: false, status: 'conflicted', message: 'Target changed', reason: 'base hash mismatch' });
  assert.equal(conflict.tone, 'warning');
  assert.match(conflict.message, /未覆盖任何一方/);
  assert.match(conflict.detail, /base hash mismatch/);
  const providerMissing = describeActionResult('OCR 文字提取', { ok: false, status: 'failed', error_code: 'MODEL_NOT_CONFIGURED', message: 'no model selected' });
  assert.match(providerMissing.message, /当前没有可用的视觉模型/);
  assert.ok(!providerMissing.message.includes('no model'));
  const plainFailure = describeActionResult('提交提案', { ok: false, status: 'failed', message: 'unexpected internal failure' });
  assert.equal(plainFailure.message, '提交提案未完成。');
  assert.ok(!plainFailure.message.includes('技术信息'));
  assert.equal(plainFailure.detail, 'unexpected internal failure');
  assert.ok(!plainFailure.message.includes('unexpected'));
});
test('asset parse status labels and notices hide raw runtime parse strings', () => {
  assert.equal(parseStatusLabel('text_unavailable'), '无文本层');
  assert.equal(parseStatusLabel('failed'), '解析失败');
  assert.equal(parseStatusLabel('parsed'), '已解析');
  assert.equal(parseStatusLabel('future_status'), '状态未知');
  assert.ok(!parseStatusLabel('future_status').includes('future'));
  const scan = parseStatusNotice({ parse_status: 'text_unavailable', parse_error: 'no extractable text', available: true });
  assert.match(scan.message, /没有可提取的文本层/);
  assert.match(scan.message, /OCR/);
  assert.ok(!scan.message.includes('no extractable'));
  assert.equal(scan.detail, 'no extractable text');
  const corrupt = parseStatusNotice({ parse_status: 'failed', parse_error: 'PDF is corrupt or unreadable: xref', available: true });
  assert.equal(corrupt.message, '资料未能完成解析，可尝试重新解析。');
  assert.equal(corrupt.detail, 'PDF is corrupt or unreadable: xref');
  assert.ok(!corrupt.message.includes('corrupt'));
  const denied = parseStatusNotice({ parse_status: 'failed', parse_error: 'raw permission denied', available: false, availability: 'external_permission_denied' });
  assert.equal(denied.message, '无法访问该资料（权限不足）');
  assert.match(denied.detail, /raw permission denied/);
});
test('missing or unknown structured action uses the generic failure copy without guessing', () => {
  const missing = describeActionResult('保存笔记', { ok: false, status: 'failed', error_code: 'PERMISSION_DENIED', message: 'Permission denied' });
  assert.match(missing.message, /没有访问权限/);
  assert.match(missing.message, /未改动任何文件/);
  assert.ok(!missing.message.includes('当前修改仍保留'));
  const unknown = describeActionResult('删除文件夹', { ok: false, status: 'failed', action: 'future_action', message: 'raw failure' });
  assert.equal(unknown.message, '删除文件夹未完成。');
  const conflict = describeActionResult('保存笔记', { ok: false, status: 'conflicted', action: 'future_action', message: 'changed' });
  assert.match(conflict.message, /未覆盖任何一方/);
  assert.ok(!conflict.message.includes('草稿'));
});
