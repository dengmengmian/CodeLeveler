// Display and clipboard only. Never use a masked value to identify a file,
// tool call, or approval request.
const MASK = '[已脱敏]';
const PRIVATE_KEY_BLOCK = /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)/g;

/** @param {unknown} value */
export function sanitizeOutputText(value) {
  return String(value ?? '')
    .replace(/\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\|$)/g, '')
    .replace(/\u001b\[[0-?]*[ -/]*[@-~]/g, '')
    .replace(/\r\n/g, '\n')
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]/g, ' ')
    .replace(/[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g, '');
}

// The side-chat capture surface recognises these credential families too.
// Tool text may be a command, its stderr, or a bounded (incomplete) JSON preview.
const SECRET_KEY = /(?:^|[._-])(?:authorization|cookie|password|passwd|pwd|secret(?:[_-]?(?:ref|key))?|(?:access|refresh|auth|id)?token|(?:api|access|private)[_-]?key|clipboard(?:[_-]?text)?)$/i;
// Match the last key component directly: scanning arbitrary key prefixes
// from every word boundary is quadratic on long paths and diff separators.
const ASSIGNMENT = /((?<![a-z0-9])(?:password|passwd|pwd|secret(?:[_-]?(?:ref|key))?|(?:access|refresh|auth|id)?token|(?:api|access|private)[_-]?key|clipboard(?:[_-]?text)?|--user|(?<=[?&])(?:key|sig|signature))["']?[ \t]*[:=][ \t]*)("(?:[^"\\\r\n]|\\.)*"?|'[^'\r\n]*'?|(?:[^\s"';,&}\\]|\\.)+)/gi;
const HEADER = /(\b(?:authorization|cookie|set-cookie)["']?[ \t]*:[ \t]*)("(?:[^"\\\r\n]|\\.)*"?|'[^'\r\n]*'?|[^"'\r\n]+)/gi;
const SECRET_OPTION = /((?:^|\s)--(?:[\w-]+-)?(?:key|api[_-]?key|pass(?:word|wd)?|secret|token|user|cookie|oauth2-bearer)(?:[ \t]+|=))("(?:[^"\\\r\n]|\\.)*"?|'[^'\r\n]*'?|(?:[^\s\\]|\\.)+)/gi;

/** @param {string} match @param {string} prefix @param {string} raw */
function maskValue(match, prefix, raw) {
  const quote = raw.startsWith('"') || raw.startsWith("'") ? raw[0] : '';
  return prefix + quote + MASK + quote;
}

/** @param {unknown} value */
function maskText(value) {
  return sanitizeOutputText(value)
    .replace(PRIVATE_KEY_BLOCK, MASK)
    .replace(/(\b[a-z][\w+.-]{0,30}:\/\/)[^/\s?#@]+@/gi, '$1' + MASK + '@')
    .replace(/\b(?:sk|pk|rk)-[A-Za-z0-9_-]{8,}|\bgh[pousr]_[a-zA-Z0-9]{12,}|\bxox[baprs]-[\w-]{10,}|\bAKIA[0-9A-Z]{16}\b|\beyJ[\w-]+\.[\w-]+\.[\w-]+/g, MASK)
    .replace(/\b(Bearer|Basic)[ \t]+[A-Za-z0-9._~+/=-]{12,}/gi, '$1 ' + MASK)
    .replace(HEADER, maskValue)
    .replace(ASSIGNMENT, maskValue)
    .replace(SECRET_OPTION, maskValue)
    // A cookie assignment distinguishes curl -b from e.g. git switch -b.
    .replace(/((?:^|\s)-b[ \t]*)(?=["']?[^=\s"']+=)("[^"\r\n]*"?|'[^'\r\n]*'?|\S+)/g, maskValue)
    // curl accepts both "-uuser:password" and "-u user:password".
    // Require a colon so unrelated options like git status -u all survive.
    .replace(/((?:^|\s)-u[ \t]*)("(?:[^"\\\r\n]|\\.)*"?|'[^'\r\n]*'?|(?:[^\s\\]|\\.)+)/g,
      (match, prefix, raw) => raw.includes(':') ? maskValue(match, prefix, raw) : match);
}

/** @param {unknown} option */
function secretOption(option) {
  return typeof option === 'string' && (option === '--oauth2-bearer' || /^--(?:[\w-]+-)?(?:user|pass|key)$/i.test(option) ||
    (option.startsWith('--') && SECRET_KEY.test(option.slice(2))));
}

/** Keep the entire argv value together before constructing display text.
 * @param {unknown} value @param {number} index @param {unknown[]} argv */
export function maskArgument(value, index, argv) {
  const previous = argv[index - 1];
  if (secretOption(previous)) return MASK;
  if (typeof value !== 'string') return value;
  if (previous === '-b' && value.includes('=')) return MASK;
  if (previous === '-u' && value.includes(':')) return MASK;
  if (value.startsWith('-u') && value.includes(':')) return '-u' + MASK;
  const at = value.indexOf('=');
  if (at > 0 && secretOption(value.slice(0, at))) return value.slice(0, at + 1) + MASK;
  return maskText(value);
}

/** @param {unknown} args @param {boolean} privateInput @param {number} indent */
function maskJson(args, privateInput, indent) {
  let changed = false;
  const text = JSON.stringify(args, function(key, value) {
    if (SECRET_KEY.test(key) || (privateInput && ['text','value','values','value_equals'].includes(key))) {
      changed = true;
      return MASK;
    }
    const masked = Array.isArray(this) ? maskArgument(value, Number(key), this)
      : typeof value === 'string' ? maskText(value) : value;
    if (masked !== value) changed = true;
    return masked;
  }, indent);
  return {text,changed};
}

/** Preserve line offsets and diff markers for multiline private keys.
 * @param {string} patch */
export function safeToolPatch(patch) {
  const masked = patch.replace(PRIVATE_KEY_BLOCK, block => block.split('\n').map((line, index) => {
    if (!index) return MASK;
    if (!line || /^(?:@@|--- |\+\+\+ )/.test(line)) return line;
    return (/^[+ -]/.test(line) ? line[0] : '') + MASK;
  }).join('\n'));
  return safeToolText(masked);
}

/** @param {unknown} value */
export function safeToolText(value) {
  if (typeof value === 'string' && /^\s*[[{]/.test(value)) {
    try {
      const masked = maskJson(JSON.parse(value), false, 0);
      // Preserve the exact original formatting of ordinary business JSON.
      return masked.changed ? masked.text : sanitizeOutputText(value);
    } catch {
      // A partial preview can be valid plain text without being a JSON value.
    }
  }
  return maskText(value);
}

/** @param {{name?:string, arguments?:unknown}} tool */
export function safeToolArguments(tool, { preserveFormatting = false } = {}) {
  const privateInput = ['browser_act','computer_act','computer_verify'].includes(tool.name ?? '');
  const raw = tool.arguments;
  if (raw == null || raw === '') return '';
  try {
    const args = typeof raw === 'string' ? JSON.parse(raw) : raw;
    const masked = maskJson(args, privateInput, 2);
    return preserveFormatting && !masked.changed && typeof raw === 'string'
      ? sanitizeOutputText(raw) : masked.text;
  } catch {
    // Incomplete input can hide the field boundary of a private value.
    return privateInput || typeof raw !== 'string' ? MASK : safeToolText(raw);
  }
}
