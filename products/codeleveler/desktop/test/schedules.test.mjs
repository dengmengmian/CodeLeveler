// Presentation contract for scheduled automation in the Desktop surface.
// State words come from structured runtime fields only; text is never parsed.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  scheduleState,
  runState,
  triggerLabel,
  filterLabel,
  wakeupLabel,
  formatDateTime,
  formatCost,
  runUsage,
  actionSummary,
  attentionLabel,
  modeLabel,
  policyLabel,
  overlapLabel,
  misfireLabel,
  doctorCheckLabel,
  severityLabel,
  wakeupLine,
  scheduleBadges,
  scheduleSummary,
  matchesScheduleFilter,
  scheduleListMeta,
  actionBody,
  boundedPreview,
  notificationDeliveryLabel,
  notificationPermissionLabel,
  notificationResultText,
  isEmail,
  actionKindLabel,
} from '../src/schedules.mjs';


function view(over = {}) {
  return {
    id: 'a',
    name: 'job',
    description: '',
    action_kind: 'shell',
    action: { kind: 'shell', command: 'echo' },
    workspace: '/w',
    trigger: { kind: 'daily', time: '09:00', timezone: 'Asia/Shanghai' },
    trigger_text: 'Every day at 09:00',
    timezone: 'Asia/Shanghai',
    enabled: true,
    running: false,
    run_state: null,
    next_run_at: null,
    last_run: null,
    needs_attention: false,
    attention_reason: null,
    session_policy: 'continue',
    overlap: 'skip-if-running',
    mode: 'assisted',
    model: null,
    timeout_secs: 600,
    misfire: 'skip',
    misfire_grace_secs: 0,
    session_id: null,
    grant: {
      granted: true,
      external_side_effects: false,
      granted_at: null,
      requires_regrant: false,
    },
    created_at: 't',
    revision: 'r',
    ...over,
  };
}

function status(wakeup = {}) {
  return {
    definitions: 1,
    enabled: 1,
    paused: 0,
    running: 0,
    overdue_pending: 0,
    next_occurrence: null,
    wakeup: {
      backend: 'launchd',
      label: 'com.leveler.schedule',
      supported: true,
      registered: false,
      loaded: false,
      interval_secs: 60,
      ...wakeup,
    },
  };
}

test('a live run outranks every earlier result', () => {
  assert.equal(scheduleState(view({ running: true, run_state: 'failed' })).label, '正在执行');
  assert.equal(scheduleState(view({ running: true, enabled: false })).label, '正在执行');
});

test('a paused schedule never reads as merely scheduled', () => {
  assert.equal(scheduleState(view({ enabled: false, run_state: 'succeeded' })).label, '已暂停');
});

test('waiting for authorization is not running and unknown is not failed', () => {
  assert.equal(scheduleState(view({ run_state: 'waiting_approval' })).label, '需要授权');
  assert.equal(runState('waiting_approval').label, '需要授权');
  assert.equal(scheduleState(view({ run_state: 'unknown' })).label, '结果未确认');
  assert.equal(runState('unknown').label, '结果未确认');
  assert.notEqual(runState('unknown').tone, 'danger');
});

test('a missing grant needs attention under every permission profile', () => {
  const grant = {
    granted: false,
    external_side_effects: false,
    granted_at: null,
    requires_regrant: true,
  };
  for (const mode of ['assisted', 'full_access']) {
    assert.equal(scheduleState(view({ mode, run_state: 'succeeded', grant })).label, '需要授权');
  }
});

test('submitted is not done', () => {
  assert.equal(runState('submitted').label, '已提交');
});

test('triggers are described from the structured rule including the zone', () => {
  assert.equal(triggerLabel({ kind: 'daily', time: '09:00', timezone: 'Asia/Shanghai' }), '每天 09:00 (Asia/Shanghai)');
  assert.equal(triggerLabel({ kind: 'every', every_secs: 7200 }), '每隔 2 小时');
  assert.equal(triggerLabel({ kind: 'every', every_secs: 90 }), '每隔 90 秒');
  assert.equal(triggerLabel({ kind: 'weekly', time: '08:30', weekdays: 'mon,wed', timezone: null }), '每周 一、三 08:30');
  assert.equal(triggerLabel({ kind: 'weekly', time: '10:00', weekdays: 'mon', timezone: 'Asia/Shanghai' }), '每周 一 10:00 (Asia/Shanghai)');
  assert.equal(triggerLabel({ kind: 'weekly', time: '09:00', weekdays: 'mon-fri', timezone: null }), '每周 一至五 09:00');
  assert.equal(triggerLabel({ kind: 'cron', expression: '0 9 * * mon-fri', timezone: 'UTC' }), 'Cron 0 9 * * mon-fri (UTC)');
});

test('filters use the product vocabulary', () => {
  assert.equal(filterLabel('all'), '全部');
  assert.equal(filterLabel('needs_attention'), '需要处理');
  assert.equal(filterLabel('recent_failure'), '最近失败');
});

test('the wakeup chip only says registered when the runtime observed it', () => {
  assert.equal(wakeupLabel(null).label, '后台唤醒状态未知');
  assert.deepEqual(wakeupLabel(status({ supported: false, backend: 'unsupported' })), {
    label: '本平台不支持系统唤醒',
    tone: 'muted',
    actionable: false,
    enabled: false,
  });
  assert.equal(wakeupLabel(status()).label, '后台唤醒未启用');
  assert.equal(wakeupLabel(status()).tone, 'warn');
  assert.equal(wakeupLabel(status({ registered: true })).label, '系统唤醒已注册 · 每分钟检查一次');
  assert.equal(wakeupLabel(status({ registered: true })).enabled, true);
});

test('usage stays missing instead of being padded with zeros', () => {
  assert.equal(runUsage({ usage: null }), '—');
  assert.equal(
    runUsage({
      usage: {
        requests: 3,
        input_tokens: 1200,
        output_tokens: 340,
        cached_input_tokens: 0,
        reasoning_tokens: 0,
        cost_usd_micros: 12345,
        rows_without_cost: 1,
      },
    }),
    '3 次请求 · 1,200 in / 340 out · $0.0123 · 1 条未计价',
  );
  assert.equal(formatCost(0), '$0');
});

test('date formatting never invents a value for a missing timestamp', () => {
  assert.equal(formatDateTime(null), '—');
  assert.equal(formatDateTime(''), '—');
});

test('the action summary names the action kind without inferring it', () => {
  assert.equal(actionSummary({ kind: 'agent', goal: 'write the report' }), 'Agent · write the report');
  assert.equal(actionSummary({ kind: 'shell', command: 'echo hi' }), '命令 · echo hi');
  assert.equal(actionSummary({ kind: 'native', action: 'open-url', input: '' }), '原生操作 · open-url');
  assert.equal(actionSummary(null), '—');
});

test('attention wording is chosen from structured state, not runtime prose', () => {
  const grant = {
    granted: false,
    external_side_effects: false,
    granted_at: null,
    requires_regrant: true,
  };
  assert.equal(attentionLabel(view({ grant })), '无人值守执行尚未授权；下次运行前需要授权。');
  assert.equal(attentionLabel(view({ run_state: 'waiting_approval' })), '上次运行停在等待授权。');
  assert.equal(attentionLabel(view({ run_state: 'unknown' })), '上次运行结果无法确认。');
  assert.equal(attentionLabel(view({ run_state: 'failed' })), '上次运行失败。');
  assert.equal(attentionLabel(view({ run_state: 'succeeded' })), null);
});

test('wakeup registration and a missing grant stay independent', () => {
  const missing = {
    granted: false,
    external_side_effects: false,
    granted_at: null,
    requires_regrant: true,
  };
  const item = view({ grant: missing, run_state: 'blocked' });
  assert.deepEqual(scheduleBadges(item).map(badge => badge.label), ['需要授权', '已启用']);
  assert.equal(wakeupLine(status({ registered: true, interval_secs: 55 })).text, '系统唤醒已注册 · 每 55 秒检查一次');
  assert.equal(scheduleBadges(item).some(badge => badge.label.includes('唤醒')), false);
  assert.equal(wakeupLine(status()).text, '后台唤醒未启用 · 应用退出后可能无法按计划运行');
  assert.equal(wakeupLine(status({ registered: true, interval_secs: 60 })).text, '系统唤醒已注册 · 每分钟检查一次');
});

test('badges keep enabled and paused distinct from the latest outcome', () => {
  assert.deepEqual(scheduleBadges(view()).map(badge => badge.label), ['已启用']);
  assert.deepEqual(scheduleBadges(view()).map(badge => badge.code), ['enabled']);
  assert.deepEqual(scheduleBadges(view({ enabled: false, run_state: 'succeeded' })).map(badge => badge.label), ['已暂停']);
  assert.deepEqual(scheduleBadges(view({ running: true, run_state: 'failed' })).map(badge => badge.code), ['running', 'enabled']);
  assert.deepEqual(scheduleBadges(view({ run_state: 'failed' })).map(badge => badge.label), ['失败', '已启用']);
  assert.deepEqual(scheduleBadges(view({ run_state: 'failed' })).map(badge => badge.code), ['failed', 'enabled']);
  assert.deepEqual(
    scheduleBadges(view({
      enabled: false,
      grant: { granted: false, external_side_effects: false, granted_at: null, requires_regrant: true },
    })).map(badge => badge.label),
    ['已暂停', '需要授权'],
  );
});

test('the summary hides an empty board and skips a zero attention count', () => {
  assert.equal(scheduleSummary({ definitions: 0, enabled: 0, paused: 0, running: 0, overdue_pending: 0 }, []), null);
  assert.equal(
    scheduleSummary({ definitions: 2, enabled: 2 }, [view(), view()]),
    '共 2 个任务 · 2 个已启用',
  );
  assert.equal(
    scheduleSummary({ definitions: 3, enabled: 2 }, [
      view({ needs_attention: true }),
      view({ needs_attention: false }),
      view({ needs_attention: false }),
    ]),
    '共 3 个任务 · 2 个已启用 · 1 个需要处理',
  );
  assert.equal(
    scheduleSummary({ definitions: 3, enabled: 2 }, [view({ needs_attention: true })]),
    '共 3 个任务 · 2 个已启用 · 1 个需要处理',
  );
});

test('filters follow the runtime flags and do not re-read the grant prose', () => {
  const quiet = view();
  const attention = view({ needs_attention: true, run_state: 'blocked' });
  assert.equal(matchesScheduleFilter('all', quiet), true);
  assert.equal(matchesScheduleFilter('enabled', quiet), true);
  assert.equal(matchesScheduleFilter('paused', view({ enabled: false })), true);
  assert.equal(matchesScheduleFilter('running', view({ running: true })), true);
  assert.equal(matchesScheduleFilter('needs_attention', attention), true);
  assert.equal(matchesScheduleFilter('needs_attention', view({
    needs_attention: false,
    grant: { granted: false, external_side_effects: false, granted_at: null, requires_regrant: true },
  })), false);
  assert.equal(matchesScheduleFilter('recent_failure', view({ run_state: 'failed' })), true);
  assert.equal(matchesScheduleFilter('recent_failure', view({ run_state: 'blocked' })), true);
  assert.equal(matchesScheduleFilter('recent_failure', view({ run_state: 'waiting_approval' })), false);
  assert.equal(matchesScheduleFilter('recent_failure', view({ run_state: 'succeeded' })), false);
});

test('the compact list line does not repeat the action body', () => {
  const command = 'echo secret-command-body';
  const line = scheduleListMeta(view({
    action: { kind: 'shell', command },
    trigger: { kind: 'once', at: '2026-11-29T04:19:20.000Z' },
    next_run_at: null,
    run_state: 'blocked',
  }));
  assert.match(line, /^一次 · /);
  assert.match(line, /命令/);
  assert.match(line, /上次受阻/);
  assert.equal(line.includes(command), false);
  assert.equal(actionBody({ kind: 'shell', command }), command);
  assert.equal(boundedPreview(command, 8).truncated, true);
  assert.equal(boundedPreview('short', 8).truncated, false);
});

test('editor vocabulary is static and never echoes wire codes', () => {
  assert.equal(modeLabel('full_access'), '完全访问');
  assert.equal(modeLabel('assisted'), '替我审批');
  assert.equal(modeLabel('request_approval'), '请求批准');
  assert.equal(policyLabel('continue'), '继续同一会话');
  assert.equal(policyLabel('fresh'), '每次新会话');
  assert.equal(overlapLabel('skip-if-running'), '跳过重叠运行');
  assert.equal(overlapLabel('queue-one'), '排队一次');
  assert.equal(overlapLabel('allow-concurrent'), '允许并发');
  assert.equal(misfireLabel('skip'), '跳过');
  assert.equal(misfireLabel('run-once'), '补跑一次');
});

test('doctor rows speak product language and keep unknown checks visible', () => {
  assert.equal(doctorCheckLabel('executable_exists'), '可执行文件存在');
  assert.equal(doctorCheckLabel('last_wake'), '最近系统唤醒');
  assert.equal(doctorCheckLabel('last_os_wake'), '最近系统唤醒');
  assert.equal(doctorCheckLabel('future_check'), 'future_check');
  assert.equal(severityLabel('ok'), '正常');
  assert.equal(severityLabel('warn'), '注意');
  assert.equal(severityLabel('fail'), '失败');
  assert.equal(severityLabel('info'), 'info');
});

function reminder(over = {}) {
  return view({
    action_kind: 'notify',
    action: { kind: 'notify', title: '喝水', body: '该喝水了' },
    grant: {
      granted: false,
      external_side_effects: false,
      granted_at: null,
      requires_regrant: false,
      required: false,
    },
    notification: {
      channel: 'system',
      permission: 'authorized',
      delivery: 'os_scheduled',
      accepted: true,
      detail: 'scheduled with the system',
    },
    ...over,
  });
}

test('a system reminder is not an unattended shell task', () => {
  assert.equal(scheduleState(reminder()).label, '已安排');
  assert.deepEqual(scheduleBadges(reminder()).map(badge => badge.label), ['已安排']);
  assert.equal(scheduleBadges(reminder()).some(badge => badge.label === '需要授权'), false);
  assert.equal(attentionLabel(reminder()), null);
  assert.equal(actionSummary(reminder().action), '系统通知 · 喝水 — 该喝水了');
  assert.match(scheduleListMeta(reminder()), /系统通知/);
  assert.equal(scheduleListMeta(reminder()).includes('该喝水了'), false);
});

test('a reminder the system has not accepted is not shown as enabled-and-done', () => {
  const waiting = reminder({
    notification: {
      channel: 'system',
      permission: 'authorized',
      delivery: 'unavailable',
      accepted: false,
      detail: 'the system registers this reminder within 15 minutes of its time',
    },
  });
  assert.equal(scheduleState(waiting).label, '尚未登记');
  assert.equal(attentionLabel(waiting), 'the system registers this reminder within 15 minutes of its time');
  const denied = reminder({
    notification: { channel: 'system', permission: 'denied', delivery: 'unavailable', accepted: false },
  });
  assert.equal(scheduleState(denied).label, '通知已关闭');
  assert.match(attentionLabel(denied), /系统设置/);
});

test('an OS-scheduled reminder does not read as depending on the wakeup poll', () => {
  const line = wakeupLine(status({ registered: true, interval_secs: 55 }), [reminder()]);
  assert.match(line.text, /每 55 秒检查一次/);
  assert.match(line.text, /通知中心到点投递/);
  assert.equal(
    wakeupLine(status({ registered: true, interval_secs: 55 }), [view(), reminder()]).text.includes('通知中心'),
    false,
  );
});

test('a test notification reports submission, not that a person saw it', () => {
  const text = notificationResultText({
    accepted: true,
    permission: 'authorized',
    delivery: 'submitted',
    detail: 'submitted to the system',
  });
  assert.equal(notificationPermissionLabel('authorized'), '已允许');
  assert.match(notificationDeliveryLabel('submitted'), /是否显示未知/);
  assert.match(text, /已提交给系统/);
  assert.equal(text.includes('已阅读'), false);
  assert.equal(text.includes('已看到'), false);
});


test('an email schedule is typed, shows its frozen message and asks for a sender', () => {
  const email = view({
    action_kind: 'email',
    action: {
      kind: 'email',
      from: '',
      provider: 'macos.mail',
      to: 'my@dengmengmian.com',
      subject: 'CodeLeveler 定时邮件验收',
      body: '你好',
    },
    email: {
      from: '',
      provider: 'macos.mail',
      to: 'my@dengmengmian.com',
      subject: 'CodeLeveler 定时邮件验收',
      body: '你好',
      needs_account: true,
    },
    grant: { granted: false, required: true, requires_regrant: true },
  });
  assert.equal(isEmail(email), true);
  assert.equal(actionKindLabel(email.action), '定时邮件');
  assert.match(actionSummary(email.action), /定时邮件 · my@dengmengmian\.com/);
  assert.match(actionBody(email.action), /收件人：my@dengmengmian\.com/);
  assert.deepEqual(scheduleState(email), { label: '需要选择账号', tone: 'warn' });
  assert.match(attentionLabel(email), /发件账号/);
  assert.equal(scheduleBadges(email)[0].label, '需要选择账号');
  assert.equal(scheduleListMeta(email).includes('定时邮件'), true);
});

test('a sendable email with a grant is a normal enabled schedule', () => {
  const email = view({
    action_kind: 'email',
    action: {
      kind: 'email',
      from: 'me@example.com',
      provider: 'macos.mail',
      to: 'my@dengmengmian.com',
      subject: '',
      body: '你好',
    },
    email: {
      from: 'me@example.com',
      provider: 'macos.mail',
      to: 'my@dengmengmian.com',
      subject: '',
      body: '你好',
      needs_account: false,
    },
    grant: { granted: true, required: true, requires_regrant: false },
  });
  assert.equal(scheduleState(email).label, '已计划');
  assert.equal(attentionLabel(email), null);
  assert.match(actionSummary(email.action), /无主题/);
});

test('Bot rules keep their authority, with one row per linked schedule and an explicit owner filter', async () => {
  const { automationRows } = await import('../src/schedules.mjs');
  const ordinary = { id: 'normal', action: { kind:'notify' } };
  const linked = { id: 'schedule', action: { kind:'bot', bot_id:'a', automation_id:'rule' } };
  const rules = [
    { bot_id:'a', id:'rule', enabled:true },
    { bot_id:'a', id:'event', enabled:true, state:'needs_grant' },
    { bot_id:'b', id:'other', enabled:false },
  ];
  const list = (owner, filter='all') => automationRows([ordinary,linked], rules, owner, filter);
  assert.deepEqual(list('all').map(r=>r.id), ['normal','schedule','event','other']);
  assert.deepEqual(list('ordinary'), [ordinary]);
  assert.deepEqual(list('bots').map(r=>r.id), ['schedule','event','other']);
  assert.deepEqual(list('a','needs_attention').map(r=>r.id), ['event']);
  assert.deepEqual(list('b','paused').map(r=>r.id), ['other']);
  assert.equal(list('a')[1].rule.id,'event');
});
