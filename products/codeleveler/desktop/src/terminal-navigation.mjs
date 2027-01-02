import { SearchAddon } from '../node_modules/@xterm/addon-search/lib/addon-search.mjs';
import { visibleSelection } from './terminal-actions.mjs';
import { confirmDialog, el, iconButton } from './ui.mjs';

const highlightLimit = 1000;
const maxLinkCells = 8192;

function follow(event) {
  return event.button === 0 && (event.metaKey || event.ctrlKey);
}

// Convert UTF-16 offsets back to xterm's 1-based, inclusive cell coordinates.
// Keep wrapped lines together, including the padding before a wide glyph.
function logicalLine(term, row) {
  const buffer = term.buffer.active;
  let first = row - 1;
  if (!buffer.getLine(first)) return;
  while (first > 0 && buffer.getLine(first).isWrapped) {
    first--;
    if ((row - first) * term.cols > maxLinkCells) return;
  }
  const cells = [];
  let text = '';
  for (let y = first; ; y++) {
    if ((y - first + 1) * term.cols > maxLinkCells) return;
    const line = buffer.getLine(y);
    const next = buffer.getLine(y + 1);
    for (let x = 0; x < term.cols; x++) {
      const cell = line.getCell(x);
      if (cell?.isInvisible()) return;
      const width = cell?.getWidth();
      if (!width) continue;
      const chars = cell.getChars();
      if (!chars && x === term.cols - 1 && next?.isWrapped && next.getCell(0)?.getWidth() === 2) continue;
      const position = { x: x + 1, y: y + 1, width };
      text += chars || ' ';
      while (cells.length < text.length) cells.push(position);
    }
    if (!next?.isWrapped) break;
  }
  return { text, cells };
}

function fileTarget(text) {
  const match = /^((?:[A-Za-z]:[\\/])?[^:#?*|<>]+?)(?:(?::|#L)([1-9]\d{0,8})(?::([1-9]\d{0,8}))?)?$/u.exec(text);
  if (!match) return;
  const [, path, line, column] = match;
  if (!line && !/\.[a-z][\w-]{0,15}$/i.test(path)) return;
  return [path, line && Number(line), column && Number(column)];
}

export function terminalLinks(term, row, openFile, openUrl) {
  const line = logicalLine(term, row);
  if (!line) return [];
  const links = [];
  const tokens = /"[^"]+"|'[^']+'|https?:\/\/[^\s"'\x60<>]+|[^\s"'\x60<>(){}[\],;]+/giu;
  for (const match of line.text.matchAll(tokens)) {
    const quoted = /^["']/.test(match[0]);
    let text = quoted ? match[0].slice(1, -1) : match[0].replace(/[.,;:!?，。；！]+$/u, '');
    const web = /^https?:\/\//i.test(text);
    if (web && text.endsWith(')') && !text.includes('(')) text = text.slice(0, -1);
    const target = web ? null : fileTarget(text);
    if (web ? !openUrl : !openFile || !target) continue;
    const index = match.index + Number(quoted);
    const start = line.cells[index];
    const end = line.cells[index + text.length - 1];
    if (start.y > row || end.y < row) continue;
    links.push({
      text,
      range: { start: { x: start.x, y: start.y }, end: { x: end.x + end.width - 1, y: end.y } },
      activate(event) {
        if (!follow(event)) return;
        if (web) openUrl(text);
        else openFile(...target);
      },
    });
  }
  return links;
}

export function installNavigation({ term, view, screen, openFile, openUrl }) {
  const doc = view.ownerDocument;
  const search = new SearchAddon({ highlightLimit });
  term.loadAddon(search);
  const links = term.registerLinkProvider({
    provideLinks(row, callback) { callback(terminalLinks(term, row, openFile, openUrl)); },
  });
  // OSC 8 may hide a different destination behind an arbitrary label.
  term.options.linkHandler = {
    async activate(event, url) {
      if (!follow(event) || !openUrl) return;
      const accepted = await confirmDialog({ title: '打开终端链接？', body: url, confirm: '打开' });
      if (accepted && view.isConnected) openUrl(url);
    },
  };

  const bar = el('div', 'terminal-find find-bar');
  bar.setAttribute('role', 'search');
  bar.hidden = true;
  const input = el('input');
  input.placeholder = '查找终端';
  input.setAttribute('aria-label', input.placeholder);
  input.autocomplete = 'off';
  input.spellcheck = false;
  const count = el('span', 'find-count');
  count.setAttribute('role', 'status');
  const regex = el('button', 'icon-button', '.*');
  regex.type = 'button';
  regex.dataset.tooltip = '使用正则表达式';
  regex.setAttribute('aria-label', regex.dataset.tooltip);
  regex.addEventListener('click', () => {
    regex.ariaPressed = String(regex.ariaPressed !== 'true');
    search.clearDecorations();
    update();
    input.focus();
  });
  regex.ariaPressed = 'false';
  const previous = iconButton('arrowUp', '上一个匹配', { tooltip: '上一个匹配', keys: 'Shift Enter', onClick: () => update(-1) });
  const next = iconButton('arrowDown', '下一个匹配', { tooltip: '下一个匹配', keys: 'Enter', onClick: () => update(1) });
  const close = iconButton('close', '关闭终端查找', { tooltip: '关闭终端查找', keys: 'Esc', onClick: hide });
  bar.append(input, regex, count, previous, next, close);
  view.insertBefore(bar, screen);

  const results = search.onDidChangeResults(({ resultIndex, resultCount }) => {
    const total = resultCount === highlightLimit ? highlightLimit + '+' : resultCount;
    count.textContent = resultIndex < 0 ? String(total) : (resultIndex + 1) + ' / ' + total;
    previous.disabled = next.disabled = !resultCount;
  });
  function update(direction = 0) {
    const query = input.value;
    const useRegex = regex.ariaPressed === 'true';
    let invalid = false;
    if (useRegex) {
      try { new RegExp(query, 'gi'); } catch { invalid = true; }
    }
    input.setAttribute('aria-invalid', String(invalid));
    if (!query || invalid) {
      search.clearDecorations();
      term.clearSelection();
      count.textContent = invalid ? '正则无效' : '';
      previous.disabled = next.disabled = true;
      return;
    }
    const dark = doc.documentElement.dataset.theme === 'dark';
    const options = {
      regex: useRegex,
      incremental: !direction,
      decorations: {
        matchBackground: dark ? '#584525' : '#ffecad',
        matchOverviewRuler: '#c99426',
        activeMatchBackground: dark ? '#215982' : '#b2dcff',
        activeMatchBorder: '#3983c2',
        activeMatchColorOverviewRuler: '#3983c2',
      },
    };
    if (direction < 0) search.findPrevious(query, options);
    else search.findNext(query, options);
  }
  function find() {
    if (bar.hidden) {
      const selection = visibleSelection(term);
      // Output is untrusted. Only a user-entered pattern may run as a regex.
      if (selection && selection.length <= 512 && !/[\r\n]/.test(selection)) {
        input.value = selection;
        regex.ariaPressed = 'false';
      }
      bar.hidden = false;
      update();
    }
    input.focus();
    input.select();
  }
  function hide() {
    bar.hidden = true;
    search.clearDecorations();
    term.clearSelection();
    term.focus();
  }
  input.addEventListener('input', event => { if (!event.isComposing) update(); });
  input.addEventListener('compositionend', () => update());
  function keydown(event) {
    if (bar.contains(event.target)) event.stopPropagation();
    if (event.isComposing || event.keyCode === 229) return;
    const mod = doc.documentElement.dataset.platform === 'darwin' ? event.metaKey : event.ctrlKey;
    if (!event.altKey && (mod || (event.ctrlKey && event.shiftKey)) && event.key.toLowerCase() === 'f') {
      event.preventDefault();
      event.stopPropagation();
      find();
    } else if (!bar.hidden && event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      hide();
    } else if (event.target === input && event.key === 'Enter') {
      event.preventDefault();
      update(event.shiftKey ? -1 : 1);
    }
  }
  screen.addEventListener('keydown', keydown, true);
  bar.addEventListener('keydown', keydown);
  return {
    find,
    dispose() {
      screen.removeEventListener('keydown', keydown, true);
      links.dispose();
      results.dispose();
      search.dispose();
      bar.remove();
    },
  };
}
