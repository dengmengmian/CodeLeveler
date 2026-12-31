// Presentation words for scheduled automation. The runtime projection is the
// only source of state; nothing here parses names, descriptions or model text.

const TONE = Object.freeze({ muted: 'muted', run: 'run', ok: 'ok', warn: 'warn', danger: 'danger' });

function grantRequired(view) {
  // Payloads from before this field existed omit it and still need a grant.
  return view.grant?.required !== false;
}

export function isNotify(view) {
  return view?.action?.kind === 'notify' || view?.action_kind === 'notify';
}

export function isEmail(view) {
  return view?.action?.kind === 'email' || view?.action_kind === 'email';
}

function emailNeedsAccount(view) {
  return isEmail(view) && view.email?.needs_account === true;
}

function notifyPlanState(view) {
  if (view.run_state === 'missed') return { label: '已错过', tone: TONE.muted };
  if (view.run_state === 'failed') return { label: '失败', tone: TONE.danger };
  if (view.run_state === 'blocked') return { label: '已阻塞', tone: TONE.warn };
  const note = view.notification;
  if (note?.delivery === 'os_scheduled' && note.accepted) return { label: '已安排', tone: TONE.ok };
  if (note?.delivery === 'runtime_due') return { label: '到期发送', tone: TONE.muted };
  if (note?.delivery === 'submitted') return { label: '已提交', tone: TONE.run };
  return { label: '尚未登记', tone: TONE.warn };
}

export function scheduleState(view) {
  if (view.running) return { label: '正在执行', tone: TONE.run };
  if (!view.enabled) return { label: '已暂停', tone: TONE.muted };
  if (emailNeedsAccount(view)) return { label: '需要选择账号', tone: TONE.warn };
  if (grantRequired(view) && view.grant?.requires_regrant) {
    return { label: '需要授权', tone: TONE.warn };
  }
  if (view.notification?.permission === 'denied') {
    return { label: '通知已关闭', tone: TONE.warn };
  }
  if (isNotify(view)) return notifyPlanState(view);
  return runState(view.run_state, { planned: true });
}

export function runState(state, { planned = false } = {}) {
  switch (state) {
    case 'dispatching': return { label: planned ? '正在执行' : '正在派发', tone: TONE.run };
    case 'running': return { label: '正在执行', tone: TONE.run };
    case 'submitted': return { label: '已提交', tone: TONE.run };
    case 'succeeded': return { label: '已完成', tone: TONE.ok };
    case 'failed': return { label: '失败', tone: TONE.danger };
    case 'unknown': return { label: '结果未确认', tone: TONE.warn };
    case 'waiting_approval': return { label: '需要授权', tone: TONE.warn };
    case 'blocked': return { label: '已阻塞', tone: TONE.warn };
    case 'skipped': return { label: '已跳过', tone: TONE.muted };
    case 'missed': return { label: '已错过', tone: TONE.muted };
    case 'cancelled': return { label: '已取消', tone: TONE.muted };
    case null:
    case undefined:
      return planned ? { label: '已计划', tone: TONE.muted } : { label: '未知', tone: TONE.muted };
    default: return { label: String(state), tone: TONE.muted };
  }
}

const pad = value => String(value).padStart(2, '0');

export function formatDateTime(raw) {
  if (!raw) return '—';
  const date = new Date(raw);
  if (Number.isNaN(date.getTime())) return String(raw);
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

/** Local wall-clock `HH:MM` for a `<input type="datetime-local">` value. */
export function localInputValue(raw) {
  if (!raw) return '';
  const date = new Date(raw);
  if (Number.isNaN(date.getTime())) return '';
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

const WEEKDAY_LABEL = { mon: '一', tue: '二', wed: '三', thu: '四', fri: '五', sat: '六', sun: '日' };

/** Product label for a structured weekday token (`mon`, `mon,wed`, `mon-fri`). */
function weekdayLabel(raw) {
  const text = String(raw ?? '').trim();
  if (!text) return '';
  const range = text.match(/^([a-z]{3})-([a-z]{3})$/i);
  if (range) {
    const start = WEEKDAY_LABEL[range[1].toLowerCase()];
    const end = WEEKDAY_LABEL[range[2].toLowerCase()];
    if (start && end) return `${start}至${end}`;
  }
  return text.split(',').map(part => WEEKDAY_LABEL[part.trim().toLowerCase()] ?? part.trim()).join('、');
}

export function triggerLabel(trigger) {
  if (!trigger) return '—';
  const zone = timezone => (timezone ? ` (${timezone})` : '');
  switch (trigger.kind) {
    case 'once': return `一次 · ${formatDateTime(trigger.at)}`;
    case 'every': {
      if (trigger.every_secs % 3600 === 0 && trigger.every_secs >= 3600) return `每隔 ${trigger.every_secs / 3600} 小时`;
      if (trigger.every_secs % 60 === 0 && trigger.every_secs >= 60) return `每隔 ${trigger.every_secs / 60} 分钟`;
      return `每隔 ${trigger.every_secs} 秒`;
    }
    case 'daily': return `每天 ${trigger.time}${zone(trigger.timezone)}`;
    case 'weekly': {
      const days = weekdayLabel(trigger.weekdays);
      return `每周${days ? ` ${days}` : ''} ${trigger.time}${zone(trigger.timezone)}`;
    }
    case 'cron': return `Cron ${trigger.expression}${zone(trigger.timezone)}`;
    default: return '—';
  }
}

export function filterLabel(filter) {
  return {
    all: '全部',
    enabled: '已启用',
    paused: '已暂停',
    running: '正在执行',
    needs_attention: '需要处理',
    recent_failure: '最近失败',
  }[filter] ?? '全部';
}

export function wakeupLabel(status) {
  if (!status) return { label: '后台唤醒状态未知', tone: TONE.muted, actionable: false, enabled: false };
  const wakeup = status.wakeup;
  if (!wakeup?.supported) {
    return { label: '本平台不支持系统唤醒', tone: TONE.muted, actionable: false, enabled: false };
  }
  if (wakeup.registered) {
    return {
      label: `系统唤醒已注册${wakeup.interval_secs === 60 ? ' · 每分钟检查一次' : ''}`,
      tone: TONE.ok,
      actionable: true,
      enabled: true,
    };
  }
  return { label: '后台唤醒未启用', tone: TONE.warn, actionable: true, enabled: false };
}

/** One status line for the OS wakeup. Registration is not a grant: a schedule
 *  can still be unauthorized while this line says the wakeup is registered. */
export function wakeupLine(status, items = null) {
  const base = wakeupLabel(status);
  if (!status?.wakeup) return { ...base, text: base.label };
  if (!base.enabled) {
    if (!status.wakeup.supported) return { ...base, text: base.label };
    return { ...base, text: '后台唤醒未启用 · 应用退出后可能无法按计划运行' };
  }
  const interval = status.wakeup.interval_secs;
  let text = '系统唤醒已注册';
  if (interval === 60) text += ' · 每分钟检查一次';
  else if (Number.isInteger(interval) && interval > 0) text += ` · 每 ${interval} 秒检查一次`;
  const list = Array.isArray(items) ? items : [];
  const reminders = list.filter(isNotify);
  const deliveredByOs = reminders.length > 0
    && reminders.length === list.length
    && reminders.every(item => item.notification?.delivery === 'os_scheduled' && item.notification?.accepted);
  if (deliveredByOs) text += ' · 这些提醒由通知中心到点投递';
  return { ...base, text };
}

/** List/detail badges from structured fields. Enabled and "needs a grant" are
 *  separate facts; neither is inferred from wakeup registration or prose. */
export function scheduleBadges(view) {
  const badges = [];
  if (view.running) badges.push({ label: '正在执行', tone: TONE.run, code: 'running' });
  else if (!view.enabled) badges.push({ label: '已暂停', tone: TONE.muted, code: 'paused' });
  else if (isNotify(view)) badges.push(scheduleState(view));
  else if (emailNeedsAccount(view)) badges.push({ label: '需要选择账号', tone: TONE.warn, code: 'needs_account' });
  else if ((grantRequired(view) && view.grant?.requires_regrant) || view.run_state === 'waiting_approval') badges.push({ label: '需要授权', tone: TONE.warn, code: 'needs_grant' });
  else if (view.run_state === 'failed') badges.push({ label: '失败', tone: TONE.danger, code: 'failed' });
  else if (view.run_state === 'unknown') badges.push({ label: '结果未确认', tone: TONE.warn, code: 'unknown' });
  else if (view.run_state === 'blocked') badges.push({ label: '已阻塞', tone: TONE.warn, code: 'blocked' });
  else badges.push({ label: '已启用', tone: TONE.muted, code: 'enabled' });

  if (view.enabled && !isNotify(view) && badges[0].code !== 'enabled') badges.push({ label: '已启用', tone: TONE.muted, code: 'enabled' });
  if (!view.enabled && !isNotify(view) && ((grantRequired(view) && view.grant?.requires_regrant) || view.run_state === 'waiting_approval')) {
    badges.push({ label: '需要授权', tone: TONE.warn, code: 'needs_grant' });
  }
  return badges;
}

/** Header census. `items` must be the unfiltered runtime list. Counts come
 *  from the status view; "需要处理" is the structured `needs_attention` flag
 *  and is omitted when it is zero. */
export function scheduleSummary(status, items) {
  const list = Array.isArray(items) ? items : [];
  const reported = Number.isInteger(status?.definitions) ? status.definitions : null;
  const total = reported ?? list.length;
  if (total <= 0) return null;
  const enabled = Number.isInteger(status?.enabled)
    ? status.enabled
    : list.filter(item => item.enabled === true).length;
  const parts = [`共 ${total} 个任务`, `${enabled} 个已启用`];
  if (list.length > 0) {
    const attention = list.filter(item => item.needs_attention === true).length;
    if (attention > 0) parts.push(`${attention} 个需要处理`);
  }
  return parts.join(' · ');
}

/** Same predicates as the runtime list filter. The flag is used as-is. */
// Schedule actions remain authoritative for linked rows. Event rules and
// rules without a registered schedule can only open the Bot editor.
export function automationRows(schedules, rules, owner, filter) {
  const linked = new Set(schedules.filter(s => s.action?.kind === 'bot').map(s => s.action.automation_id));
  const extra = rules.filter(rule => !linked.has(rule.id)).map(rule => ({
    id: rule.id, name: rule.name, rule, enabled: rule.enabled,
    action: { kind: 'bot', bot_id: rule.bot_id, automation_id: rule.id },
    running: ['running', 'waiting_workers'].includes(rule.last_run?.state),
    needs_attention: rule.state === 'needs_grant' || rule.last_run?.stop === 'budget_exhausted',
    run_state: rule.last_run?.state,
  }));
  return [...schedules, ...extra].filter(row => {
    const bot = row.action?.kind === 'bot';
    const match = owner === 'all' || (owner === 'ordinary' ? !bot : bot && (owner === 'bots' || row.action.bot_id === owner));
    return match && matchesScheduleFilter(filter, row);
  });
}

export function matchesScheduleFilter(filter, schedule) {
  switch (filter) {
    case 'enabled': return schedule.enabled === true;
    case 'paused': return schedule.enabled !== true;
    case 'running': return schedule.running === true;
    case 'needs_attention': return schedule.needs_attention === true;
    case 'recent_failure': return schedule.run_state === 'failed'
      || schedule.run_state === 'unknown'
      || schedule.run_state === 'blocked';
    default: return true;
  }
}

export function actionKindLabel(action) {
  switch (action?.kind) {
    case 'bot': return 'Bot';
    case 'agent': return 'Agent';
    case 'shell': return '命令';
    case 'native': return '原生操作';
    case 'notify': return '系统通知';
    case 'email': return '定时邮件';
    default: return '—';
  }
}

export function notificationPermissionLabel(permission) {
  return {
    authorized: '已允许',
    denied: '已关闭',
    not_determined: '尚未决定',
    unsupported: '当前系统不支持',
    unknown: '未知',
  }[permission] ?? (permission || '未知');
}

export function notificationDeliveryLabel(delivery) {
  return {
    os_scheduled: '操作系统已安排，到点由通知中心投递',
    runtime_due: '到点由 CodeLeveler 提交一次',
    submitted: '已提交给系统，是否显示未知',
    unavailable: '尚未向系统登记',
  }[delivery] ?? (delivery || '—');
}

export function notificationChannelLabel(channel) {
  return channel === 'system' ? '系统通知中心' : (channel || '—');
}

/** The second list line: rule, next slot, kind, and the latest structured
 *  outcome. The action body stays out of the list. */
export function scheduleListMeta(item) {
  const parts = [];
  const trigger = triggerLabel(item?.trigger);
  if (trigger && trigger !== '—') parts.push(trigger);
  const next = item?.next_run_at ? formatDateTime(item.next_run_at) : null;
  const once = item?.trigger?.kind === 'once' ? formatDateTime(item.trigger.at) : null;
  if (next && next !== '—' && next !== once) parts.push(`下次执行 ${next}`);
  const kind = actionKindLabel(item?.action);
  if (kind !== '—') parts.push(kind);
  if (item?.run_state === 'failed') parts.push('上次失败');
  else if (item?.run_state === 'blocked') parts.push('上次受阻');
  else if (item?.run_state === 'unknown') parts.push('上次结果未确认');
  return parts.join(' · ') || '—';
}

export function actionBody(action) {
  if (!action) return '';
  switch (action.kind) {
    case 'agent': return String(action.goal ?? '');
    case 'shell': return String(action.command ?? '');
    case 'native': {
      const name = String(action.action ?? '');
      const input = String(action.input ?? '').trim();
      if (!input || input === '{}') return name;
      return input ? `${name}\n${input}` : name;
    }
    case 'notify': return String(action.body ?? '');
    case 'email': {
      const lines = [`收件人：${action.to ?? ''}`];
      lines.push(`主题：${String(action.subject ?? '').trim() || '（无主题）'}`);
      lines.push('');
      lines.push(String(action.body ?? ''));
      return lines.join('\n');
    }
    default: return '';
  }
}

export function boundedPreview(text, limit = 180) {
  const value = String(text ?? '');
  if (value.length <= limit) return { text: value, truncated: false };
  return { text: `${value.slice(0, limit).trimEnd()}…`, truncated: true };
}

export function formatCost(micros) {
  if (!micros) return '$0';
  if (micros < 10_000) return `$${(micros / 1_000_000).toFixed(6)}`;
  return `$${(micros / 1_000_000).toFixed(4)}`;
}

export function runUsage(run) {
  if (!run?.usage) return '—';
  const usage = run.usage;
  const tokens = `${usage.input_tokens.toLocaleString()} in / ${usage.output_tokens.toLocaleString()} out`;
  const missing = usage.rows_without_cost > 0 ? ` · ${usage.rows_without_cost} 条未计价` : '';
  return `${usage.requests} 次请求 · ${tokens} · ${formatCost(usage.cost_usd_micros)}${missing}`;
}

export function actionSummary(action) {
  if (!action) return '—';
  switch (action.kind) {
    case 'agent': return `Agent · ${action.goal}`;
    case 'shell': return `命令 · ${action.command}`;
    case 'native': return `原生操作 · ${action.action}`;
    case 'notify': {
      const body = String(action.body ?? '').trim();
      return body ? `系统通知 · ${action.title} — ${body}` : `系统通知 · ${action.title}`;
    }
    case 'email': {
      const subject = String(action.subject ?? '').trim() || '（无主题）';
      return `定时邮件 · ${action.to} · ${subject}`;
    }
    default: return '—';
  }
}

export function intentLabel(intent) {
  return {
    create: '已创建',
    update: '已保存',
    pause: '已暂停',
    resume: '已恢复',
    run_now: '已请求立即运行',
    cancel: '已请求取消',
    grant: '已授权无人值守',
    revoke_grant: '已撤销授权',
    wakeup_enable: '已启用系统唤醒',
    wakeup_disable: '已关闭系统唤醒',
    remove: '已删除',
    doctor: '后台调度检查',
    test_notification: '测试通知已提交',
    request_permission: '已请求通知权限',
    convert: '已转为系统提醒',
  }[intent] ?? '已保存';
}

export function notificationResultText(response) {
  const head = response?.accepted ? '测试通知已提交给系统' : '测试通知没有被系统接受';
  const permission = notificationPermissionLabel(response?.permission);
  const delivery = notificationDeliveryLabel(response?.delivery);
  const detail = response?.detail ? ` · ${response.detail}` : '';
  return `${head} · ${permission} · ${delivery}${detail}`;
}

/** The actionable line for a schedule that needs a person. Derived from the
 *  same structured fields that drive the state word, never from runtime prose. */
export function attentionLabel(view) {
  if (isEmail(view)) {
    if (emailNeedsAccount(view)) {
      return '这封定时邮件还没有发件账号；选择账号并授权后才会发送。';
    }
    if (grantRequired(view) && view.grant?.requires_regrant) {
      return '定时发送尚未授权；发送前需要按这封邮件的精确内容授权一次。';
    }
    switch (view.run_state) {
      case 'blocked': return view.last_run?.error || '上次发送受阻。';
      case 'unknown': return '上次发送结果无法确认，不会自动重试。';
      case 'failed': return view.last_run?.error || '上次发送失败。';
      case 'submitted': return '邮件已提交给邮件应用；送达不可证明。';
      default: return null;
    }
  }
  if (isNotify(view)) {
    if (view.notification?.permission === 'denied') {
      return '系统通知已关闭。请在系统设置中允许 CodeLeveler 的通知，然后发送测试通知。';
    }
    if (view.notification && view.notification.accepted === false) {
      return view.notification.detail || '系统尚未登记这条提醒。';
    }
    return null;
  }
  if (grantRequired(view) && view.grant?.requires_regrant) {
    return '无人值守执行尚未授权；下次运行前需要授权。';
  }
  switch (view.run_state) {
    case 'waiting_approval': return '上次运行停在等待授权。';
    case 'blocked': return '上次运行受阻。';
    case 'unknown': return '上次运行结果无法确认。';
    case 'failed': return '上次运行失败。';
    default: return null;
  }
}

export function modeLabel(mode) {
  return { full_access: '完全访问', assisted: '替我审批', request_approval: '请求批准' }[mode] ?? mode ?? '—';
}

export function policyLabel(policy) {
  return { continue: '继续同一会话', fresh: '每次新会话' }[policy] ?? policy ?? '—';
}

export function overlapLabel(overlap) {
  return {
    'skip-if-running': '跳过重叠运行',
    'queue-one': '排队一次',
    'allow-concurrent': '允许并发',
  }[overlap] ?? overlap ?? '—';
}

export function misfireLabel(misfire) {
  return { skip: '跳过', 'run-once': '补跑一次' }[misfire] ?? misfire ?? '—';
}

export function doctorCheckLabel(name) {
  return {
    platform: '系统唤醒支持',
    registration: '系统唤醒注册',
    executable: '唤醒可执行文件',
    executable_exists: '可执行文件存在',
    arguments: '唤醒参数',
    interval: '唤醒间隔',
    environment: '唤醒环境',
    overdue: '待执行任务',
    last_wake: '最近系统唤醒',
    last_os_wake: '最近系统唤醒',
  }[name] ?? name;
}

export function severityLabel(severity) {
  return { ok: '正常', warn: '注意', fail: '失败' }[severity] ?? severity ?? '—';
}
