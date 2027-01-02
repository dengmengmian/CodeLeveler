// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: find.
// Factory with explicit live-binding accessors passed through `deps`.
import { renderMarkdown } from './markdown.mjs';
import { historyQuestions } from './presentation.mjs';
import { findEntries, moveFindMatch, createFindMatcher } from './transcript-window.mjs';
import { openMenu } from './ui.mjs';
export function createFindModule(deps) {
/* ------------------------------------------------------------------- find */

function hasHiddenTextAncestor(element, root) {
  for (let current = element; current && current !== root.parentElement; current = current.parentElement) {
    if (current.nodeType !== 1) continue;
    if (current.hasAttribute('hidden') || current.getAttribute('aria-hidden') === 'true') return true;
    if (current.matches('[data-ui-action], .message-actions, .recap-toggle, .md-copy-btn, .md-wrap-btn, .md-anchor-btn, summary')) return true;
    if (current.tagName === 'DETAILS' && !current.open) return true;
    if (current.tagName === 'SCRIPT' || current.tagName === 'STYLE') return true;
    if (current.tagName === 'BUTTON' && !current.classList.contains('markdown-link')) return true;
  }
  return false;
}

function bodyTextNodes(container) {
  if (!container) return [];
  const walk = document.createTreeWalker(container, NodeFilter.SHOW_TEXT);
  const nodes = [];
  let node;
  while ((node = walk.nextNode())) {
    const parent = node.parentElement;
    if (!parent || hasHiddenTextAncestor(parent, container)) continue;
    nodes.push(node);
  }
  return nodes;
}

function visibleContainerText(container) {
  return bodyTextNodes(container).map(node => node.textContent).join('');
}

function rangeFromNodes(nodes, start, end, strict = false) {
  if (!nodes?.length) return null;
  let total = 0;
  for (const node of nodes) total += node.textContent.length;
  const low = Number(start);
  const high = Number(end);
  if (!Number.isFinite(low) || !Number.isFinite(high)) return null;
  if (strict && (low < 0 || high < low || high > total)) return null;
  const from = Math.max(0, Math.min(low, total));
  const to = Math.max(from, Math.min(high, total));
  let offset = 0;
  let first = null;
  let last = null;
  for (const node of nodes) {
    const length = node.textContent.length;
    if (first === null && from <= offset + length) first = { node, offset: from - offset };
    if (to <= offset + length) { last = { node, offset: to - offset }; break; }
    offset += length;
  }
  if (!first || !last) return null;
  const range = document.createRange();
  range.setStart(first.node, first.offset);
  range.setEnd(last.node, last.offset);
  return range;
}

function textRange(container, start, end) {
  return rangeFromNodes(bodyTextNodes(container), start, end);
}

function offsetForDomPoint(nodes, container, offset) {
  if (container.nodeType === 3) {
    let total = 0;
    for (const node of nodes) {
      if (node === container) return total + Math.max(0, Math.min(Number(offset) || 0, node.textContent.length));
      total += node.textContent.length;
    }
    return null;
  }
  const children = container.childNodes ?? [];
  const reference = children[Math.min(Number(offset) || 0, children.length)] ?? null;
  let total = 0;
  for (const node of nodes) {
    if (reference) {
      if (node === reference || reference.contains(node) || !(node.compareDocumentPosition(reference) & Node.DOCUMENT_POSITION_FOLLOWING)) break;
    }
    total += node.textContent.length;
  }
  return total;
}

function pointInNodes(nodes, offset, preferEnd) {
  let total = 0;
  for (const node of nodes) total += node.textContent.length;
  const target = Math.max(0, Math.min(Number(offset) || 0, total));
  let consumed = 0;
  let fallback = null;
  for (const node of nodes) {
    const length = node.textContent.length;
    if (target <= consumed + length) {
      const point = { node, offset: target - consumed };
      if (!preferEnd || target < consumed + length) return point;
      fallback = point;
    }
    consumed += length;
  }
  if (fallback) return fallback;
  const last = nodes[nodes.length - 1];
  return { node: last, offset: last.textContent.length };
}

function connectedRangePoint(node, offset) {
  if (!node?.isConnected) return null;
  let value = Math.max(0, Number(offset) || 0);
  if (node.nodeType === 1) value = Math.min(value, node.childNodes.length);
  else if (node.nodeType === 3) value = Math.min(value, node.textContent.length);
  return { node, offset: value };
}

function captureVisibleSelection(container) {
  const selection = window.getSelection?.();
  if (!selection || !selection.rangeCount) return null;
  const range = selection.getRangeAt(0);
  const startIn = container.contains(range.startContainer);
  const endIn = container.contains(range.endContainer);
  // A selection that crosses the message keeps its outside endpoint by DOM
  // reference and re-maps the endpoint inside the re-rendered body.
  if (!startIn && !endIn) return null;
  const nodes = bodyTextNodes(container);
  if (!nodes.length) return null;
  const saved = { start: null, end: null, startPoint: null, endPoint: null, backward: false };
  if (startIn) {
    saved.start = offsetForDomPoint(nodes, range.startContainer, range.startOffset);
    if (saved.start === null) return null;
  } else saved.startPoint = { node: range.startContainer, offset: range.startOffset };
  if (endIn) {
    saved.end = offsetForDomPoint(nodes, range.endContainer, range.endOffset);
    if (saved.end === null) return null;
  } else saved.endPoint = { node: range.endContainer, offset: range.endOffset };
  saved.backward = !(selection.anchorNode === range.startContainer && selection.anchorOffset === range.startOffset)
    && selection.anchorNode === range.endContainer && selection.anchorOffset === range.endOffset;
  return saved;
}

function restoreVisibleSelection(container, saved) {
  if (!saved || !container?.isConnected) return false;
  const selection = window.getSelection?.();
  if (!selection) return false;
  const nodes = bodyTextNodes(container);
  if (!nodes.length) return false;
  const range = document.createRange();
  if (saved.start !== null && saved.start !== undefined) {
    const point = pointInNodes(nodes, saved.start, false);
    range.setStart(point.node, point.offset);
  } else {
    const point = connectedRangePoint(saved.startPoint?.node, saved.startPoint?.offset);
    if (!point) return false;
    range.setStart(point.node, point.offset);
  }
  if (saved.end !== null && saved.end !== undefined) {
    const point = pointInNodes(nodes, saved.end, true);
    range.setEnd(point.node, point.offset);
  } else {
    const point = connectedRangePoint(saved.endPoint?.node, saved.endPoint?.offset);
    if (!point) return false;
    range.setEnd(point.node, point.offset);
  }
  selection.removeAllRanges();
  selection.addRange(range);
  if (saved.backward && typeof selection.setBaseAndExtent === 'function') {
    selection.setBaseAndExtent(range.endContainer, range.endOffset, range.startContainer, range.startOffset);
  }
  return true;
}

const MAX_SEARCH_TEXT_CACHE = 128;
const searchTextCaches = new Map();
let searchTextCacheSize = 0;

function markdownSearchOptions(entry) {
  if (entry.breaks === true) return { breaks: true, highlight: false };
  return { filePaths: new Set(entry.filePaths ?? []), highlight: false };
}

function rememberSearchText(variant, text, visible) {
  let cache = searchTextCaches.get(variant);
  if (!cache) {
    cache = new Map();
    searchTextCaches.set(variant, cache);
  }
  cache.set(text, visible);
  searchTextCacheSize += 1;
  while (searchTextCacheSize > MAX_SEARCH_TEXT_CACHE) {
    const [oldestVariant, oldestCache] = searchTextCaches.entries().next().value;
    const oldestText = oldestCache.keys().next().value;
    oldestCache.delete(oldestText);
    searchTextCacheSize -= 1;
    if (!oldestCache.size) searchTextCaches.delete(oldestVariant);
  }
}

// Search text is rendered through the same Markdown allowlist as the visible
// transcript, in a detached probe when the block is not mounted. Hidden link
// URLs never enter the text, while cross-format phrases (for example
// `foo **bar**`) read exactly as the reader sees them.
function entrySearchText(entry) {
  const text = String(entry?.text ?? '');
  if (entry?.format !== 'markdown') return text;
  const fileKey = Array.isArray(entry.filePaths) ? entry.filePaths.join('\u0000') : '';
  const variantKey = `${entry.breaks === true ? 1 : 0}\u0000${fileKey}`;
  const cache = searchTextCaches.get(variantKey);
  if (cache?.has(text)) {
    const cached = cache.get(text);
    cache.delete(text);
    cache.set(text, cached);
    return cached;
  }
  const probe = document.createElement('div');
  renderMarkdown(probe, text, markdownSearchOptions(entry));
  const visible = visibleContainerText(probe);
  rememberSearchText(variantKey, text, visible);
  return visible;
}

function openFind() {
  if (!deps.current) return;
  deps.$('find-bar').hidden = false;
  deps.$('find-input').focus();
  deps.$('find-input').select();
  updateFind(true);
}
function closeFind() {
  deps.$('find-bar').hidden = true;
  window.CSS?.highlights?.delete('find-matches');
  window.CSS?.highlights?.delete('find-current');
}
function findTranscriptRow(list, key) {
  for (const node of list.querySelectorAll('[data-key]')) if (node.dataset.key === key) return node;
  return null;
}

function findWindowedActive() {
  return !!(deps.transcriptPlan && deps.transcriptWindow
    && (!deps.transcriptWindow.fullRender || deps.transcriptPlan.processKeys?.size)
    && deps.transcriptPlan.owner === deps.currentTranscriptOwner());
}

function findEntryTextContainer(row) {
  if (!row) return null;
  return row.querySelector('.markdown') ?? row.querySelector('.bubble') ?? row.querySelector('.group-text') ?? row;
}

function applyWindowedFindHighlights() {
  if (!window.CSS?.highlights || !window.Highlight) return;
  const list = deps.$('conversation');
  const ranges = [];
  const selected = [];
  if (deps.findMatches.length && list) {
    const rows = new Map([...list.querySelectorAll('[data-key]')].map(node => [node.dataset.key, node]));
    const cache = new Map();
    for (const [index, match] of deps.findMatches.entries()) {
      const row = rows.get(match.entryKey);
      if (!row) continue;
      let nodes = cache.get(match.entryKey);
      if (!nodes) {
        const container = findEntryTextContainer(row);
        nodes = container ? bodyTextNodes(container) : [];
        cache.set(match.entryKey, nodes);
      }
      // Offsets come from the same visible text used to build findMatches, so
      // hidden link URLs and cross-format phrasing stay aligned.
      const range = rangeFromNodes(nodes, match.start, match.end, true);
      if (range) {
        ranges.push(range);
        if (index === deps.findSelected) selected.push(range);
      }
    }
  }
  window.CSS.highlights.set('find-matches', new Highlight(...ranges));
  window.CSS.highlights.set('find-current', new Highlight(...selected));
}

function revealTranscriptMatch(match) {
  const list = deps.$('conversation');
  if (!list || !match) return false;
  let row = findTranscriptRow(list, match.entryKey);
  if (!row) {
    // Revealing a folded turn can move this entry into a continuation block.
    deps.transcriptPlan.revealProcess?.(match.entryKey);
    const blockKey = deps.transcriptPlan.entryByKey.get(match.entryKey)?.blockKey ?? match.blockKey;
    deps.jumpToTranscriptBlockKey(blockKey, { align: 'center' });
    row = findTranscriptRow(list, match.entryKey);
  }
  if (!row) return false;
  return deps.scrollTranscriptRowIntoCenter(row);
}

function updateFindWindowed(scroll = false) {
  const query = deps.$('find-input').value.trim();
  const plan = deps.transcriptPlan;
  if (!deps.transcriptFindCache || deps.transcriptFindCache.query !== query || deps.transcriptFindCache.version !== plan.version) {
    const entries = plan.entries.map(entry => ({
      key: entry.key, blockKey: entry.blockKey, text: entrySearchText(entry),
    }));
    deps.transcriptFindCache = { query, version: plan.version, matches: findEntries(entries, query) };
  }
  deps.findMatches = deps.transcriptFindCache.matches;
  deps.findSelected = Math.max(0, Math.min(deps.findSelected, deps.findMatches.length - 1));
  deps.$('find-count').textContent = `${deps.findMatches.length ? deps.findSelected + 1 : 0} / ${deps.findMatches.length}`;
  deps.$('find-prev').disabled = !deps.findMatches.length;
  deps.$('find-next').disabled = !deps.findMatches.length;
  if (scroll && deps.findMatches.length) revealTranscriptMatch(deps.findMatches[deps.findSelected]);
  applyWindowedFindHighlights();
}

function updateFind(scroll = false) {
  if (findWindowedActive()) {
    updateFindWindowed(scroll);
    return;
  }
  const query = deps.$('find-input').value.trim();
  const rows = [...deps.$('conversation').querySelectorAll('.message')].map(row => ({
    row, text: bodyTextNodes(row).map(node => node.textContent).join(''),
  }));
  deps.findMatches = [];
  const matcher = createFindMatcher(query);
  if (matcher) {
    for (const { row, text } of rows) for (const match of text.matchAll(matcher)) {
      deps.findMatches.push({ row, start: match.index, end: match.index + match[0].length });
    }
  }
  deps.findSelected = Math.max(0, Math.min(deps.findSelected, deps.findMatches.length - 1));
  deps.$('find-count').textContent = `${deps.findMatches.length ? deps.findSelected + 1 : 0} / ${deps.findMatches.length}`;
  deps.$('find-prev').disabled = !deps.findMatches.length;
  deps.$('find-next').disabled = !deps.findMatches.length;
  if (!window.CSS?.highlights || !window.Highlight) return;
  const ranges = [];
  const selected = [];
  for (const [index, match] of deps.findMatches.entries()) {
    const range = textRange(match.row, match.start, match.end);
    if (range) { ranges.push(range); if (index === deps.findSelected) selected.push(range); }
    if (scroll && index === deps.findSelected) deps.scrollTranscriptRowIntoCenter(match.row);
  }
  window.CSS.highlights.set('find-matches', new Highlight(...ranges));
  window.CSS.highlights.set('find-current', new Highlight(...selected));
}
function moveFind(direction) {
  if (!deps.findMatches.length) return;
  if (findWindowedActive()) deps.findSelected = moveFindMatch(deps.findSelected, direction, deps.findMatches.length);
  else deps.findSelected = (deps.findSelected + direction + deps.findMatches.length) % deps.findMatches.length;
  updateFind(true);
}

function openHistoryMenu(anchor) {
  if (!deps.current) return;
  const questions = historyQuestions(deps.current.messages);
  openMenu({
    anchor, width: 340, align: 'end',
    items: questions.length
      ? questions.map(question => ({
        label: question.text.replace(/\s+/g, ' ').slice(0, 64), icon: 'message',
        onSelect: () => {
          deps.revealTranscriptMessage(question.id);
        },
      }))
      : [{ label: '当前会话还没有提问', disabled: true }],
  });
}
  return {
    captureVisibleSelection,
    restoreVisibleSelection,
    openFind,
    closeFind,
    updateFind,
    moveFind,
  };
}
