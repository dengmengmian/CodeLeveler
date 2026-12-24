// User-facing error copy for the MindSpace workspace. Primary text is chosen
// from stable structured codes (protocol error_code / availability / bridge
// kind / action status), never by matching English diagnostic text. Raw
// runtime messages stay available as collapsed technical detail.

const AVAILABILITY_LABELS = {
  verified: '可用',
  present: '可用',
  external_present: '可用',
  external_permission_denied: '无法访问（权限不足）',
  permission_denied: '无法访问（权限不足）',
  external_missing: '已移动或不可用',
  missing: '已移动或不可用',
  external_changed: '内容已变化',
  mismatch: '内容已变化',
  unreadable: '无法读取',
  external_unreadable: '无法读取',
};

const UNAVAILABLE_COPY = {
  external_permission_denied: '无法访问该资料（权限不足）',
  permission_denied: '无法访问该资料（权限不足）',
  external_missing: '原始文件已移动或不可用',
  missing: '原始文件已移动或不可用',
  external_changed: '原件内容与记录不一致',
  mismatch: '原件内容与记录不一致',
  unreadable: '无法读取该资料',
  external_unreadable: '无法读取该资料',
};

const ERROR_CODE_COPY = {
  MODEL_NOT_CONFIGURED: '当前没有可用的视觉模型',
  MODEL_VISION_UNSUPPORTED: '当前模型不支持图片输入',
  MODEL_VISION_TRANSPORT_UNAVAILABLE: '当前模型无法发送图片内容',
  VISUAL_ASSET_UNAVAILABLE: '原始文件已移动或不可用',
  VISUAL_ASSET_STALE: '资料原件已发生变化，请重新读取后再试',
  VISUAL_BUDGET_EXCEEDED: '图片或页面超出分析上限',
  VISUAL_PDF_RENDER_FAILED: 'PDF 页面无法渲染',
  VISUAL_IMAGE_PREP_FAILED: '图片无法预处理',
  VISUAL_OUTPUT_SCHEMA_INVALID: '模型返回的结果未通过校验',
  VISUAL_OUTPUT_INVALID: '模型返回的结果未通过校验',
  VISUAL_PROVIDER_REJECTED: '视觉服务拒绝了请求',
  VISUAL_REMOTE_RESULT_UNKNOWN: '远端结果尚未确认',
  VISUAL_WORKER_INTERRUPTED: '视觉任务已中断',
  VISUAL_UNKNOWN_REMOTE_REQUIRES_CONFIRMATION: '上次远端结果未知，确认后才能重试',
  VISUAL_STORE_ERROR: '视觉结果保存失败',
};

const KIND_COPY = {
  not_sent: '连接已中断，操作未发送；请重新连接后再试。',
  outcome_unknown: '操作结果尚未确认；系统不会自动重放，请刷新后确认。',
  closed: '应用正在关闭，操作未完成。',
  rejected: '请求未被执行。',
  transport: '连接已中断，正在重新连接。',
  disconnected: '连接已中断，正在重新连接。',
  reconnecting: '连接已中断，正在重新连接。',
  failed: '无法连接 Runtime，请稍后重试。',
};

const CONTEXT_NEUTRAL = {
  asset: '无法读取该资料',
  vision: '当前无法使用 OCR 或视觉理解',
  graph: '暂时无法读取知识图谱',
  note: '暂时无法读取笔记',
  review: '暂时无法读取审核内容',
  query: '暂时无法读取数据',
  action: '操作未完成',
  connection: '连接已中断，正在重新连接',
  maintenance: '维护操作未完成',
  default: '操作未完成',
};

const VISION_UNAVAILABLE_COPY = {
  NO_VISION_MODEL_CONFIGURED: '当前没有可用的视觉模型；请先在设置中配置支持图片输入的模型。',
  DEFAULT_MODEL_NOT_VISION: '当前默认模型不支持图片输入；请选择支持图片输入的视觉模型。',
};

function clean(value) {
  if (value == null) return '';
  return String(value).trim();
}

function rawDetail(input) {
  if (typeof input === 'string') return input.trim();
  if (!input || typeof input !== 'object') return '';
  return clean(input.message ?? input.reason ?? input.error_message ?? '');
}

function withCode(code, raw) {
  if (code && raw) return raw.includes(code) ? raw : `${code} · ${raw}`;
  return raw || code || null;
}

export function availabilityLabel(value) {
  const key = clean(value);
  return AVAILABILITY_LABELS[key] ?? '状态未知';
}

/**
 * Map a structured runtime/transport failure to concise Chinese primary copy.
 * Returns `{ message, detail, code }`; `detail` keeps the raw diagnostic for a
 * collapsed technical disclosure and is never folded into `message`.
 */
export function localizeRuntimeError(input, { context = 'default' } = {}) {
  const raw = rawDetail(input);
  const neutral = CONTEXT_NEUTRAL[context] ?? CONTEXT_NEUTRAL.default;
  if (input && typeof input === 'object') {
    const availability = clean(input.availability);
    if (availability && availability !== 'verified' && availability !== 'present' && availability !== 'external_present') {
      return {
        message: UNAVAILABLE_COPY[availability] ?? '原件暂时无法验证',
        detail: raw || availability,
        code: availability,
      };
    }
    const errorCode = clean(input.error_code ?? input.code);
    if (errorCode && ERROR_CODE_COPY[errorCode]) {
      return {
        message: ERROR_CODE_COPY[errorCode],
        detail: withCode(errorCode, raw),
        code: errorCode,
      };
    }
    const kind = clean(input.kind);
    if (kind && KIND_COPY[kind]) {
      return {
        message: KIND_COPY[kind],
        detail: raw || kind,
        code: kind,
      };
    }
  }
  return { message: neutral, detail: raw || null, code: clean(input && typeof input === 'object' ? (input.error_code ?? input.code ?? input.kind) : '') || null };
}

export function visionUnavailableCopy({ code = null, reason = null } = {}) {
  const key = clean(code);
  if (key && VISION_UNAVAILABLE_COPY[key]) {
    return { message: VISION_UNAVAILABLE_COPY[key], detail: clean(reason) || key, code: key };
  }
  return {
    message: '当前无法使用 OCR 或视觉理解。',
    detail: clean(reason) || key || null,
    code: key || null,
  };
}

export function visualErrorCopy(code, rawMessage = '') {
  const key = clean(code);
  const raw = clean(rawMessage);
  const detail = withCode(key, raw);
  if (key && ERROR_CODE_COPY[key]) {
    return { message: ERROR_CODE_COPY[key], detail, code: key };
  }
  return { message: '视觉解析未完成', detail, code: key || null };
}

function actionDetail(result = {}) {
  const message = clean(result.message);
  const reason = clean(result.reason);
  if (message && reason && message !== reason) return `${message} · ${reason}`;
  return message || reason || null;
}

/**
 * Describe a settled MindSpace action result using its typed status and
 * error_code. The backend's English `message`/`reason` is kept as detail.
 */
export function describeActionResult(label, result = {}) {
  const title = clean(label) || '操作';
  const status = clean(result.status);
  const detail = actionDetail(result);
  if (result.ok) {
    const tone = status === 'conflicted' || status === 'consent_required' ? 'warning' : 'success';
    let message;
    if (status === 'consent_required') message = `${title}：等待你的明确授权，确认前不会发送外部请求。`;
    else if (status === 'accepted') message = `${title}已提交，结果将异步返回。`;
    else if (status === 'unchanged') message = `${title}：内容未变化`;
    else if (status === 'already_applied') message = `${title}：此前已应用`;
    else if (status === 'deduplicated') message = `${title}：资料已存在，原件已验证`;
    else if (status === 'registered') message = `${title}：已登记，完成后才会提取内容`;
    else message = `${title}已完成`;
    return { tone, message, detail };
  }
  if (status === 'conflicted') {
    return {
      tone: 'warning',
      message: `${title}未应用：内容已发生变化，未覆盖任何一方；请基于最新内容处理。`,
      detail,
    };
  }
  const code = clean(result.error_code);
  if (code && ERROR_CODE_COPY[code]) {
    return { tone: 'error', message: `${title}未完成：${ERROR_CODE_COPY[code]}`, detail: withCode(code, detail ?? '') };
  }
  if (status === 'rejected') {
    return { tone: 'error', message: `${title}未执行：请求被拒绝，请查看技术信息。`, detail };
  }
  return { tone: 'error', message: `${title}未完成，请查看技术信息。`, detail };
}
const PARSE_STATUS_LABELS = {
  parsed: '已解析',
  partial: '部分解析',
  metadata_only: '仅元数据',
  pending: '待解析',
  failed: '解析失败',
  text_unavailable: '无文本层',
};

export function parseStatusLabel(value) {
  const key = clean(value);
  return PARSE_STATUS_LABELS[key] ?? String(value ?? '-');
}

/**
 * Explain an asset parse state without echoing raw parser/OS diagnostics.
 * A scanned PDF without a text layer is a normal state for OCR, not a failure.
 */
export function parseStatusNotice(asset = {}) {
  const status = clean(asset.parse_status);
  const raw = clean(asset.parse_error);
  const detail = raw || `parse_status=${status || '-'}`;
  if (status === 'text_unavailable') {
    return {
      tone: 'info',
      message: '该文件没有可提取的文本层，可直接阅读原件或使用 OCR（模型识别）；OCR 结果标注 model_derived。',
      detail,
    };
  }
  if (!asset.available) {
    const copy = localizeRuntimeError({ availability: asset.availability, message: raw }, { context: 'asset' });
    return { tone: 'error', message: copy.message, detail };
  }
  if (status === 'failed' || raw) {
    return { tone: 'warning', message: '资料未能完成解析，可尝试重新解析或查看技术信息。', detail };
  }
  return { tone: 'info', message: `解析状态：${parseStatusLabel(status)}`, detail };
}
