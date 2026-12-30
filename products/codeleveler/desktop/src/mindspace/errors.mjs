// User-facing feedback copy for the MindSpace workspace. Primary text is
// chosen from stable structured codes (protocol status / error_code /
// availability / bridge kind / operation action), never by matching English
// diagnostic text. Raw messages are kept only as diagnostic detail for logs
// and are never rendered into ordinary UI surfaces.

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
  VISUAL_WORKER_FAILED: '视觉解析未完成，请稍后重试',
  VISUAL_INVALID_REQUEST: '视觉请求参数无效，未发送请求',
  VISUAL_CANCELLED: '视觉任务已取消',
  VISUAL_UNKNOWN_REMOTE_REQUIRES_CONFIRMATION: '上次远端结果未知，确认后才能重试',
  VISUAL_STORE_ERROR: '视觉结果保存失败',
  INVALID_INPUT: '名称或内容不符合规则',
  PERMISSION_DENIED: '没有访问该位置的权限',
  FILE_NOT_FOUND: '文件已移动或删除',
  NOT_FOUND: '目标不存在',
  ALREADY_EXISTS: '目标位置已存在同名内容',
  CONFLICT: '内容已变化，未覆盖任何一方',
  BUSY: '知识服务正忙，请稍后重试',
  INDEX_UNAVAILABLE: '知识索引暂不可用',
  CONFIGURATION: '知识空间配置不可用',
  ALREADY_INITIALIZED: '知识空间已存在，可直接打开',
  STATE_INCOMPLETE: '上次创建未完成，请检查并恢复',
  STATE_UNAVAILABLE: '无法访问知识空间状态目录',
  VAULT_MISSING: '无法找到知识空间笔记目录',
  SPACE_MISMATCH: '知识空间信息不一致，当前未进行任何覆盖',
  SPACE_NOT_FOUND: '未找到已配置的知识空间',
  SPACE_AMBIGUOUS: '存在多个知识空间，请选择要使用的空间',
  SPACE_ARCHIVED: '该知识空间已归档',
  INVALID_PATH: '请选择有效的本地文件夹',
  DIRECTORY_NOT_EMPTY: '目标文件夹包含其他内容，请选择新位置',
  BACKUP_INVALID: '备份内容无法验证',
  UNSUPPORTED: '当前操作不受支持',
  SECRET_DETECTED: '内容中检测到密钥，未保存',
  IO_ERROR: '文件写入未完成',
  INTERNAL_ERROR: '知识服务内部错误，操作未完成',
};

const KIND_COPY = {
  not_sent: '连接已中断，操作未发送；请重新连接后再试。',
  outcome_unknown: '操作结果尚未确认；系统不会自动重放，请确认当前状态后再试。',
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
  explorer: '暂时无法读取文件列表',
  history: '暂时无法读取历史版本',
  action: '操作未完成',
  connection: '连接已中断，正在重新连接',
  maintenance: '维护操作未完成',
  default: '操作未完成',
};

const VISION_UNAVAILABLE_COPY = {
  NO_VISION_MODEL_CONFIGURED: '当前没有可用的视觉模型；请先在设置中配置支持图片输入的模型。',
  DEFAULT_MODEL_NOT_VISION: '当前默认模型不支持图片输入；请选择支持图片输入的视觉模型。',
};

// Operation-specific user-facing failure copy keyed by the typed action or
// status. Never keyed by raw diagnostic text.
const ACTION_EFFECT_COPY = {
  update_note: '当前修改仍保留。',
  create_note: '没有写入任何文件。',
  restore_revision: '当前内容未修改。',
  create_directory: '没有创建新文件夹。',
  rename_node: '原文件未修改。',
  move_node: '原位置未修改。',
  rename_directory: '原文件夹未修改。',
  move_directory: '原文件夹未修改。',
  delete_node: '文件未被删除。',
  delete_directory: '文件夹未被删除。',
  restore_trash: '回收站条目仍保留。',
  import_asset: '没有导入任何资料。',
  parse_asset: '原始资料未改动。',
  extract_asset: '原始资料未改动。',
  forget_asset: '资料未被遗忘。',
  proposal_decision: '提案保持原状态。',
  proposal_commit: '内容未被覆盖。',
  issue_action: '事项保持原状态。',
  migrate_layout: '布局未修改。',
  visual: '原始资料未改动。',
};

const ACTION_FAILURE_COPY = {
  update_note: '保存失败，当前修改仍保留。',
  create_note: '无法新建笔记，没有写入任何文件。',
  restore_revision: '无法恢复历史版本，当前内容未修改。',
  create_directory: '无法新建文件夹，没有创建任何目录。',
  rename_node: '无法重命名，原文件未修改。',
  move_node: '无法移动，原位置未修改。',
  rename_directory: '无法重命名文件夹，原文件夹未修改。',
  move_directory: '无法移动文件夹，原文件夹未修改。',
  delete_node: '无法删除笔记，文件未被删除。',
  delete_directory: '无法删除文件夹，文件夹未被删除。',
  restore_trash: '无法恢复，回收站条目仍保留。',
  import_asset: '无法导入资料，没有写入任何文件。',
  forget_asset: '无法遗忘资料，原内容未改动。',
  proposal_decision: '提案操作未完成，提案保持原状态。',
  proposal_commit: '提交未完成，内容未被覆盖。',
  issue_action: '事项操作未完成，事项保持原状态。',
  restore_revision_conflict: '内容已发生变化，未覆盖任何一方；请基于最新内容处理。',
};

const ACTION_CONFLICT_COPY = {
  update_note: '保存冲突：这篇笔记已在其他位置被修改，未覆盖任何一方；你的本地修改仍保留为草稿。',
  create_note: '目标位置已存在同名文件，没有覆盖任何内容。',
  restore_revision: '当前内容已发生变化，历史版本未恢复。',
  create_directory: '目标位置已存在同名文件夹，没有覆盖任何内容。',
  rename_node: '目标文件已存在或内容已变化，未覆盖任何文件。',
  move_node: '目标位置已存在同名文件或内容已变化，未覆盖任何文件。',
  rename_directory: '目标文件夹已存在或内容已变化，未覆盖任何文件。',
  move_directory: '目标位置已存在同名文件夹，未覆盖任何文件。',
  delete_node: '文件或基线已变化，删除未执行。',
  delete_directory: '文件夹或基线已变化，删除未执行。',
  restore_trash: '原位置已被占用或内容已变化，恢复未执行。',
  import_asset: '目标位置已存在同名资料或内容已变化，未覆盖任何文件。',
  proposal_commit: '目标内容已变化，提交未覆盖任何一方。',
};

const ACTION_PERMISSION_COPY = {
  update_note: '无法保存到该位置，请检查访问权限。当前修改仍保留。',
  rename_node: '无法重命名：没有写入权限，原文件未修改。',
  move_node: '无法移动：没有写入权限，原位置未修改。',
  delete_node: '无法删除：没有写入权限，文件未被删除。',
  create_note: '无法在该位置新建笔记（权限不足），没有写入任何文件。',
  create_directory: '无法在该位置新建文件夹（权限不足）。',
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
 * Returns `{ message, detail, code }`; `detail` is diagnostic-only and is
 * routed to logs by callers, never folded into user-facing copy.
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
  return {
    message: neutral,
    detail: raw || null,
    code: clean(input && typeof input === 'object' ? (input.error_code ?? input.code ?? input.kind) : '') || null,
  };
}

const SETUP_CODE_COPY = {
  ALREADY_INITIALIZED: '该目录已包含已初始化的知识空间，请直接打开；不会重复创建或覆盖。',
  DIRECTORY_NOT_EMPTY: '目标文件夹包含其他内容，请选择新位置，未改动任何文件。',
  PERMISSION_DENIED: '无法写入所选目录，请检查权限，未改动任何文件。',
  STATE_INCOMPLETE: '上次创建未完成，请检查并恢复；已有内容不会被删除。',
  STATE_UNAVAILABLE: '无法访问知识空间状态目录，请检查目录权限或数据库状态。',
  VAULT_MISSING: '无法找到知识空间笔记目录，请检查路径或选择已有知识空间。',
  SPACE_MISMATCH: '知识空间信息不一致，当前未进行任何覆盖；请选择同一空间的两个目录。',
  SPACE_NOT_FOUND: '未找到已配置的知识空间，请重新选择目录。',
  SPACE_AMBIGUOUS: '存在多个知识空间，请明确选择要使用的一个。',
  SPACE_ARCHIVED: '该知识空间已归档，无法作为当前空间使用。',
  INVALID_PATH: '请选择有效的本地文件夹，两个目录不能相互包含。',
  INVALID_INPUT: '请输入有效的知识空间名称。',
  BUSY: '知识空间正在处理任务或有未完成操作，请稍后重试。',
  INDEX_UNAVAILABLE: '知识空间索引尚未就绪，请检查状态目录后重试。',
  CONFIGURATION: '知识空间配置不可用，请检查配置文件。',
  CONFLICT: '创建过程发生并发冲突，请刷新知识空间状态后核对，不会自动重试覆盖。',
  IO_ERROR: '写入未完成，请检查磁盘与访问权限；已有内容未被覆盖。',
  FILE_NOT_FOUND: '目标路径不存在，请检查后重试。',
};

/**
 * Structured copy for create/open Space actions. The raw diagnostic message
 * stays in `detail` for the controlled log sink and is never rendered.
 */
export function describeSetupFailure(result = {}, { create = true } = {}) {
  const code = clean(result.error_code);
  const detail = actionDetail(result);
  if (code && SETUP_CODE_COPY[code]) {
    return { message: SETUP_CODE_COPY[code], detail: withCode(code, detail ?? ''), code };
  }
  if (clean(result.status) === 'conflict' || clean(result.conflict_kind)) {
    return { message: '知识空间状态发生冲突，当前未进行任何覆盖；请刷新后核对。', detail, code: code || null };
  }
  return {
    message: create
      ? '创建知识空间未完成，请检查路径和权限后重试。'
      : '打开知识空间未完成，请检查目录是否属于同一知识空间。',
    detail,
    code: code || null,
  };
}

/** Copy for the authoritative initialization-state card and banners. */
export function initializationStateCopy(status = {}) {
  const state = clean(status?.initialization_state);
  if (state === 'initialized_enabled') {
    return { title: '知识空间已启用', desc: '当前使用 MindSpace 作为知识后端。' };
  }
  if (state === 'initialized_disabled') {
    return { title: '已找到知识空间', desc: '知识空间已经创建，但尚未启用为当前记忆后端。' };
  }
  if (state === 'initialization_incomplete') {
    return {
      title: '知识空间初始化未完成',
      desc: '已有知识空间？请选择「打开已有知识空间」，指定原状态目录。若创建时中断，可恢复初始化，已有内容不会被删除。',
    };
  }
  if (state === 'invalid_or_inaccessible') {
    const code = clean(status?.error_code);
    return {
      title: '无法打开知识空间',
      desc: (code && ERROR_CODE_COPY[code]) || '知识空间状态暂时无法读取。请检查目录权限或选择有效的知识空间。',
    };
  }
  if (state === 'uninitialized') {
    return { title: '知识空间尚未初始化', desc: '创建新知识空间，或打开已有知识空间。' };
  }
  return null;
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

function actionKeyOf(result = {}, title = '') {
  const action = clean(result.action);
  if (action) return action;
  if (/保存/.test(title)) return 'update_note';
  if (/重命名.*文件夹/.test(title)) return 'rename_directory';
  if (/重命名/.test(title)) return 'rename_node';
  if (/移动.*文件夹/.test(title)) return 'move_directory';
  if (/移动/.test(title)) return 'move_node';
  if (/删除.*文件夹/.test(title)) return 'delete_directory';
  if (/删除/.test(title)) return 'delete_node';
  if (/恢复最近删除|回收站/.test(title)) return 'restore_trash';
  if (/新建.*笔记/.test(title)) return 'create_note';
  if (/新建.*文件夹/.test(title)) return 'create_directory';
  if (/历史版本/.test(title)) return 'restore_revision';
  if (/OCR|视觉/.test(title)) return 'visual';
  return '';
}

function effectFor(result = {}, fallback = '') {
  const action = clean(result.action);
  return ACTION_EFFECT_COPY[action] ?? fallback;
}

/**
 * Describe a settled MindSpace action result using its typed status and
 * error_code. `detail` stays diagnostic-only for the controlled log sink.
 */
export function describeActionResult(label, result = {}) {
  const title = clean(label) || '操作';
  const status = clean(result.status);
  const detail = actionDetail(result);
  const action = actionKeyOf(result, title);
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
  if (status === 'conflicted' || clean(result.conflict_kind)) {
    return {
      tone: 'warning',
      message: ACTION_CONFLICT_COPY[action] ?? `${title}未应用：内容已发生变化，未覆盖任何一方；请基于最新内容处理。`,
      detail,
    };
  }
  const code = clean(result.error_code);
  if (code === 'PERMISSION_DENIED') {
    return {
      tone: 'error',
      message: ACTION_PERMISSION_COPY[action] ?? `${title}未完成：没有访问权限，未改动任何文件。`,
      detail: withCode(code, detail ?? ''),
    };
  }
  if (code && code !== 'INTERNAL_ERROR' && ERROR_CODE_COPY[code]) {
    const effect = ACTION_EFFECT_COPY[action] ?? '未改动任何内容。';
    return {
      tone: 'error',
      message: `${title}未完成：${ERROR_CODE_COPY[code]}。${effect}`,
      detail: withCode(code, detail ?? ''),
    };
  }
  if (status === 'rejected') {
    return {
      tone: 'error',
      message: `${title}未执行：请求被拒绝，没有修改任何内容。`,
      detail,
    };
  }
  if (ACTION_FAILURE_COPY[action]) {
    return { tone: 'error', message: ACTION_FAILURE_COPY[action], detail };
  }
  const effect = effectFor(result, '');
  return { tone: 'error', message: `${title}未完成。${effect}`, detail };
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
  return PARSE_STATUS_LABELS[key] ?? '状态未知';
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
    return { tone: 'warning', message: '资料未能完成解析，可尝试重新解析。', detail };
  }
  return { tone: 'info', message: `解析状态：${parseStatusLabel(status)}`, detail };
}

/** Derive the unified save state shown in the toolbar/status/banner. */
export function noteSaveUiState(note = {}) {
  if (note.recovering) {
    return {
      state: 'recovering',
      key: 'recovering',
      label: note.recovering === 'save' ? '正在确认保存状态…' : '正在恢复草稿…',
      tone: 'warning',
      persistent: true,
    };
  }
  if (note.conflict) {
    return { state: 'conflict', key: 'conflict', label: '保存冲突 · 草稿保留', tone: 'warning', persistent: true };
  }
  if (note.saving) {
    return { state: 'saving', key: 'saving', label: '正在保存…', tone: 'warning', persistent: false };
  }
  if (note.saveError) {
    return note.saveUnknown
      ? { state: 'unknown_result', key: 'unknown', label: '保存结果未知', tone: 'error', persistent: true }
      : { state: 'save_failed', key: 'error', label: '保存失败', tone: 'error', persistent: true };
  }
  if (note.detail?.content_truncated) {
    return { state: 'read_only', key: 'readonly', label: '只读', tone: 'muted', persistent: true };
  }
  if (note.dirty) {
    return { state: 'dirty', key: 'dirty', label: '未保存', tone: 'warning', persistent: true };
  }
  return { state: 'saved', key: 'saved', label: '已保存', tone: 'ok', persistent: false };
}

const SAVE_FAILURE_COPY = {
  PERMISSION_DENIED: '无法保存到该位置，请检查访问权限。当前修改仍保留。',
  INVALID_INPUT: '保存失败：内容不符合规则。当前修改仍保留。',
  SECRET_DETECTED: '保存失败：内容中检测到密钥，未写入文件。当前修改仍保留。',
  FILE_NOT_FOUND: '笔记文件已移动或删除，保存未执行。当前修改仍保留。',
  NOT_FOUND: '笔记已不在当前空间中，保存未执行。当前修改仍保留。',
  BUSY: '知识服务正忙，保存未完成。当前修改仍保留，请稍后重试。',
  INDEX_UNAVAILABLE: '知识索引暂不可用，保存未完成。当前修改仍保留。',
  CONFLICT: '内容已发生变化，未覆盖任何一方。当前修改仍保留。',
  IO_ERROR: '文件写入未完成，当前修改仍保留。请检查磁盘与访问权限。',
};

/**
 * Copy for a failed or unconfirmed save. Never returns raw backend text.
 * `detail` is diagnostic-only.
 */
export function describeSaveFailure(input, { unknown = false } = {}) {
  const detail = rawDetail(input);
  if (unknown) {
    return {
      message: '保存结果尚未确认：连接中断或超时。当前修改仍保留，系统不会自动重试覆盖；请确认保存状态。',
      detail,
      code: clean(input?.code ?? input?.kind) || null,
      unknown: true,
    };
  }
  const code = clean(input?.error_code ?? input?.code ?? input?.kind);
  if (code && SAVE_FAILURE_COPY[code]) {
    return { message: SAVE_FAILURE_COPY[code], detail: withCode(code, detail), code, unknown: false };
  }
  if (code === 'not_sent') {
    return { message: '连接已中断，保存请求未发送。当前修改仍保留。', detail, code, unknown: false };
  }
  if (code === 'outcome_unknown' || input?.outcome === 'unknown') {
    return {
      message: '保存结果尚未确认：连接中断，运行时未确认是否写入。当前修改仍保留，系统不会自动重试覆盖。',
      detail,
      code,
      unknown: true,
    };
  }
  if (input?.kind === 'closed') {
    return { message: '应用正在关闭，保存未完成。当前修改仍保留。', detail, code: 'closed', unknown: false };
  }
  return { message: '保存失败，当前修改仍保留。请稍后重试。', detail, code: code || null, unknown: false };
}

/** Friendly copy for a failed file/action dialog line. */
export function describeActionFailure(result = {}, { label = '操作' } = {}) {
  const summary = describeActionResult(label, result);
  return summary.message;
}

/** Friendly copy for a transport/bridge failure that never reached a result. */
export function describeTransportFailure(label, error = {}) {
  const title = clean(label) || '操作';
  const friendly = localizeRuntimeError(error, { context: 'action' });
  const kind = clean(error?.kind ?? error?.code);
  const outcome = clean(error?.outcome);
  const detail = friendly.detail || rawDetail(error) || null;
  if (kind === 'not_sent' || outcome === 'unsent') {
    return { message: `${title}未发送：连接已中断，请重新连接后再试。`, detail, unknown: false };
  }
  if (kind === 'closed') {
    return { message: `${title}未完成：应用正在关闭，未发送任何写操作。`, detail, unknown: false };
  }
  if (kind === 'rejected') {
    return { message: `${title}未执行：请求被拒绝，没有修改任何内容。`, detail, unknown: false };
  }
  if (kind === 'outcome_unknown' || outcome === 'unknown' || error?.timeout) {
    return { message: `${title}结果未知：未收到运行时确认，系统不会自动重放；请确认当前状态后再试。`, detail, unknown: true };
  }
  if (friendly.code && friendly.code !== 'failed' && friendly.code !== 'transport') {
    return { message: `${title}未完成：${friendly.message}`, detail, unknown: false };
  }
  return { message: `${title}未完成，结果尚未确认；已刷新当前状态，请确认后再操作。`, detail, unknown: true };
}

/** True when a value is safe to render as user-facing copy (no raw codes). */
export function isUserSafeErrorCode(value) {
  return Object.prototype.hasOwnProperty.call(ERROR_CODE_COPY, clean(value));
}
