import {test} from 'node:test';
import assert from 'node:assert/strict';
import { createLifecycleModule } from '../src/renderer-lifecycle.mjs';
import {
  connectionDetails, connectionProblem, connectionUsable, failureKindLabel, runtimeOf,
  startupRecoveryProblem, snapshotFailureRetryable, deliveryUncertainRetryable,
  deliveryProbeDelayMs, confirmUncertainDelivery, envelopeHasReceiptScope,
} from '../src/connection-state.mjs';

test('a connected bridge with no proven runtime is usable but not called ready',()=>{
  const frame={event:'connection',state:'connected',runtime:{state:'unverified'}};
  assert.equal(connectionUsable(frame),true);
  assert.equal(connectionProblem(frame),null);
  assert.equal(runtimeOf(frame).state,'unverified');
});

test('an incompatible runtime blocks work and offers a real retry',()=>{
  const frame={event:'connection',state:'connected',runtime:{
    state:'incompatible',
    failure:{kind:'protocol_incompatible',detail:'peer major 2',observed_protocol:{major:2}},
  }};
  assert.equal(connectionUsable(frame),false);
  const problem=connectionProblem(frame);
  assert.equal(problem.tone,'error');
  assert.equal(problem.retry,true);
  assert.match(problem.text,/不兼容/);
});

test('a reconnecting runtime blocks work without a terminal retry button',()=>{
  const frame={event:'connection',state:'connected',runtime:{state:'reconnecting',attempt:3,retry_in_ms:4000}};
  assert.equal(connectionUsable(frame),false);
  const problem=connectionProblem(frame);
  assert.equal(problem.tone,'warning');
  assert.equal(problem.retry,false);
  assert.match(problem.text,/第 3 次/);
});

test('a dead bridge child is not usable and does not claim a runtime',()=>{
  const frame={event:'connection',state:'reconnecting',runtime:{state:'unverified'}};
  assert.equal(connectionUsable(frame),false);
  const problem=connectionProblem(frame);
  assert.equal(problem.tone,'warning');
  assert.match(problem.text,/正在重连/);
});

test('a resync failure is terminal and never reads as ready',()=>{
  const frame={event:'connection',state:'connected',runtime:{state:'restore_failed',message:'snapshot refused'}};
  assert.equal(connectionUsable(frame),false);
  const problem=connectionProblem(frame);
  assert.equal(problem.tone,'error');
  assert.equal(problem.retry,true);
  assert.match(problem.text,/snapshot refused/);
});

test('details name the real facts and never include secrets',()=>{
  const frame={event:'connection',state:'connected',runtime:{
    state:'incompatible',
    version:'1.0.29',
    build:{version:'1.0.29',revision:'abcdef0123456789'},
    pid:4242,
    protocol:{major:1,minor:21},
    socket:'/tmp/rt.sock',
    failure:{
      kind:'protocol_incompatible',
      detail:'the peer speaks protocol major 2',
      expected_protocol:{major:1},
      observed_protocol:{major:2},
    },
  }};
  const rows=connectionDetails(frame,'v1.0.29');
  const text=rows.map(([label,value])=>`${label}=${value}`).join('\n');
  assert.match(text,/Runtime 版本=1\.0\.29/);
  assert.match(text,/Runtime PID=4242/);
  assert.match(text,/Runtime 路径=\/tmp\/rt\.sock/);
  assert.match(text,/失败原因=协议版本不兼容/);
  assert.doesNotMatch(text,/token|api[_-]?key|secret/i);
  assert.equal(failureKindLabel('startup_failed'),'Runtime 启动失败');
});

test('startup recovery failures and lost host tasks are surfaced, not silent',()=>{
  assert.equal(startupRecoveryProblem(null),null);
  assert.equal(startupRecoveryProblem({running:false,failures:[],recovered_tasks:0,unresolved_intents:0}),null);
  assert.equal(startupRecoveryProblem({running:true,failures:[],recovered_tasks:0,unresolved_intents:0}).text,'正在恢复后台任务…');
  const failed=startupRecoveryProblem({running:false,failures:[{stage:'execution_services',message:'host state directory refused'}],recovered_tasks:0,unresolved_intents:0});
  assert.equal(failed.tone,'error');
  assert.match(failed.text,/后台恢复失败/);
  assert.match(failed.text,/后台服务恢复/);
  assert.match(failed.text,/host state directory refused/);
  const lost=startupRecoveryProblem({running:false,failures:[],recovered_tasks:7,unresolved_intents:2});
  assert.equal(lost.tone,'warning');
  assert.match(lost.text,/7 个后台任务控制权丢失/);
  assert.match(lost.text,/2 个启动意图未决/);
});

test('only a bounded snapshot liveness timeout is retryable, by structured kind',()=>{
  assert.equal(snapshotFailureRetryable({kind:'outcome_unknown',message:'local runtime did not answer snapshot within 30000ms'}),true);
  assert.equal(snapshotFailureRetryable({kind:'outcome_unknown',message:'request timed out'}),true);
  assert.equal(snapshotFailureRetryable({kind:'rejected',message:'snapshot store unavailable'}),false);
  assert.equal(snapshotFailureRetryable({kind:'rejected',message:'outcome unknown: misleading prose'}),false);
  assert.equal(snapshotFailureRetryable('outcome unknown: local runtime did not answer snapshot within 30000ms'),false);
});

test('only an unknown outcome is confirmed by a same-command receipt probe',()=>{
  assert.equal(deliveryUncertainRetryable('outcome_unknown'),true);
  assert.equal(deliveryUncertainRetryable('transport'),true);
  assert.equal(deliveryUncertainRetryable('not_sent'),false);
  assert.equal(deliveryUncertainRetryable('unresolvable'),false);
  assert.equal(deliveryUncertainRetryable('rejected'),false);
  assert.equal(deliveryUncertainRetryable('conflict'),false);
  assert.equal(deliveryProbeDelayMs(0),500);
  assert.equal(deliveryProbeDelayMs(1),1000);
  assert.equal(deliveryProbeDelayMs(99),5000);
  assert.equal(deliveryProbeDelayMs(-3),500);
});

test('an uncertain delivery converges by probing the same envelope', async () => {
  const envelope = { command_id: 'cmd-1', session_id: 's1', command: { type: 'run_review', session_id: 's1' } };
  assert.equal(envelopeHasReceiptScope(envelope), true);
  assert.equal(envelopeHasReceiptScope({ command_id: 'c', session_id: 's1', command: { type: 'run_review', session_id: 's2' } }), false);
  assert.equal(envelopeHasReceiptScope({ command_id: 'c', command: { type: 'run_review' } }), false);
  const seen = [];
  const results = [
    { ok: false, error: { kind: 'outcome_unknown', message: 'still dispatching' } },
    { ok: true },
  ];
  let uncertain = true;
  const result = await confirmUncertainDelivery(envelope, {
    wait: async () => {},
    isUncertain: () => uncertain,
    deliver: async target => { seen.push(target); return results.shift(); },
  });
  assert.deepEqual(result, { ok: true });
  assert.equal(seen.length, 2);
  assert.equal(seen[0], envelope, 'the receipt probe must reuse the exact same envelope object/id');
  assert.equal(seen[1], envelope);
  assert.equal(seen[0].command_id, 'cmd-1');
});

test('a cleared gate is an honest unknown and never a confirmed success', async () => {
  const envelope = { command_id: 'cmd-2', session_id: 's1', command: { type: 'run_review', session_id: 's1' } };
  let calls = 0;
  const result = await confirmUncertainDelivery(envelope, {
    wait: async () => {},
    isUncertain: () => false,
    deliver: async () => { calls += 1; return { ok: true }; },
  });
  assert.equal(calls, 0, 'a gate cleared by a session switch must not probe another session');
  assert.equal(result.ok, false);
  assert.equal(result.error.kind, 'outcome_unknown');
});

test('a definite refusal ends probing; transient kinds stay unknown within the bound', async () => {
  const envelope = { command_id: 'cmd-3', session_id: 's1', command: { type: 'run_review', session_id: 's1' } };
  let calls = 0;
  const refused = await confirmUncertainDelivery(envelope, {
    wait: async () => {},
    isUncertain: () => true,
    deliver: async () => { calls += 1; return { ok: false, error: { kind: 'unresolvable', message: 'abandoned' } }; },
  });
  assert.equal(calls, 1);
  assert.equal(refused.error.kind, 'unresolvable');

  calls = 0;
  const kinds = ['not_sent', 'outcome_unknown', 'transport', 'outcome_unknown', 'outcome_unknown'];
  const remaining = await confirmUncertainDelivery(envelope, {
    wait: async () => {},
    isUncertain: () => true,
    deliver: async () => {
      calls += 1;
      return { ok: false, error: { kind: kinds.shift(), message: 'no answer' } };
    },
  });
  assert.equal(calls, 5, 'probing is bounded');
  assert.equal(remaining.ok, false);
  assert.equal(remaining.error.kind, 'outcome_unknown');
});

test('a rejected IPC probe with an uncertain kind stays unknown; a definite one throws', async () => {
  const envelope = { command_id: 'cmd-4', session_id: 's1', command: { type: 'run_review', session_id: 's1' } };
  let calls = 0;
  const unknown = await confirmUncertainDelivery(envelope, {
    wait: async () => {},
    isUncertain: () => true,
    attempts: 2,
    deliver: async () => { calls += 1; throw Object.assign(new Error('local runtime did not answer deliver within 30000ms'), { kind: 'outcome_unknown' }); },
  });
  assert.equal(calls, 2);
  assert.equal(unknown.ok, false);
  assert.equal(unknown.error.kind, 'outcome_unknown');
  await assert.rejects(
    confirmUncertainDelivery(envelope, {
      wait: async () => {},
      isUncertain: () => true,
      deliver: async () => { throw Object.assign(new Error('local runtime did not answer deliver within 30000ms'), { kind: 'rejected' }); },
    }),
    /did not answer deliver/,
  );
  await assert.rejects(
    confirmUncertainDelivery(envelope, {
      wait: async () => {},
      isUncertain: () => true,
      deliver: async () => { throw new Error('main process rejected the envelope'); },
    }),
    /rejected the envelope/,
  );
});

test('a lost history response never freezes tabs or replaces an unresolved write', async () => {
  const write = { command_id: 'pending', session_id: 's', command: { type: 'submit_message', session_id: 's' } };
  for (const uncertain of [null, write]) {
    const deps = {
      current: { session: { id: 's' } }, uncertain,
      api: { deliver: async () => ({ ok: false, error: { kind: 'outcome_unknown', message: 'bridge lost' } }) },
      renderInteractions() {},
    };
    const { deliver } = createLifecycleModule(deps);
    await assert.rejects(deliver({ type: 'query_session_history', session_id: 's', query_id: 'q' }), /bridge lost/);
    assert.equal(deps.uncertain, uncertain);
  }
});
