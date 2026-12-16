import {test} from 'node:test';
import assert from 'node:assert/strict';
import {
  connectionDetails, connectionProblem, connectionUsable, failureKindLabel, runtimeOf,
  startupRecoveryProblem, snapshotFailureRetryable,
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

test('only a bounded snapshot liveness timeout is retryable',()=>{
  assert.equal(snapshotFailureRetryable('outcome unknown: local runtime did not answer snapshot within 30000ms'),true);
  assert.equal(snapshotFailureRetryable('request timed out'),true);
  assert.equal(snapshotFailureRetryable('snapshot store unavailable'),false);
  assert.equal(snapshotFailureRetryable('runtime error: protocol mismatch'),false);
});
