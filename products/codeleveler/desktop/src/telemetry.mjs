const count = new Intl.NumberFormat('en-US');
const shortCount = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 1 });

export function formatTokenCount(value) {
  return Number.isFinite(value) ? count.format(value) : '未提供';
}

export function contextComposition(accounting) {
  const labels = { system: '系统提示词', tool_definitions: '工具定义', messages: '对话消息', other: '其他输入' };
  const categories = new Map((accounting?.categories ?? []).map(({ name, tokens }) => [name, tokens]));
  return Object.entries(labels).flatMap(([name, label]) => {
    const tokens = categories.get(name);
    return Number.isFinite(tokens) && tokens > 0 ? [{ name, label, tokens }] : [];
  });
}

export function cacheHitReading(report) {
  const input = report?.input_tokens;
  const cached = report?.cached_input_tokens;
  if (!Number.isFinite(input) || input <= 0 || !Number.isFinite(cached) || cached <= 0 || cached > input) return null;
  const percent = Math.floor(cached * 100 / input);
  // The aggregate identifies a cache count but does not prove coverage for
  // every request. A single measured request has no such ambiguity.
  return `${report.requests === 1 || percent === 100 ? '' : '≥'}${percent}%`;
}

export function streamedOutputRate(timing, tokens, reportedAt) {
  if (!Number.isFinite(timing?.first) || !Number.isFinite(timing?.last) || reportedAt < timing.last
    || !Number.isFinite(tokens) || tokens <= 0 || timing.last - timing.first < 100) return null;
  const seconds = (reportedAt - timing.first) / 1000;
  if (seconds <= 0) return null;
  const rate = tokens / seconds;
  return rate >= 1 ? Math.round(rate) : Number(rate.toPrecision(1));
}

function estimateCost(micros, partial = false) {
  if (!Number.isFinite(micros)) return '费用未知';
  const value = `$${(micros / 1_000_000).toFixed(4)}`;
  return partial ? `已计价部分估算 ${value}` : `估算费用 ${value}`;
}

function measuredUsage(report) {
  const requests = report?.requests;
  const unmeasured = report?.unmeasured_requests;
  const tokens = Number.isFinite(report?.input_tokens) && Number.isFinite(report?.output_tokens)
    && Number.isFinite(requests) && Number.isFinite(unmeasured) && requests > unmeasured
    ? report.input_tokens + report.output_tokens : null;
  return { tokens, partial: unmeasured > 0 };
}

export function turnUsageSummary(report) {
  const { tokens, partial } = measuredUsage(report);
  const metric = value => tokens === null || value == null ? '未报告' : formatTokenCount(value);
  return {
    label: tokens === null ? '本轮用量待提供' : `用量 ${shortCount.format(tokens)} tok${partial ? '（部分）' : ''}`,
    rows: [
      ['输入', metric(report.input_tokens)], ['输出', metric(report.output_tokens)], ['缓存读', metric(report.cached_input_tokens)],
      ...(partial ? [['未报告用量的请求', String(report.unmeasured_requests)]] : []),
    ],
  };
}

function sessionUsageSummary(report) {
  const { tokens, partial } = measuredUsage(report);
  return {
    tokens: tokens === null ? '未提供' : `${formatTokenCount(tokens)}${partial ? '（仅已上报）' : ''}`,
    short: tokens === null ? '会话用量待提供' : `会话 ${shortCount.format(tokens)} Token${partial ? '（部分）' : ''}`,
    cost: estimateCost(report?.cost_usd_micros, report?.priced_requests < report?.requests),
  };
}

function goalUsageSummary(budget) {
  const total = budget?.model_tokens;
  const estimated = budget?.estimated_model_tokens;
  const isEstimated = Number.isFinite(estimated) && estimated > 0;
  const cost = budget?.cost_known === true ? estimateCost(budget.cost_usd_micros)
    : budget?.cost_known === false && budget.cost_usd_micros > 0
      ? estimateCost(budget.cost_usd_micros, true) : '费用未知';
  return {
    tokens: `${formatTokenCount(total)}${isEstimated ? `（含估算 ${formatTokenCount(estimated)}）` : ''}`,
    short: Number.isFinite(total) ? `目标 ${shortCount.format(total)} Token${isEstimated ? '（含估算）' : ''}` : '目标用量待提供',
    cost,
    warning: budget?.level === 'warning',
  };
}

export function telemetryProjection(state) {
  const session = sessionUsageSummary(state?.sessionUsage);
  const goalId = state?.session.collaboration === 'goal' ? state.session.execution_task?.goal_id : null;
  // QueryBudget returns the latest ledger in the session, which can belong to
  // a previous Goal or a regular turn. Only the current Goal owns this row.
  const budget = goalId && state.budget?.scope === goalId ? state.budget : null;
  const goal = goalId ? { budget, ...goalUsageSummary(budget) } : null;
  return { session, goal };
}
