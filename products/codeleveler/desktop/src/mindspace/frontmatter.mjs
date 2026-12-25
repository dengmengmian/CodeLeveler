// Lossless Markdown frontmatter inspection and line-level editing.
//
// The raw Markdown string is the single document truth. YAML parsing is used
// only to validate and project values; every edit replaces the smallest raw
// span so untouched bytes (comments, order, quotes, CRLF, nested structures)
// remain identical. Runtime's serde_yaml emits block sequences at column 0,
// which are valid YAML and must be accepted here.
import { parseYaml } from '../vendor/markdown-deps.mjs';

export const FRONTMATTER_VIEW_BODY = 'body';
export const FRONTMATTER_VIEW_SOURCE = 'source';
export const FRONTMATTER_VIEW_SOURCE_FIELD = 'source_field';

const MANAGED_PREFIX = 'mkp_';
const MANAGED_LABELS = {
  mkp_version: '版本',
  mkp_space: 'Space',
  mkp_node: '节点',
  mkp_type: '类型',
  mkp_title: '标题',
  mkp_status: '状态',
  mkp_created: '创建',
  mkp_updated: '更新',
  mkp_valid_from: '生效',
  mkp_valid_until: '失效',
  mkp_trust: '信任',
  mkp_sources: '来源',
  mkp_relations: '关系',
  mkp_tags: '标签',
  mkp_aliases: '别名',
};

// Every `mkp_*` field is runtime-managed metadata. Hidden from ordinary UI
// (including source mode) and rejected by the ordinary field mutation path;
// only protocol commands, reconcile and title sync maintain these values.
export function isManagedField(fieldOrKey) {
  const key = typeof fieldOrKey === 'string' ? fieldOrKey : fieldOrKey?.key;
  return Boolean(key && key.startsWith(MANAGED_PREFIX));
}

export function isHiddenManagedField(fieldOrKey) {
  return isManagedField(fieldOrKey);
}

const SUMMARY_MANAGED_KEYS = [
  'mkp_type', 'mkp_status', 'mkp_tags', 'mkp_sources', 'mkp_relations', 'mkp_aliases',
];

export function lineEndOf(text, index) {
  const newline = text.indexOf('\n', index);
  return newline < 0 ? text.length : newline;
}

export function stripCr(line) {
  return line.endsWith('\r') ? line.slice(0, -1) : line;
}

/** Locate a leading `---` frontmatter block using the same line rules as the runtime. */
export function locateFrontmatter(text) {
  const raw = String(text ?? '');
  const firstNewline = raw.indexOf('\n');
  if (firstNewline < 0) {
    if (stripCr(raw) === '---') {
      return { kind: 'unclosed', start: 0, openLineEnd: raw.length, end: raw.length, bodyStart: raw.length, yaml: '' };
    }
    return { kind: 'none' };
  }
  if (stripCr(raw.slice(0, firstNewline)) !== '---') return { kind: 'none' };
  const openLineEnd = firstNewline + 1;
  let cursor = openLineEnd;
  while (cursor <= raw.length) {
    const lineStop = lineEndOf(raw, cursor);
    const afterLine = lineStop < raw.length ? lineStop + 1 : raw.length;
    if (stripCr(raw.slice(cursor, lineStop)) === '---') {
      return {
        kind: 'present',
        start: 0,
        openLineEnd,
        closeLineStart: cursor,
        closeLineEnd: lineStop,
        end: lineStop,
        bodyStart: afterLine,
        yaml: raw.slice(openLineEnd, cursor),
      };
    }
    if (lineStop >= raw.length) break;
    cursor = afterLine;
  }
  return {
    kind: 'unclosed', start: 0, openLineEnd, end: raw.length, bodyStart: raw.length,
    yaml: raw.slice(openLineEnd),
  };
}

function noFrontmatter() {
  return {
    hasFrontmatter: false, valid: true, error: null, errorMessage: null,
    start: 0, openLineEnd: 0, end: 0, bodyStart: 0, raw: '', yaml: '',
    fields: [], managed: [], custom: [], yamlFields: {}, located: { kind: 'none' },
  };
}

function findCommentIndex(value) {
  let quote = null;
  let escape = false;
  for (let index = 0; index < value.length; index += 1) {
    const char = value[index];
    if (quote === '"') {
      if (escape) escape = false;
      else if (char === '\\') escape = true;
      else if (char === '"') quote = null;
      continue;
    }
    if (quote === "'") {
      if (char === "'") {
        if (value[index + 1] === "'") index += 1;
        else quote = null;
      }
      continue;
    }
    if (char === '"' || char === "'") { quote = char; continue; }
    if (char === '#' && (index === 0 || /\s/.test(value[index - 1]))) return index;
  }
  return -1;
}

function parseKeyLine(line) {
  if (!line || /^\s/.test(line) || /^#/.test(line) || /^-(\s|$)/.test(line)) return null;
  let quote = null;
  let escape = false;
  for (let index = 0; index < line.length; index += 1) {
    const char = line[index];
    if (quote === '"') {
      if (escape) escape = false;
      else if (char === '\\') escape = true;
      else if (char === '"') quote = null;
      continue;
    }
    if (quote === "'") {
      if (char === "'") {
        if (line[index + 1] === "'") index += 1;
        else quote = null;
      }
      continue;
    }
    if (char === '"' || char === "'") { quote = char; continue; }
    if (char === ':' && (index + 1 === line.length || /[\s]/.test(line[index + 1]))) {
      const rawKey = line.slice(0, index).trim();
      if (!rawKey) return null;
      let key = rawKey;
      if (key.startsWith('"') && key.endsWith('"') && key.length >= 2) {
        try { key = JSON.parse(key); } catch { key = key.slice(1, -1); }
      } else if (key.startsWith("'") && key.endsWith("'") && key.length >= 2) {
        key = key.slice(1, -1).replace(/''/g, "'");
      }
      if (!key.trim()) return null;
      return { key: key.trim(), colonIndex: index };
    }
  }
  return null;
}

function scanTopLevelFields(raw, located) {
  if (located.kind === 'none') return [];
  const yaml = located.yaml;
  const base = located.openLineEnd;
  const lines = [];
  let pos = 0;
  while (pos <= yaml.length) {
    const eol = yaml.indexOf('\n', pos);
    const lineStop = eol < 0 ? yaml.length : eol;
    const lineWithCr = yaml.slice(pos, lineStop);
    const hasCr = lineWithCr.endsWith('\r');
    const line = hasCr ? lineWithCr.slice(0, -1) : lineWithCr;
    lines.push({
      start: pos, stop: lineStop, lineEnd: lineStop - (hasCr ? 1 : 0), line, next: eol < 0 ? yaml.length + 1 : eol + 1,
    });
    if (eol < 0) break;
    pos = eol + 1;
  }

  const fields = [];
  let index = 0;
  while (index < lines.length) {
    const current = lines[index];
    if (!current.line.trim() || /^\s/.test(current.line) || /^-(\s|$)/.test(current.line) || /^#/.test(current.line)) {
      index += 1;
      continue;
    }
    const parsedKey = parseKeyLine(current.line);
    if (!parsedKey) { index += 1; continue; }
    const { key, colonIndex } = parsedKey;
    const afterColon = current.line.slice(colonIndex + 1);
    const leading = /^[ \t]*/.exec(afterColon)?.[0] ?? '';
    const restRaw = afterColon.slice(leading.length);
    const valueStartInLine = colonIndex + 1 + leading.length;
    const commentIndex = findCommentIndex(restRaw);
    const cleanRest = (commentIndex >= 0 ? restRaw.slice(0, commentIndex) : restRaw).trimEnd();
    const rawValue = cleanRest.trim();
    let style = 'plain';
    if (rawValue.startsWith('"') && rawValue.endsWith('"') && rawValue.length >= 2) style = 'double';
    else if (rawValue.startsWith("'") && rawValue.endsWith("'") && rawValue.length >= 2) style = 'single';
    const flowArray = rawValue.startsWith('[') && rawValue.endsWith(']');
    const flowMapping = rawValue.startsWith('{') && rawValue.endsWith('}');
    const blockScalar = /^[|>][+-]?\d?(?:\s+#.*)?$/.test(rawValue);
    const lineStartAbs = base + current.start;
    const lineEndAbs = base + current.lineEnd;
    const colonAbs = lineStartAbs + colonIndex;
    const valueStartAbs = lineStartAbs + valueStartInLine;
    const valueEndAbs = valueStartAbs + rawValue.length;
    let lastConsumed = current;
    let cursor = index + 1;
    let multiline = false;
    let nested = false;
    while (cursor < lines.length) {
      const next = lines[cursor];
      if (!next.line.trim()) { cursor += 1; continue; }
      const isTopLevelKey = parseKeyLine(next.line) !== null;
      const isSequenceContinuation = /^-(\s|$)/.test(next.line);
      const isIndented = /^[ \t]/.test(next.line);
      if (isTopLevelKey && !multiline && !blockScalar) break;
      if (!isIndented && !isSequenceContinuation) break;
      multiline = true;
      if (isSequenceContinuation) {
        nested = true;
      } else if (blockScalar && !/^\s*[-\w"'][^:]*:\s/.test(next.line)) {
        // Indented text under | or > is multiline content, not a nested mapping.
      } else if (/^\s*-(\s|$)/.test(next.line) || /^\s*[-\w"'][^:]*:(\s|$)/.test(next.line) || /^-\s*[-\w"'][^:]*:/.test(next.line)) {
        nested = true;
      }
      lastConsumed = next;
      cursor += 1;
    }
    const fieldEndAbs = base + lastConsumed.lineEnd;
    const field = {
      key,
      label: MANAGED_LABELS[key] ?? key,
      managed: key.startsWith(MANAGED_PREFIX),
      lineStart: lineStartAbs,
      lineEnd: lineEndAbs,
      lineEndWithBreak: base + lastConsumed.stop,
      fieldEnd: fieldEndAbs,
      colon: colonAbs,
      valueStart: valueStartAbs,
      valueEnd: valueEndAbs,
      rawValue,
      style,
      multiline,
      nested,
      blockScalar,
      flowArray,
      flowMapping,
      hasComment: commentIndex >= 0,
      valueKind: 'scalar',
      kind: 'scalar',
      count: 0,
      valuePreview: '',
      value: undefined,
      editable: false,
    };
    fields.push(field);
    index = cursor;
  }
  return fields;
}

function hasBracketMismatch(yaml) {
  const stack = [];
  let quote = null;
  let escape = false;
  for (let index = 0; index < yaml.length; index += 1) {
    const char = yaml[index];
    if (quote === '"') {
      if (escape) escape = false;
      else if (char === '\\') escape = true;
      else if (char === '"') quote = null;
      continue;
    }
    if (quote === "'") {
      if (char === "'") {
        if (yaml[index + 1] === "'") index += 1;
        else quote = null;
      }
      continue;
    }
    if (char === '"' || char === "'") { quote = char; continue; }
    if (char === '#' && (index === 0 || /\s/.test(yaml[index - 1]))) {
      const newline = yaml.indexOf('\n', index);
      if (newline < 0) break;
      index = newline;
      continue;
    }
    if (char === '[' || char === '{') stack.push(char);
    else if (char === ']' || char === '}') {
      const open = stack.pop();
      if ((char === ']' && open !== '[') || (char === '}' && open !== '{')) return true;
      if (!stack.length) continue;
    }
  }
  return false;
}

function mapYamlError(error, yaml = '') {
  const code = String(error?.code ?? '');
  const message = String(error?.message ?? '');
  const firstLine = message.split('\n')[0].replace(/\s+at line \d+, column \d+:?$/, '');
  if (code === 'DUPLICATE_KEY' || /unique|duplicate/i.test(message)) {
    return { error: 'duplicate_key', errorMessage: 'Frontmatter 中存在重复字段。' };
  }
  if (code === 'TAB_AS_INDENT' || /tab.*indent|indentation.*tab/i.test(message)) {
    return { error: 'tab_indent', errorMessage: 'Frontmatter 缩进使用了 Tab，YAML 无法安全解析。' };
  }
  if (code === 'MISSING_CHAR' && /quote/i.test(message)) {
    return { error: 'unclosed_quote', errorMessage: 'Frontmatter 中存在未闭合的引号。' };
  }
  if (/flow/i.test(message) || /\[|\{/.test(message)) {
    if (hasBracketMismatch(yaml) || /Expected ',' or '\]'|Expected ',' or '\}'/.test(message) || /closing.*(bracket|brace)/i.test(message)) {
      return { error: 'bracket_mismatch', errorMessage: 'Frontmatter 中的括号不匹配。' };
    }
    if (/flow|bracket|collection/i.test(message)) {
      return { error: 'unclosed_flow', errorMessage: 'Frontmatter 中的集合括号未闭合。' };
    }
  }
  return { error: 'invalid_line', errorMessage: `Frontmatter 不是有效的 YAML 映射：${firstLine}` };
}

function previewForValue(field, value, lineCount = 0) {
  if (Array.isArray(value)) {
    field.kind = 'sequence';
    field.valueKind = 'sequence';
    field.count = value.length;
    if (value.every(item => item === null || ['string', 'number', 'boolean'].includes(typeof item))) {
      const items = value.map(item => item === null ? '' : String(item));
      field.valuePreview = items.length <= 3 ? items.join('、') : `${items.length} 项`;
    } else {
      field.valuePreview = `${value.length} 项`;
    }
    return;
  }
  if (value && typeof value === 'object') {
    field.kind = 'mapping';
    field.valueKind = 'mapping';
    field.count = Object.keys(value).length;
    field.valuePreview = `${field.count} 项映射`;
    return;
  }
  if (field.blockScalar || (typeof value === 'string' && value.includes('\n')) || (field.multiline && field.nested)) {
    field.kind = 'multiline';
    field.valueKind = 'block';
    field.count = lineCount;
    field.valuePreview = lineCount ? `多行文本（${lineCount} 行）` : '多行文本';
    return;
  }
  if (value === null || value === undefined || value === '') {
    if (field.multiline || field.nested) {
      field.kind = 'mapping';
      field.valueKind = 'nested';
      field.valuePreview = '嵌套结构';
      return;
    }
    field.kind = 'empty';
    field.valueKind = 'empty';
    field.valuePreview = '';
    return;
  }
  field.kind = 'scalar';
  field.valueKind = 'scalar';
  field.valuePreview = String(value);
}

function parseFrontmatterBody(raw, located) {
  if (located.kind === 'none') return noFrontmatter();
  if (located.kind === 'unclosed') {
    const fields = scanTopLevelFields(raw, located);
    for (const field of fields) {
      field.value = undefined;
      field.valuePreview = field.rawValue;
      field.kind = 'unparsed';
      field.editable = false;
    }
    return {
      hasFrontmatter: true, valid: false, error: 'unclosed',
      errorMessage: 'Frontmatter 缺少结束的 --- 行。',
      start: 0, openLineEnd: located.openLineEnd, end: located.end, bodyStart: located.bodyStart,
      raw: raw.slice(0, located.bodyStart), yaml: located.yaml,
      fields,
      managed: fields.filter(field => field.managed),
      custom: fields.filter(field => !field.managed),
      yamlFields: {}, located,
    };
  }
  let yamlFields = {};
  let valid = true;
  let error = null;
  let errorMessage = null;
  try {
    const parsed = located.yaml.trim() ? parseYaml(located.yaml, { prettyErrors: false }) : {};
    if (parsed === null || parsed === undefined) yamlFields = {};
    else if (Object.prototype.toString.call(parsed) === '[object Object]') yamlFields = parsed;
    else {
      valid = false;
      error = 'invalid_line';
      errorMessage = 'Frontmatter 必须是 key: value 映射。';
    }
  } catch (parseError) {
    valid = false;
    ({ error, errorMessage } = mapYamlError(parseError, located.yaml));
  }
  const fields = scanTopLevelFields(raw, located);
  if (valid) {
    const lineCounts = new Map();
    const yamlLines = located.yaml.split('\n');
    for (const field of fields) {
      field.value = yamlFields[field.key];
      const startLine = raw.slice(located.openLineEnd, field.lineStart).split('\n').length - 1;
      const endLine = raw.slice(located.openLineEnd, field.fieldEnd).split('\n').length - 1;
      lineCounts.set(field.key, Math.max(0, endLine - startLine));
      previewForValue(field, field.value, lineCounts.get(field.key));
      if (field.managed) field.editable = false;
      else if (field.multiline || field.nested || field.blockScalar || field.flowMapping) field.editable = false;
      else if (field.rawValue.startsWith('{')) field.editable = false;
      else field.editable = true;
    }
  } else {
    for (const field of fields) {
      field.value = undefined;
      field.valuePreview = field.rawValue;
      field.kind = 'unparsed';
      field.editable = false;
    }
  }
  return {
    hasFrontmatter: true,
    valid,
    error,
    errorMessage,
    start: 0,
    openLineEnd: located.openLineEnd,
    end: located.end,
    bodyStart: located.bodyStart,
    raw: raw.slice(0, located.bodyStart),
    yaml: located.yaml,
    fields,
    managed: fields.filter(field => field.managed),
    custom: fields.filter(field => !field.managed),
    yamlFields,
    located,
  };
}

/**
 * Parse frontmatter read-only. Offsets are exact offsets into the raw document
 * so callers never need to serialize YAML back into Markdown.
 */
export function parseFrontmatter(text) {
  const raw = String(text ?? '');
  return parseFrontmatterBody(raw, locateFrontmatter(raw));
}

export function headingLineAfter(text, bodyStart) {
  const raw = String(text ?? '');
  let pos = bodyStart;
  while (pos <= raw.length) {
    const end = lineEndOf(raw, pos);
    const line = stripCr(raw.slice(pos, end));
    if (line.trim()) {
      if (/^#\s+/.test(line)) {
        return {
          start: pos,
          end,
          fullEnd: end < raw.length ? end + 1 : end,
          text: line.replace(/^#\s+/, '').replace(/\s+#+\s*$/, '').trim(),
          line,
        };
      }
      return null;
    }
    if (end >= raw.length) break;
    pos = end + 1;
  }
  return null;
}

export function getTitle(text, fallback = '未命名笔记') {
  const raw = String(text ?? '');
  const fm = parseFrontmatter(raw);
  const h1 = headingLineAfter(raw, fm.bodyStart);
  if (h1?.text) return h1.text;
  if (typeof fm.yamlFields?.mkp_title === 'string' && fm.yamlFields.mkp_title.trim()) return fm.yamlFields.mkp_title.trim();
  if (typeof fm.yamlFields?.title === 'string' && fm.yamlFields.title.trim()) return fm.yamlFields.title.trim();
  return fallback;
}

/** Return the editable spans and body content used by reading and editing. */
export function readingParts(text) {
  const raw = String(text ?? '');
  const fm = parseFrontmatter(raw);
  const title = getTitle(raw);
  const h1 = headingLineAfter(raw, fm.bodyStart);
  const bodyStart = h1 ? h1.fullEnd : fm.bodyStart;
  return { raw, fm, title, h1, body: raw.slice(bodyStart), bodyStart };
}

export function frontmatterCounts(text) {
  const fm = parseFrontmatter(text);
  return { total: fm.fields.length, managed: fm.managed.length, custom: fm.custom.length, valid: fm.valid, has: fm.hasFrontmatter };
}

function quoteToken(style, input) {
  const value = typeof input === 'string' ? input : String(input ?? '');
  if (value === '') return '""';
  if (style === 'single') return `'${value.replace(/'/g, "''")}'`;
  if (style === 'double') return JSON.stringify(value);
  const reserved = /^(?:true|false|null|~|yes|no|on|off|-?\d+(?:\.\d+)?)$/i;
  if (reserved.test(value)) return JSON.stringify(value);
  if (/^[\p{L}\p{N}_][^:#\n\r\t]*$/u.test(value) && !/\s$/.test(value) && !/:(\s|$)/.test(value)) return value;
  return JSON.stringify(value);
}

function flowArrayToken(input) {
  let items;
  if (Array.isArray(input)) items = input.map(item => String(item ?? '').trim()).filter(Boolean);
  else {
    const text = String(input ?? '').trim();
    if (text.startsWith('[') && text.endsWith(']')) {
      try {
        const parsed = parseYaml(`items: ${text}`);
        items = Array.isArray(parsed?.items) ? parsed.items.map(item => String(item ?? '')) : null;
      } catch { throw new Error('数组格式无效，请使用 [a, b] 形式'); }
      if (!items) throw new Error('数组格式无效，请使用 [a, b] 形式');
    } else {
      items = text.split(/[,，]/).map(item => item.trim()).filter(Boolean);
    }
  }
  const token = (item) => {
    const value = String(item ?? '');
    if (!value) return '""';
    if (/^[\p{L}\p{N}_][^,:#[\]{}\n\r\t]*$/u.test(value)) return value;
    return JSON.stringify(value);
  };
  return `[${items.map(token).join(', ')}]`;
}

function replaceFieldValue(raw, field, token) {
  let insertAt = field.valueStart;
  let replacement = token;
  if (field.valueStart === field.valueEnd) {
    const nextChar = raw.slice(field.colon + 1, field.colon + 2);
    if (nextChar !== ' ' && nextChar !== '\t') replacement = ` ${token}`;
  }
  const next = raw.slice(0, insertAt) + replacement + raw.slice(field.valueEnd);
  return next;
}

/** Replace one custom top-level string array field (supports both YAML block lists and flow arrays). */
export function updateFrontmatterList(text, key, items) {
  const raw = String(text ?? '');
  const fm = parseFrontmatter(raw);
  if (!fm.hasFrontmatter) throw new Error('当前笔记没有 Frontmatter');
  if (!fm.valid) throw new Error('Frontmatter 无法解析，请先在完整源码模式修复');
  const field = fm.fields.find(item => item.key === key);
  if (!field) throw new Error(`字段 ${key} 不存在`);
  if (field.managed) throw new Error('系统元数据只读，不能通过属性或源码编辑修改');
  const cleaned = (Array.isArray(items) ? items : String(items ?? '').split(/[,，]/))
    .map(v => String(v ?? '').trim())
    .filter(Boolean);
  const eol = raw.includes('\r\n') ? '\r\n' : '\n';
  let replacement;
  if (field.flowArray || cleaned.length === 0) {
    replacement = `${field.key}: ${flowArrayToken(cleaned)}`;
  } else {
    const quoteItem = item => (/^[\p{L}\p{N}_][^,:#[\]{}\n\r\t]*$/u.test(item) ? item : JSON.stringify(item));
    replacement = `${field.key}:${eol}${cleaned.map(item => `  - ${quoteItem(item)}`).join(eol)}`;
  }
  const next = raw.slice(0, field.lineStart) + replacement + raw.slice(field.fieldEnd);
  const check = parseFrontmatter(next);
  if (!check.valid) throw new Error('修改后的 Frontmatter 无法解析，已保留原内容');
  return next;
}

/** Replace one custom top-level scalar or single-line flow array field. */
export function updateFrontmatterField(text, key, input) {
  const raw = String(text ?? '');
  const fm = parseFrontmatter(raw);
  if (!fm.hasFrontmatter) throw new Error('当前笔记没有 Frontmatter');
  if (!fm.valid) throw new Error('Frontmatter 无法解析，请先在完整源码模式修复');
  const field = fm.fields.find(item => item.key === key);
  if (!field) throw new Error(`字段 ${key} 不存在`);
  if (field.managed) throw new Error('系统元数据只读，不能通过属性或源码编辑修改');
  if (!field.editable) throw new Error('该值需要完整源码模式编辑');
  if (field.multiline || field.nested) throw new Error('该值需要完整源码模式编辑');
  const token = field.flowArray ? flowArrayToken(input) : quoteToken(field.style, input);
  const next = replaceFieldValue(raw, field, token);
  const check = parseFrontmatter(next);
  if (!check.valid) throw new Error('修改后的 Frontmatter 无法解析，已保留原内容');
  const updated = check.fields.find(item => item.key === key);
  if (!updated) throw new Error('修改后字段丢失，已保留原内容');
  return next;
}

/** Replace the leading H1 and keep the managed mkp_title value in sync. */
export function updateTitle(text, newTitle) {
  const raw = String(text ?? '');
  const title = String(newTitle ?? '').replace(/\r?\n/g, ' ').trim();
  if (!title) throw new Error('标题不能为空');
  const fm = parseFrontmatter(raw);
  if (fm.hasFrontmatter && !fm.valid) throw new Error('Frontmatter 无法解析，请先在完整源码模式修复');
  let next = raw;
  const h1 = headingLineAfter(next, fm.bodyStart);
  if (h1) {
    const carriageReturn = next.slice(h1.start, h1.end).endsWith('\r') ? '\r' : '';
    next = next.slice(0, h1.start) + `# ${title}${carriageReturn}` + next.slice(h1.end);
  } else {
    const eol = next.includes('\r\n') ? '\r\n' : '\n';
    const prefix = next.slice(0, fm.bodyStart);
    let suffix = next.slice(fm.bodyStart);
    suffix = suffix.replace(/^(?:\r?\n)+/, '');
    const separator = suffix ? eol : '';
    next = `${prefix}# ${title}${eol}${separator}${suffix}`;
  }
  const after = parseFrontmatter(next);
  const field = after.fields.find(item => item.key === 'mkp_title');
  if (field && !field.multiline && !field.nested && !field.flowArray && !field.flowMapping) {
    next = replaceFieldValue(next, field, quoteToken(field.style, title));
  }
  const check = parseFrontmatter(next);
  if (check.hasFrontmatter && !check.valid) throw new Error('修改标题后的 Frontmatter 无法解析，已保留原内容');
  return next;
}

function truncateDisplay(value, max = 42) {
  const text = String(value ?? '').replace(/\s+/g, ' ').trim();
  return text.length > max ? `${text.slice(0, max - 1)}…` : text;
}

function kindLabel(field) {
  if (field.kind === 'sequence') return `${field.count} 项`;
  if (field.kind === 'mapping') return `${field.count} 项映射`;
  if (field.kind === 'multiline') return '多行文本';
  if (field.kind === 'empty') return '空';
  return '';
}

function managedDisplay(field) {
  if (['mkp_tags', 'mkp_sources', 'mkp_relations', 'mkp_aliases'].includes(field.key)) {
    if (!field.valuePreview) return '0 项';
    return truncateDisplay(field.valuePreview, 60);
  }
  if (field.key === 'mkp_space' || field.key === 'mkp_node') {
    const value = field.valuePreview;
    return value.length > 16 ? `${value.slice(0, 12)}…` : value;
  }
  return truncateDisplay(field.valuePreview || kindLabel(field));
}

export function displayValue(field) {
  const value = field.value;
  if (field.key === 'mkp_relations' || field.key === 'mkp_sources') {
    return Array.isArray(value) ? `${value.length} 项` : (value == null ? '' : String(value));
  }
  if (field.multiline && typeof value === 'string') return value;
  if (value === null || value === undefined || value === '') {
    if (Array.isArray(value)) return '空列表';
    if (value && typeof value === 'object') return '空映射';
    return '空';
  }
  if (Array.isArray(value)) return value.map(item => item == null ? '' : String(item)).join(', ');
  if (typeof value === 'object') return JSON.stringify(value);
  if (typeof value === 'boolean') return value ? 'true' : 'false';
  return String(value);
}

/** Build the compact property summary shown above folded frontmatter. */
export function summarizeFrontmatter(info) {
  if (!info?.hasFrontmatter) {
    return { hasFrontmatter: false, valid: true, managedCount: 0, customCount: 0, chips: [], text: '' };
  }
  if (!info.valid) {
    return {
      hasFrontmatter: true,
      valid: false,
      managedCount: 0,
      customCount: 0,
      chips: [],
      text: 'Frontmatter 无法解析',
      error: info.error,
      errorMessage: info.errorMessage,
    };
  }
  const managed = info.managed ?? [];
  const custom = info.custom ?? [];
  const chips = [];
  const managedOrdered = [
    ...SUMMARY_MANAGED_KEYS.map(key => managed.find(field => field.key === key)).filter(Boolean),
    ...managed.filter(field => !SUMMARY_MANAGED_KEYS.includes(field.key)),
  ];
  for (const field of managedOrdered.slice(0, 8)) {
    chips.push({
      key: field.key,
      label: MANAGED_LABELS[field.key] ?? field.key.replace(/^mkp_/, ''),
      value: managedDisplay(field),
      managed: true,
      kind: field.kind,
    });
  }
  const customShown = custom.slice(0, 6);
  for (const field of customShown) {
    chips.push({
      key: field.key,
      label: field.key,
      value: truncateDisplay(field.valuePreview || kindLabel(field) || '空', 28),
      managed: false,
      kind: field.kind,
    });
  }
  return {
    hasFrontmatter: true,
    valid: true,
    managedCount: managed.length,
    customCount: custom.length,
    chips,
    hiddenCustomCount: Math.max(0, custom.length - customShown.length),
    text: `MindSpace 元数据 ${managed.length} · 自定义属性 ${custom.length}`,
  };
}

/**
 * Compare the managed metadata contract between a saved baseline and an edited
 * document without serializing YAML. Delimiters and every `mkp_*` field must
 * stay intact; `mkp_title` may change value (inline/title sync) but not
 * disappear. Used by the editor and save paths as a second line of defense.
 */
export function managedMetadataSignature(text, { ignoreValueKeys = [] } = {}) {
  const raw = String(text ?? '');
  const fm = parseFrontmatter(raw);
  const ignore = new Set(ignoreValueKeys);
  const managed = (fm.fields ?? []).filter(field => field.managed).map(field => [
    field.key,
    ignore.has(field.key) ? 'present' : raw.slice(field.lineStart, field.fieldEnd),
  ]);
  return JSON.stringify({
    hasFrontmatter: fm.hasFrontmatter,
    valid: fm.valid,
    opening: fm.hasFrontmatter ? raw.slice(0, fm.openLineEnd) : '',
    closing: fm.located?.kind === 'present' ? raw.slice(fm.located.closeLineStart, fm.end) : '',
    managed,
  });
}

export function sameManagedMetadata(before, after, options = {}) {
  return managedMetadataSignature(before, options) === managedMetadataSignature(after, options);
}

/** Remove managed YAML lines and delimiters for safe read-only diagnostics. */
export function withoutManagedMetadataLines(text) {
  const raw = String(text ?? '');
  const fm = parseFrontmatter(raw);
  if (!fm.hasFrontmatter) return raw;
  const hidden = [];
  if (fm.openLineEnd > 0) hidden.push([0, fm.openLineEnd]);
  if (fm.located?.kind === 'present') hidden.push([fm.located.closeLineStart, Math.min(raw.length, fm.bodyStart)]);
  for (const field of fm.fields ?? []) {
    if (field.managed) hidden.push([field.lineStart, field.lineEndWithBreak ?? field.fieldEnd]);
  }
  const out = [];
  let pos = 0;
  while (pos <= raw.length) {
    const eol = raw.indexOf('\n', pos);
    const stop = eol < 0 ? raw.length : eol;
    const next = eol < 0 ? raw.length + 1 : eol + 1;
    const lineEnd = stop + (eol < 0 ? 0 : 1);
    const inside = hidden.some(([from, to]) => pos < to && lineEnd > from);
    if (!inside) out.push(raw.slice(pos, eol < 0 ? stop : next));
    if (eol < 0) break;
    pos = next;
  }
  return out.join('');
}

/** 1-based line numbers of system metadata and frontmatter delimiters. */
export function managedFrontmatterLineNumbers(text) {
  const raw = String(text ?? '');
  const fm = parseFrontmatter(raw);
  const hidden = new Set();
  if (!fm.hasFrontmatter) return hidden;
  const lineAt = offset => raw.slice(0, Math.max(0, offset)).split('\n').length;
  hidden.add(1);
  if (fm.located?.kind === 'present') hidden.add(lineAt(fm.located.closeLineStart));
  for (const field of fm.fields ?? []) {
    if (!field.managed) continue;
    const start = lineAt(field.lineStart);
    const end = lineAt(Math.max(field.lineStart, field.lineEnd ?? field.fieldEnd));
    for (let number = start; number <= end; number += 1) hidden.add(number);
  }
  return hidden;
}

/** Remove system metadata lines from a proposal diff for ordinary UI display. */
export function sanitizeProposalDiffLines(lines, { baseContent = null, candidateContent = null } = {}) {
  const baseHidden = managedFrontmatterLineNumbers(baseContent ?? '');
  const candidateHidden = managedFrontmatterLineNumbers(candidateContent ?? '');
  const fallbackHidden = text => /^(?:mkp_[a-z0-9_]+:|---\s*$)/.test(String(text ?? ''));
  const hasMap = baseContent != null || candidateContent != null;
  return (lines ?? []).filter(line => {
    if (!line || line.kind === 'truncated') return true;
    if (line.old_line != null && baseHidden.has(line.old_line)) return false;
    if (line.new_line != null && candidateHidden.has(line.new_line)) return false;
    return !(!hasMap && fallbackHidden(line.text));
  });
}
