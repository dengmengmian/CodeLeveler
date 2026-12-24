// Lossless Markdown frontmatter helpers for the interactive prototype.
// The raw Markdown string is always the single document source. YAML is parsed
// only to project fields; edits replace the smallest possible raw span.
const MANAGED_PREFIX = 'mkp_';
const MANAGED_LABELS = {
  mkp_version: '版本', mkp_space: '空间', mkp_node: '节点', mkp_type: '类型',
  mkp_title: '标题', mkp_status: '状态', mkp_created: '创建', mkp_updated: '更新',
  mkp_relations: '关系', mkp_sources: '来源', mkp_tags: '标签', mkp_aliases: '别名',
};

export function lineEndOf(text, index) {
  const nl = text.indexOf('\n', index);
  return nl < 0 ? text.length : nl;
}

export function stripCr(line) {
  return line.endsWith('\r') ? line.slice(0, -1) : line;
}

export function locateFrontmatter(text) {
  const raw = String(text ?? '');
  const first = lineEndOf(raw, 0);
  if (first === raw.length) {
    if (stripCr(raw) === '---') return { kind: 'unclosed', start: 0, openLineEnd: raw.length, end: raw.length, bodyStart: raw.length, yaml: '' };
    return { kind: 'none' };
  }
  if (stripCr(raw.slice(0, first)) !== '---') return { kind: 'none' };
  const openLineEnd = first + 1;
  let cursor = openLineEnd;
  while (cursor <= raw.length) {
    const end = lineEndOf(raw, cursor);
    const next = end < raw.length ? end + 1 : raw.length;
    if (stripCr(raw.slice(cursor, end)) === '---') {
      return {
        kind: 'present', start: 0, openLineEnd, closeLineStart: cursor, closeLineEnd: end,
        end: next, bodyStart: next, yaml: raw.slice(openLineEnd, cursor),
      };
    }
    if (end >= raw.length) break;
    cursor = next;
  }
  return { kind: 'unclosed', start: 0, openLineEnd, end: raw.length, bodyStart: raw.length, yaml: raw.slice(openLineEnd) };
}

function scanTopLevelFields(raw, located) {
  const fields = [];
  if (located.kind !== 'present') return fields;
  const yaml = located.yaml;
  const base = located.openLineEnd;
  let pos = 0;
  while (pos <= yaml.length) {
    const eol = yaml.indexOf('\n', pos);
    const lineStop = eol < 0 ? yaml.length : eol;
    const line = stripCr(yaml.slice(pos, lineStop));
    // Skip blank lines, top-level comments, and top-level sequence items
    // (serde_yaml emits `mkp_relations:` sequences without indentation).
    if (!line.trim() || /^\s/.test(line) || /^-(\s|$)/.test(line) || /^#/.test(line)) {
      if (eol < 0) break;
      pos = eol + 1;
      continue;
    }
    const m = /^([^\s#][^:]*?):(?:\s|$)/.exec(line);
    if (!m) { if (eol < 0) break; pos = eol + 1; continue; }
    const key = m[1].trim().replace(/^['"]|['"]$/g, '');
    const colon = line.indexOf(':', m[1].length);
    const valueStartInLine = colon + 1 + (/^\s*/.exec(line.slice(colon + 1))?.[0].length ?? 0);
    const rest = line.slice(colon + 1).trim();
    const field = {
      key, managed: key.startsWith(MANAGED_PREFIX),
      lineStart: base + pos, lineEnd: base + lineStop, lineEndWithBreak: eol < 0 ? base + lineStop : base + lineStop + 1,
      colon: base + pos + colon, valueStart: base + pos + valueStartInLine, valueEnd: base + pos + line.length,
      rawValue: rest, style: 'plain', multiline: false, nested: false,
      flowArray: false, hasComment: false, valueKind: 'scalar',
    };
    const commentMatch = /\s+#[^'"]*$/.exec(rest);
    if (commentMatch && !/^["'][\s\S]*["']$/.test(rest)) field.hasComment = true;
    let cleanRest = rest;
    if (field.hasComment) cleanRest = rest.slice(0, rest.length - commentMatch[0].length).trim();
    field.rawValue = cleanRest;
    field.flowArray = cleanRest.startsWith('[') && cleanRest.endsWith(']');
    if (cleanRest.startsWith('"') && cleanRest.endsWith('"')) field.style = 'double';
    else if (cleanRest.startsWith("'") && cleanRest.endsWith("'")) field.style = 'single';
    if (!cleanRest || /^[|>][+-]?\d*$/.test(cleanRest)) { field.multiline = true; field.valueKind = 'block'; }
    let look = eol < 0 ? yaml.length + 1 : eol + 1;
    let consumedEnd = look;
    while (look <= yaml.length) {
      const nextEnd = yaml.indexOf('\n', look);
      const stop = nextEnd < 0 ? yaml.length : nextEnd;
      const nextLine = stripCr(yaml.slice(look, stop));
      if (!nextLine.trim()) {
        look = nextEnd < 0 ? yaml.length + 1 : nextEnd + 1;
        continue;
      }
      if (!/^\s/.test(nextLine) && !/^-(\s|$)/.test(nextLine)) break;
      field.multiline = true;
      if (/^\s*[-\w]+:/.test(nextLine) || /^-\s/.test(nextLine.trim()) || /^\s+-\s/.test(nextLine) || /^\s+\w+:/.test(nextLine) || /^-\s*\w+:/.test(nextLine)) {
        field.nested = true; field.valueKind = 'nested';
      }
      consumedEnd = nextEnd < 0 ? yaml.length + 1 : nextEnd + 1;
      look = nextEnd < 0 ? yaml.length + 1 : nextEnd + 1;
    }
    fields.push(field);
    pos = consumedEnd;
  }
  for (const field of fields) {
    if (field.nested || field.multiline) field.editable = false;
    else if (field.flowArray) field.editable = true;
    else if (field.rawValue === '' || field.rawValue === '[]' || field.rawValue === '{}') field.editable = field.rawValue !== '{}';
    else field.editable = true;
  }
  return fields;
}

export function parseFrontmatter(text) {
  const raw = String(text ?? '');
  const located = locateFrontmatter(raw);
  if (located.kind === 'none') {
    return { hasFrontmatter: false, valid: true, error: null, fields: [], managed: [], custom: [], located, bodyStart: 0, yamlFields: {} };
  }
  let yamlFields = {};
  let valid = located.kind === 'present';
  let error = valid ? null : 'unclosed';
  if (valid) {
    try {
      const parsed = window.YAML?.parse?.(located.yaml, { prettyErrors: false });
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) yamlFields = parsed;
      else if (typeof parsed === 'string' || typeof parsed === 'number') { yamlFields = {}; valid = false; error = 'not_mapping'; }
    } catch (e) {
      valid = false;
      error = 'yaml';
      yamlFields = {};
    }
  }
  const fields = scanTopLevelFields(raw, located).map(field => ({
    ...field,
    label: MANAGED_LABELS[field.key] || field.key,
    value: yamlFields[field.key],
  }));
  return {
    hasFrontmatter: true, valid, error, fields,
    managed: fields.filter(f => f.managed), custom: fields.filter(f => !f.managed),
    located, bodyStart: located.bodyStart, yamlFields,
  };
}

export function headingLineAfter(text, bodyStart) {
  const raw = String(text ?? '');
  let pos = bodyStart;
  while (pos <= raw.length) {
    const end = lineEndOf(raw, pos);
    const line = stripCr(raw.slice(pos, end));
    if (line.trim()) {
      if (/^#\s+/.test(line)) return { start: pos, end, fullEnd: end < raw.length ? end + 1 : end, text: line.replace(/^#\s+/, '').replace(/\s+#+\s*$/, '').trim(), line };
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

function quoteStyle(field, value) {
  const str = String(value ?? '');
  if (field?.style === 'single') return `'${str.replace(/'/g, "''")}'`;
  if (field?.style === 'double') return JSON.stringify(str);
  if (!str) return '""';
  if (/^(true|false|null|~|-?\d+(\.\d+)?)$/i.test(str)) return str;
  if (/^[A-Za-z0-9_\u4e00-\u9fff][^:#\n\r\t]*$/.test(str) && !/^[\s]|[\s]$/.test(str)) return str;
  return JSON.stringify(str);
}

function flowItem(value) {
  const str = String(value ?? '').trim();
  if (!str) return '""';
  if (/^[A-Za-z0-9_\u4e00-\u9fff][^,:\[\]{}#\n\r\t]*$/.test(str)) return str;
  return JSON.stringify(str);
}

function replaceLineValue(raw, field, newValueToken) {
  const lineText = raw.slice(field.lineStart, field.lineEnd);
  const colonOffset = field.colon - field.lineStart;
  const afterColon = lineText.slice(colonOffset + 1);
  const leading = /^\s*/.exec(afterColon)?.[0] ?? ' ';
  let tail = '';
  if (field.hasComment) {
    const m = /\s+#.*$/.exec(lineText);
    if (m) tail = m[0];
  }
  const prefix = lineText.slice(0, colonOffset + 1) + (leading || ' ');
  const carriageReturn = lineText.endsWith('\r') && !tail.endsWith('\r') ? '\r' : '';
  return raw.slice(0, field.lineStart) + prefix + newValueToken + tail + carriageReturn + raw.slice(field.lineEnd);
}

export function updateFrontmatterField(text, key, input) {
  const raw = String(text ?? '');
  const fm = parseFrontmatter(raw);
  const field = fm.fields.find(f => f.key === key);
  if (!field) throw new Error(`字段 ${key} 不存在`);
  if (field.managed) throw new Error('托管字段只读，请在完整源码模式中编辑');
  if (!field.editable || field.nested || field.multiline) throw new Error('该值需要完整源码模式编辑');
  let token;
  if (field.flowArray) {
    const items = Array.isArray(input) ? input : String(input ?? '').split(/[,，]/).map(s => s.trim()).filter(Boolean);
    token = `[${items.map(flowItem).join(', ')}]`;
  } else {
    token = quoteStyle(field, typeof input === 'string' ? input : String(input ?? ''));
  }
  if (token === field.rawValue) return raw;
  const next = replaceLineValue(raw, field, token);
  const check = parseFrontmatter(next);
  if (!check.valid) throw new Error('修改后的 Frontmatter 无法解析，已保留原内容');
  return next;
}

export function updateTitle(text, newTitle) {
  const raw = String(text ?? '');
  const title = String(newTitle ?? '').replace(/\r?\n/g, ' ').trim();
  if (!title) throw new Error('标题不能为空');
  let next = raw;
  const h1 = headingLineAfter(next, parseFrontmatter(next).bodyStart);
  if (h1) {
    const carriageReturn = next.slice(h1.start, h1.end).endsWith('\r') ? '\r' : '';
    next = next.slice(0, h1.start) + `# ${title}${carriageReturn}` + next.slice(h1.end);
  } else {
    const fm = parseFrontmatter(next);
    const eol = next.includes('\r\n') ? '\r\n' : '\n';
    const prefix = next.slice(0, fm.bodyStart);
    const suffix = next.slice(fm.bodyStart);
    const lead = suffix.startsWith(eol) || suffix.startsWith('\n') ? '' : eol;
    next = `${prefix}${lead}# ${title}${eol}${eol}${suffix.replace(/^(\r?\n)+/, '')}`;
  }
  const fm = parseFrontmatter(next);
  const field = fm.fields.find(f => f.key === 'mkp_title' && f.editable && !f.nested && !f.multiline);
  if (field) next = replaceLineValue(next, field, quoteStyle(field, title));
  return next;
}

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

export function displayValue(field) {
  const value = field.value;
  if (field.key === 'mkp_relations' || field.key === 'mkp_sources') {
    return Array.isArray(value) ? `${value.length} 项` : '';
  }
  if (field.multiline) return Array.isArray(value) ? value.join(' ') : String(field.rawValue === '|' || field.rawValue === '>' ? '多行文本' : field.rawValue);
  if (Array.isArray(value)) return value.join(', ');
  if (value && typeof value === 'object') return JSON.stringify(value);
  if (value === null || value === undefined || value === '') return '空';
  if (typeof value === 'boolean') return value ? 'true' : 'false';
  return String(value);
}
