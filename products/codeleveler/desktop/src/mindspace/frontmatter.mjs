// Read-only Markdown frontmatter inspection for the MindSpace editor.
//
// This module never rewrites YAML: it only reports raw offsets, validated
// top-level fields and a compact summary. The editor keeps the complete raw
// document internally, so folding is a view-only decoration and untouched
// frontmatter bytes (comments, ordering, quotes, unknown fields, CRLF) survive.

export const FRONTMATTER_VIEW_BODY = 'body';
export const FRONTMATTER_VIEW_SOURCE = 'source';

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

const SUMMARY_MANAGED_KEYS = [
  'mkp_type', 'mkp_status', 'mkp_tags', 'mkp_sources', 'mkp_relations', 'mkp_aliases',
];

function noFrontmatter() {
  return {
    hasFrontmatter: false,
    valid: true,
    error: null,
    errorMessage: null,
    start: 0,
    openLineEnd: 0,
    end: 0,
    bodyStart: 0,
    raw: '',
    yaml: '',
    fields: [],
    managed: [],
    custom: [],
  };
}

function frontmatterInfo(raw, located, fields) {
  if (!located) return noFrontmatter();
  const invalid = located.kind === 'unclosed';
  const error = invalid ? 'unclosed' : (fields.valid ? null : fields.error);
  const errorMessage = invalid
    ? 'Frontmatter 缺少结束的 --- 行。'
    : (fields.valid ? null : fields.errorMessage);
  const list = fields.valid ? fields.fields : [];
  return {
    hasFrontmatter: true,
    valid: !invalid && fields.valid,
    error,
    errorMessage,
    start: 0,
    openLineEnd: located.openLineEnd,
    end: located.end,
    bodyStart: located.bodyStart,
    raw: raw.slice(0, located.bodyStart),
    yaml: located.yaml,
    fields: list,
    managed: list.filter(field => field.managed),
    custom: list.filter(field => !field.managed),
  };
}

function lineWithoutCr(line) {
  return line.endsWith('\r') ? line.slice(0, -1) : line;
}

/** Locate a leading `---` frontmatter block using the same line rules as the runtime. */
export function locateFrontmatter(text) {
  const raw = String(text ?? '');
  const firstNewline = raw.indexOf('\n');
  if (firstNewline < 0) {
    if (raw.replace(/\r/g, '') === '---') {
      return { kind: 'unclosed', openLineEnd: raw.length, end: raw.length, bodyStart: raw.length, yaml: '' };
    }
    return { kind: 'none' };
  }
  if (lineWithoutCr(raw.slice(0, firstNewline)) !== '---') return { kind: 'none' };
  const openLineEnd = firstNewline + 1;
  let cursor = openLineEnd;
  while (cursor <= raw.length) {
    const newline = raw.indexOf('\n', cursor);
    const lineStop = newline < 0 ? raw.length : newline;
    const afterLine = newline < 0 ? raw.length : newline + 1;
    if (lineWithoutCr(raw.slice(cursor, lineStop)) === '---') {
      return {
        kind: 'present',
        openLineEnd,
        closeLineStart: cursor,
        end: lineStop,
        bodyStart: afterLine,
        yaml: raw.slice(openLineEnd, cursor),
      };
    }
    if (newline < 0) break;
    cursor = afterLine;
  }
  return { kind: 'unclosed', openLineEnd, end: raw.length, bodyStart: raw.length, yaml: raw.slice(openLineEnd) };
}

function invalidParse(error, message) {
  return { valid: false, error, errorMessage: message, fields: [] };
}

function topLevelKey(line) {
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
    if (char === ':' && (index + 1 === line.length || /\s/.test(line[index + 1]))) {
      const rawKey = line.slice(0, index).trim();
      const rest = line.slice(index + 1);
      if (!rawKey) return null;
      if (/^-\s/.test(rawKey) || rawKey === '-') return null;
      let key = rawKey;
      if (key.startsWith('"') && key.endsWith('"') && key.length >= 2) key = key.slice(1, -1);
      else if (key.startsWith("'") && key.endsWith("'") && key.length >= 2) key = key.slice(1, -1);
      if (!key.trim()) return null;
      return { key: key.trim(), rest };
    }
  }
  return null;
}

function scanFlow(value) {
  const stack = [];
  let quote = null;
  let escape = false;
  for (let index = 0; index < value.length; index += 1) {
    const char = value[index];
    if (quote) {
      if (quote === '"') {
        if (escape) escape = false;
        else if (char === '\\') escape = true;
        else if (char === '"') quote = null;
      } else if (char === "'") {
        if (value[index + 1] === "'") index += 1;
        else quote = null;
      }
      continue;
    }
    if (char === '#' && (index === 0 || /\s/.test(value[index - 1]))) break;
    if (char === '"' || char === "'") { quote = char; continue; }
    if (char === '[' || char === '{') { stack.push(char); continue; }
    if (char === ']' || char === '}') {
      const open = stack.pop();
      if ((char === ']' && open !== '[') || (char === '}' && open !== '{')) {
        return { error: 'bracket_mismatch' };
      }
      if (!stack.length) {
        return { closed: true, trailing: value.slice(index + 1) };
      }
    }
  }
  return { closed: false, stack, quote, escape };
}

function scanQuoted(value, startingQuote) {
  const quote = startingQuote;
  let escape = false;
  for (let index = 1; index < value.length; index += 1) {
    const char = value[index];
    if (quote === '"') {
      if (escape) escape = false;
      else if (char === '\\') escape = true;
      else if (char === '"') return { closed: true, content: value.slice(1, index), trailing: value.slice(index + 1) };
    } else if (char === "'") {
      if (value[index + 1] === "'") index += 1;
      else return { closed: true, content: value.slice(1, index).replace(/''/g, "'"), trailing: value.slice(index + 1) };
    }
  }
  return { closed: false, quote };
}

function stripPlainComment(value) {
  for (let index = 0; index < value.length; index += 1) {
    if (value[index] === '#' && index > 0 && /\s/.test(value[index - 1])) {
      return value.slice(0, index).trim();
    }
  }
  return value.trim();
}

function unquoteScalar(value) {
  const text = String(value ?? '').trim();
  if (text.startsWith('"') && text.endsWith('"') && text.length >= 2) {
    return text.slice(1, -1).replace(/\\(["\\nt])/g, (_, code) => (code === 'n' ? '\n' : code === 't' ? '\t' : code));
  }
  if (text.startsWith("'") && text.endsWith("'") && text.length >= 2) {
    return text.slice(1, -1).replace(/''/g, "'");
  }
  return text;
}

function splitFlowItems(inner) {
  const items = [];
  let current = '';
  let quote = null;
  let escape = false;
  let depth = 0;
  for (let index = 0; index < inner.length; index += 1) {
    const char = inner[index];
    if (quote) {
      current += char;
      if (quote === '"') {
        if (escape) escape = false;
        else if (char === '\\') escape = true;
        else if (char === '"') quote = null;
      } else if (char === "'") {
        if (inner[index + 1] === "'") { current += inner[index + 1]; index += 1; }
        else quote = null;
      }
      continue;
    }
    if (char === '"' || char === "'") { quote = char; current += char; continue; }
    if (char === '[' || char === '{') { depth += 1; current += char; continue; }
    if (char === ']' || char === '}') { depth -= 1; current += char; continue; }
    if (char === ',' && depth === 0) { items.push(current.trim()); current = ''; continue; }
    current += char;
  }
  if (current.trim()) items.push(current.trim());
  return items;
}

function summarizeFlow(value) {
  const list = value.trimStart().startsWith('[');
  const open = list ? '[' : '{';
  const close = list ? ']' : '}';
  let quote = null;
  let escape = false;
  let end = value.length - 1;
  for (let index = 1; index < value.length; index += 1) {
    const char = value[index];
    if (quote) {
      if (quote === '"') {
        if (escape) escape = false;
        else if (char === '\\') escape = true;
        else if (char === '"') quote = null;
      } else if (char === "'") {
        if (value[index + 1] === "'") index += 1;
        else quote = null;
      }
      continue;
    }
    if (char === '"' || char === "'") { quote = char; continue; }
    if (char === close) { end = index; break; }
  }
  const inner = value.slice(value.indexOf(open) + 1, end).trim();
  if (!inner) return { display: list ? '空列表' : '空映射', count: 0 };
  const items = splitFlowItems(inner);
  if (!list) return { display: `${items.length} 项映射`, count: items.length };
  const displayItems = items.map(item => unquoteScalar(item));
  return {
    display: displayItems.length <= 3 ? displayItems.join('、') : `${displayItems.length} 项`,
    count: displayItems.length,
  };
}

function consumeIndented(lines, index) {
  const items = [];
  let cursor = index;
  while (cursor < lines.length) {
    const line = lines[cursor];
    if (!line.trim()) { cursor += 1; continue; }
    if (/^[ \t]*\t/.test(line)) return { error: 'tab_indent', index: cursor + 1 };
    if (!/^[ \t]/.test(line)) break;
    items.push(line);
    cursor += 1;
  }
  return { items, index: cursor };
}

function summarizeBlock(items) {
  if (!items.length) return { kind: 'empty', count: 0, display: '' };
  const trimmed = items.map(line => line.trim());
  const sequence = trimmed.filter(line => line === '-' || line.startsWith('- ')).length;
  const mappings = trimmed.filter(line => /^[^:\n]+:\s/.test(line) || /^[^:\n]+:$/.test(line)).length;
  if (sequence) return { kind: 'sequence', count: sequence, display: sequence <= 3 ? trimmed.filter(line => line.startsWith('-')).map(line => line.slice(1).trim()).filter(Boolean).join('、') || `${sequence} 项` : `${sequence} 项`, };
  if (mappings) return { kind: 'mapping', count: mappings, display: `${mappings} 项映射` };
  return { kind: 'multiline', count: items.length, display: `多行文本（${items.length} 行）` };
}

function parseMapping(yaml) {
  if (!yaml.trim()) return { valid: true, fields: [] };
  const lines = yaml.split(/\r?\n/);
  const fields = [];
  const seen = new Set();
  let index = 0;
  while (index < lines.length) {
    const line = lines[index];
    index += 1;
    if (!line.trim()) continue;
    if (/^[ \t]*\t/.test(line)) return invalidParse('tab_indent', `第 ${index} 行缩进使用了 Tab，YAML 无法安全解析。`);
    if (/^\s*#/.test(line)) continue;
    if (/^\s/.test(line)) return invalidParse('unexpected_indent', `第 ${index} 行出现意外缩进。`);
    const entry = topLevelKey(line);
    if (!entry) return invalidParse('invalid_line', `第 ${index} 行不是有效的 key: value 字段。`);
    const { key, rest } = entry;
    if (seen.has(key)) return invalidParse('duplicate_key', `字段 ${key} 重复出现。`);
    seen.add(key);
    const field = {
      key,
      managed: key.startsWith(MANAGED_PREFIX),
      rawValue: rest.trim(),
      kind: 'empty',
      valuePreview: '',
      count: 0,
    };
    fields.push(field);
    const value = rest.trim();
    if (!value || value.startsWith('#')) {
      const block = consumeIndented(lines, index);
      if (block.error) return invalidParse(block.error, `第 ${block.index} 行缩进使用了 Tab，YAML 无法安全解析。`);
      index = block.index;
      const summary = summarizeBlock(block.items);
      field.kind = summary.kind;
      field.count = summary.count;
      field.valuePreview = summary.display;
      continue;
    }
    if (/^[|>][+-]?\d?(?:\s+#.*)?$/.test(value)) {
      const block = consumeIndented(lines, index);
      if (block.error) return invalidParse(block.error, `第 ${block.index} 行缩进使用了 Tab，YAML 无法安全解析。`);
      index = block.index;
      field.kind = 'multiline';
      field.count = block.items.length;
      field.valuePreview = block.items.length ? `多行文本（${block.items.length} 行）` : '多行文本';
      continue;
    }
    if (value.startsWith('[') || value.startsWith('{')) {
      let buffer = value;
      let scan = scanFlow(buffer);
      if (scan.error) return invalidParse('bracket_mismatch', `字段 ${key} 的括号不匹配。`);
      while (!scan.closed) {
        if (index >= lines.length) {
          return invalidParse(scan.quote ? 'unclosed_quote' : 'unclosed_flow', `字段 ${key} 的${scan.quote ? '引号' : '括号'}未闭合。`);
        }
        buffer += `\n${lines[index]}`;
        index += 1;
        scan = scanFlow(buffer);
        if (scan.error) return invalidParse('bracket_mismatch', `字段 ${key} 的括号不匹配。`);
      }
      const trailing = (scan.trailing ?? '').trim();
      if (trailing && !trailing.startsWith('#')) return invalidParse('trailing_content', `字段 ${key} 的集合后存在无法解析的内容。`);
      const summary = summarizeFlow(buffer);
      field.kind = value.startsWith('[') ? 'sequence' : 'mapping';
      field.count = summary.count;
      field.valuePreview = summary.display;
      continue;
    }
    if (value.startsWith('"') || value.startsWith("'")) {
      const quote = value[0];
      let buffer = value;
      let scan = scanQuoted(buffer, quote);
      while (!scan.closed) {
        if (index >= lines.length) return invalidParse('unclosed_quote', `字段 ${key} 的引号未闭合。`);
        buffer += `\n${lines[index]}`;
        index += 1;
        scan = scanQuoted(buffer, quote);
      }
      const trailing = (scan.trailing ?? '').trim();
      if (trailing && !trailing.startsWith('#')) return invalidParse('trailing_content', `字段 ${key} 的引号后存在无法解析的内容。`);
      const withoutTrailing = trailing ? buffer.slice(0, buffer.length - (scan.trailing ?? '').length).trim() : buffer.trim();
      field.kind = 'scalar';
      field.valuePreview = unquoteScalar(withoutTrailing);
      continue;
    }
    // Plain scalar with optional indented continuation lines.
    const block = consumeIndented(lines, index);
    if (block.error) return invalidParse(block.error, `第 ${block.index} 行缩进使用了 Tab，YAML 无法安全解析。`);
    const continuation = block.items.map(item => item.trim()).filter(Boolean);
    index = block.index;
    field.kind = continuation.length ? 'multiline' : 'scalar';
    field.count = continuation.length;
    field.valuePreview = continuation.length
      ? `${stripPlainComment(value)} 等 ${continuation.length + 1} 行`
      : stripPlainComment(value);
  }
  return { valid: true, fields };
}

/**
 * Parse frontmatter read-only. Offsets are exact offsets into the raw document
 * so callers never need to serialize YAML back into Markdown.
 */
export function parseFrontmatter(text) {
  const raw = String(text ?? '');
  const located = locateFrontmatter(raw);
  if (located.kind === 'none') return noFrontmatter();
  const parsed = located.kind === 'unclosed' ? { valid: false, fields: [] } : parseMapping(located.yaml);
  return frontmatterInfo(raw, located, parsed);
}

function truncateDisplay(value, max = 42) {
  const text = String(value ?? '').replace(/\s+/g, ' ').trim();
  return text.length > max ? `${text.slice(0, max - 1)}…` : text;
}

function kindLabel(field) {
  if (field.kind === 'sequence') return `${field.count} 项`;
  if (field.kind === 'mapping') return `${field.count} 项映射`;
  if (field.kind === 'multiline') return `多行文本`;
  if (field.kind === 'empty') return '空';
  return '';
}

function managedDisplay(field) {
  if (field.key === 'mkp_tags' || field.key === 'mkp_sources' || field.key === 'mkp_relations' || field.key === 'mkp_aliases') {
    if (!field.valuePreview) return '0 项';
    if (field.kind === 'sequence' || field.kind === 'mapping') return field.valuePreview;
    return truncateDisplay(field.valuePreview);
  }
  if (field.key === 'mkp_space' || field.key === 'mkp_node') {
    const value = field.valuePreview;
    return value.length > 16 ? `${value.slice(0, 12)}…` : value;
  }
  return truncateDisplay(field.valuePreview || kindLabel(field));
}

/** Build the compact property summary shown above the folded frontmatter. */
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
