import assert from 'node:assert/strict';
import test from 'node:test';
import { cacheHitReading, contextComposition, streamedOutputRate, telemetryProjection, turnUsageSummary } from '../src/telemetry.mjs';

const sessionUsage = {
  requests: 3, unmeasured_requests: 0, input_tokens: 2000, output_tokens: 200,
  cached_input_tokens: 800, reasoning_tokens: 100, cost_usd_micros: 4200, priced_requests: 3,
};
const execution_task = { goal_id: 'current-goal' };
const budget = {
  scope: 'current-goal', model_tokens: 1600, estimated_model_tokens: 600,
  cost_usd_micros: 2500, cost_known: false, level: 'warning',
};

test('cache only shows measured hits and qualifies an aggregate of unknown coverage', () => {
  assert.equal(cacheHitReading({ input_tokens: 1000, cached_input_tokens: 0, requests: 1 }), null);
  assert.equal(cacheHitReading({ input_tokens: 1000, requests: 1 }), null);
  assert.equal(cacheHitReading({ input_tokens: 1000, cached_input_tokens: 900, requests: 1 }), '90%');
  assert.equal(cacheHitReading({ input_tokens: 1000, cached_input_tokens: 900, requests: 2 }), '≥90%');
});

test('output rate needs separately observed chunks and a reported output count', () => {
  const timing = { first: 1500, last: 2100 };
  assert.equal(streamedOutputRate(timing, 55, 2500), 55);
  assert.equal(streamedOutputRate(timing, null, 2500), null);
  assert.equal(streamedOutputRate({ first: 1400, last: 1401 }, 55, 2500), null);
  assert.equal(streamedOutputRate(null, 55, 2500), null);
});

test('context composition counts Runtime top-level slices once and preserves other input', () => {
  assert.deepEqual(contextComposition({ categories: [
    { name: 'messages', tokens: 90, children: [{ name: 'user', tokens: 90 }] },
    { name: 'system', tokens: 12 },
    { name: 'other', tokens: 5 },
    { name: 'tool_definitions', tokens: 20 },
  ] }).map(({name, tokens}) => [name, tokens]), [
    ['system', 12], ['tool_definitions', 20], ['messages', 90], ['other', 5],
  ]);
  assert.deepEqual(contextComposition({ categories: [{ name: 'system', tokens: 0 }] }), []);
  assert.deepEqual(contextComposition(null), []);
});

test('Chat uses the durable session total without counting cache and reasoning twice', () => {
  const actual = telemetryProjection({ session: { collaboration: 'chat', execution_task }, sessionUsage, budget });
  assert.equal(actual.goal, null);
  assert.deepEqual(actual.session, { tokens: '2,200', short: '会话 2.2K Token', cost: '估算费用 $0.0042' });
});

test('partial reports disclose their limits and unknown reports do not display fabricated zeroes', () => {
  const session = { collaboration: 'chat' };
  const missing = telemetryProjection({session}).session;
  const unmeasured = { requests: 2, unmeasured_requests: 2, input_tokens: 0, output_tokens: 0, priced_requests: 0 };
  assert.deepEqual(telemetryProjection({session, sessionUsage: unmeasured}).session, missing);
  assert.equal(missing.tokens, '未提供');
  assert.equal(missing.cost, '费用未知');
  const partial = telemetryProjection({session, sessionUsage: {...sessionUsage, unmeasured_requests: 1, priced_requests: 1}}).session;
  assert.equal(partial.tokens, '2,200（仅已上报）');
  assert.equal(partial.cost, '已计价部分估算 $0.0042');
});

test('Goal shows only its own budget and keeps the Session total independently accessible', () => {
  const session = { collaboration: 'goal', execution_task };
  const matched = telemetryProjection({session, sessionUsage, budget});
  assert.equal(matched.session.tokens, '2,200');
  assert.equal(matched.goal.tokens, '1,600（含估算 600）');
  assert.equal(matched.goal.cost, '已计价部分估算 $0.0025');
  assert.equal(matched.goal.warning, true);
  const exhausted = telemetryProjection({session, budget: {...budget, level: 'exhausted'}});
  assert.equal(exhausted.goal.warning, false, 'the hard stop is a Runtime state, not a second telemetry warning');

  const oldBudget = telemetryProjection({session, sessionUsage, budget: {...budget, scope: 'other-epoch'}});
  assert.equal(oldBudget.goal.budget, null);
  assert.equal(oldBudget.goal.cost, '费用未知');
  assert.equal(oldBudget.goal.short, '目标用量待提供');
  assert.equal(oldBudget.goal.warning, false);
  assert.equal(oldBudget.session.tokens, '2,200');
});

test('turn totals, detail and session summary distinguish absent, partial and measured zero', () => {
  const usage = { requests: 2, input_tokens: 0, output_tokens: 0, unmeasured_requests: 2 };
  const absent = turnUsageSummary(usage);
  assert.equal(absent.label, '本轮用量待提供');
  assert.deepEqual(absent.rows, [['输入', '未报告'], ['输出', '未报告'], ['缓存读', '未报告'], ['未报告用量的请求', '2']]);
  const partial = turnUsageSummary({ ...usage, unmeasured_requests: 1, input_tokens: 23 });
  assert.equal(partial.label, '用量 23 tok（部分）');
  assert.deepEqual(partial.rows[0], ['输入', '23']);
  assert.deepEqual(partial.rows[1], ['输出', '0']);
  assert.equal(turnUsageSummary({ ...usage, unmeasured_requests: 0 }).label, '用量 0 tok');
});
