// The Desktop's one reading of connection facts.
//
// The bridge process being alive is NOT a usable runtime. `state` is the
// child-process channel; `runtime.state` is what the runtime proved (handshake
// plus a real read/write). Work is allowed only when both are settled and the
// runtime is not in a state that a retry loop must not paper over.
//
// Pure: no DOM, no IPC. renderer.mjs renders these values; the Node bridge
// produces the same-shaped frames.

export const RUNTIME_TERMINAL_STATES = Object.freeze(['incompatible', 'unavailable', 'restore_failed']);
export const RUNTIME_BLOCKING_STATES = Object.freeze(['reconnecting', ...RUNTIME_TERMINAL_STATES]);

/**
 * Whether a snapshot read error is the bounded liveness timeout of a
 * read-only read (or its unknown-outcome projection), which is retryable.
 * A definitive runtime or snapshot-store failure is not. Structured kind only:
 * the renderer never classifies by diagnostic prose.
 */
export function snapshotFailureRetryable(error) {
  return Boolean(error && typeof error === 'object' && error.kind === 'outcome_unknown');
}

/**
 * Whether a failed delivery carries an unknown outcome that can be confirmed
 * against the Runtime's durable command receipt. The renderer re-delivers the
 * SAME envelope (same command_id) as a receipt probe: the Runtime deduplicates
 * by command_id, so the command is never executed twice.
 */
export function deliveryUncertainRetryable(kind) {
  return kind === 'outcome_unknown' || kind === 'transport';
}

/** Bounded receipt-probe backoff: fast first probe, then settle at 5 s. */
export function deliveryProbeDelayMs(attempt) {
  const delays = [500, 1000, 2000, 4000, 5000];
  const index = Math.min(Math.max(0, Number.isFinite(attempt) ? Math.trunc(attempt) : 0), delays.length - 1);
  return delays[index];
}

export const DELIVERY_CONFIRM_ATTEMPTS = 5;

/**
 * Whether the envelope names one session for both the envelope and the
 * command inside it. The Runtime receipts every command under the envelope's
 * session, so a mismatched envelope is never probed.
 */
export function envelopeHasReceiptScope(envelope) {
  const target = envelope?.command?.session_id;
  return Boolean(envelope?.session_id && target && target === envelope.session_id);
}

/**
 * Re-deliver the SAME envelope until the Runtime's durable receipt answers.
 * The Runtime deduplicates by command_id, so this is a receipt probe, not a
 * replay: the command runs at most once. Returns the confirmed result, a
 * definite refusal, or an honest remaining unknown after the bounded probes.
 * Dependencies are injected so the recovery contract can be tested without a
 * DOM or IPC bridge.
 */
export async function confirmUncertainDelivery(envelope, {
  deliver,
  isUncertain,
  wait = ms => new Promise(resolve => setTimeout(resolve, ms)),
  attempts = DELIVERY_CONFIRM_ATTEMPTS,
  delay = deliveryProbeDelayMs,
}) {
  let last = { ok: false, error: { kind: 'outcome_unknown', message: '发送结果未确认' } };
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    await wait(delay(attempt));
    if (!isUncertain()) {
      // The gate was cleared by something else (for example a session switch):
      // that is not proof of this command's outcome, so never report success.
      return { ok: false, error: { kind: 'outcome_unknown', message: '发送结果未确认；请刷新查看 Runtime 当前状态' } };
    }
    let result;
    try {
      result = await deliver(envelope);
    } catch (error) {
      // An IPC failure whose structured kind is still uncertain says nothing
      // about the original delivery either; a definite one is rethrown.
      const kind = error?.kind;
      if (kind !== 'outcome_unknown' && kind !== 'transport' && kind !== 'not_sent') throw error;
      last = { ok: false, error: { kind: 'outcome_unknown', message: String(error?.message ?? error) } };
      continue;
    }
    if (result.ok) return result;
    last = result;
    const kind = result.error?.kind;
    // 'not_sent' here means this probe never left the bridge; the original
    // delivery is still unknown, so keep probing within the bound.
    if (!deliveryUncertainRetryable(kind) && kind !== 'not_sent') return result;
  }
  return last;
}

export function runtimeOf(frame) {
  return frame && typeof frame.runtime === 'object' && frame.runtime ? frame.runtime : { state: 'unverified' };
}

export function connectionUsable(frame) {
  return Boolean(frame) && frame.state === 'connected' && !RUNTIME_BLOCKING_STATES.includes(runtimeOf(frame).state);
}

const RECOVERY_STAGE_LABELS = Object.freeze({
  execution_services: '后台服务恢复',
  owed_continuations: '目标续跑恢复',
});

function recoveryStageLabel(stage) {
  return RECOVERY_STAGE_LABELS[stage] ?? String(stage ?? '恢复');
}

/**
 * The Runtime's own startup-recovery projection, or null when it has nothing
 * to tell the person. A failed stage is a typed fact, never a silent absence
 * of background tasks; recovered tasks lost their controlling host and their
 * change set may be unknown.
 */
export function startupRecoveryProblem(recovery) {
  if (!recovery || typeof recovery !== 'object') return null;
  const failures = Array.isArray(recovery.failures)
    ? recovery.failures.filter(item => item && typeof item.message === 'string')
    : [];
  const recovered = Number.isSafeInteger(recovery.recovered_tasks) ? recovery.recovered_tasks : 0;
  const intents = Number.isSafeInteger(recovery.unresolved_intents) ? recovery.unresolved_intents : 0;
  if (failures.length) {
    return {
      tone: 'error',
      text: `后台恢复失败：${failures.map(item => `${recoveryStageLabel(item.stage)}：${item.message}`).join('；')}`,
    };
  }
  if (recovered > 0 || intents > 0) {
    return {
      tone: 'warning',
      text: `上一个执行宿主已退出：${recovered} 个后台任务控制权丢失，${intents} 个启动意图未决`,
    };
  }
  if (recovery.running === true) return { tone: 'status', text: '正在恢复后台任务…' };
  return null;
}

/** Null when there is nothing to tell the person; otherwise one problem. */
export function connectionProblem(frame) {
  if (!frame) return null;
  if (frame.state !== 'connected') {
    const text = frame.state === 'connecting' ? '正在连接 Runtime…'
      : frame.state === 'starting' ? '正在启动 Runtime 桥…'
      : frame.state === 'restoring' ? '连接已恢复，正在恢复会话…'
      : frame.state === 'restore_failed' ? `会话恢复失败：${frame.message ?? '未知错误'}`
      : frame.state === 'failed' ? (frame.message ?? '无法连接 Runtime')
      : frame.state === 'closed' ? '连接已关闭'
      : `连接已断开，正在重连${frame.attempt ? `（第 ${frame.attempt} 次）` : ''}…`;
    return {
      tone: frame.state === 'failed' || frame.state === 'restore_failed' ? 'error' : 'warning',
      text,
      retry: frame.state === 'failed' || frame.state === 'restore_failed',
      frame,
    };
  }
  const runtime = runtimeOf(frame);
  switch (runtime.state) {
    case 'handshaking':
      return { tone: 'info', text: '正在连接 Runtime…', retry: false, frame };
    case 'reconnecting':
      return {
        tone: 'warning',
        text: `连接已断开，正在重连${runtime.attempt ? `（第 ${runtime.attempt} 次）` : ''}…`,
        retry: false,
        frame,
      };
    case 'incompatible':
      return {
        tone: 'error',
        text: 'Runtime 连接失败：Desktop 与 Runtime 的协议或版本不兼容。',
        retry: true,
        frame,
      };
    case 'unavailable':
      return {
        tone: 'error',
        text: 'Runtime 不可用：无法启动或没有响应。',
        retry: true,
        frame,
      };
    case 'restore_failed':
      return {
        tone: 'error',
        text: `会话恢复失败：${runtime.message ?? '无法读取会话状态'}`,
        retry: true,
        frame,
      };
    default:
      return null;
  }
}

const FAILURE_KIND_LABELS = Object.freeze({
  protocol_incompatible: '协议版本不兼容',
  build_mismatch: '构建版本无法接管',
  runtime_generation_unverified: 'Runtime 版本无法确认',
  startup_timeout: 'Runtime 启动超时',
  startup_failed: 'Runtime 启动失败',
  unresponsive: 'Runtime 无响应',
  runtime_gone: 'Runtime 已退出',
  attempts_exhausted: '多次重连仍不可用',
  runtime_unavailable: 'Runtime 不可用',
  unknown: '未知原因',
});

export function failureKindLabel(kind) {
  return FAILURE_KIND_LABELS[kind] ?? '未知原因';
}

function protocolText(protocol) {
  if (!protocol || typeof protocol !== 'object') return null;
  if (typeof protocol.major !== 'number') return null;
  return typeof protocol.minor === 'number' ? `${protocol.major}.${protocol.minor}` : String(protocol.major);
}

function buildText(build) {
  if (!build || typeof build !== 'object') return null;
  const version = typeof build.version === 'string' && build.version ? build.version : null;
  const revision = typeof build.revision === 'string' && build.revision ? build.revision.slice(0, 12) : null;
  if (version && revision) return `${version} (${revision})`;
  return version ?? revision;
}

/**
 * The verifiable facts behind a connection problem. Every row is a fact the
 * runtime or this app reported, never a guess. No token, key or environment
 * value is ever included.
 */
export function connectionDetails(frame, desktopVersion) {
  if (!frame) return [];
  const runtime = runtimeOf(frame);
  const failure = runtime.failure ?? null;
  const rows = [];
  const push = (label, value) => {
    if (value === null || value === undefined || value === '') return;
    rows.push([label, String(value)]);
  };
  push('Desktop 版本', desktopVersion);
  push('Runtime 版本', runtime.version);
  push('Runtime 构建', buildText(runtime.build));
  if (runtime.build_differs === true) push('构建差异', '与 Desktop 不同（协议兼容，允许连接）');
  push('Runtime PID', runtime.pid);
  push('Runtime 协议', protocolText(runtime.protocol));
  push('Runtime 路径', runtime.socket);
  push('失败原因', failure ? failureKindLabel(failure.kind) : null);
  if (failure?.expected_protocol) push('Desktop 协议', protocolText(failure.expected_protocol));
  if (failure?.observed_protocol) push('Runtime 协议', protocolText(failure.observed_protocol));
  if (failure?.observed_build) push('观测到的构建', buildText(failure.observed_build));
  push('诊断信息', failure?.detail);
  return rows;
}
