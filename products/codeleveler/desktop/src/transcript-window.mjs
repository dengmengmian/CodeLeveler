// Windowed transcript layout. This module is deliberately DOM-free: the
// renderer feeds it block metadata and measured heights, and it answers which
// turn blocks belong in the viewport, where the spacers go, and how scroll
// position must move to keep the reader's anchor stable.

export const FULL_RENDER_MAX_BLOCKS = 120;
export const FULL_RENDER_MAX_ROWS = 600;
export const FULL_RENDER_MAX_TURNS = FULL_RENDER_MAX_BLOCKS;
export const DEFAULT_OVERSCAN_PX = 480;
export const DEFAULT_FOLLOW_THRESHOLD = 96;
export const DEFAULT_MAX_WINDOWS = 24;
export const DEFAULT_MAX_POSITIONS = 64;
export const DEFAULT_MAX_MOUNTED_BLOCKS = 120;
export const DEFAULT_MAX_DISCLOSURE_OWNERS = 24;

/** Scroll delta that keeps an anchor at its old viewport offset after the DOM
 * above it grew (positive) or collapsed (negative). */
export function anchorScrollDelta(anchorOffset, currentOffset) {
  if (anchorOffset === null || anchorOffset === undefined || currentOffset === null || currentOffset === undefined) return 0;
  const anchor = Number(anchorOffset);
  const current = Number(currentOffset);
  if (!Number.isFinite(anchor) || !Number.isFinite(current)) return 0;
  return current - anchor;
}

/** Scroll delta that centers a row inside the viewport rectangle. */
export function centerScrollDelta(rowTop, rowHeight, viewTop, viewHeight) {
  if ([rowTop, rowHeight, viewTop, viewHeight].some(value => value === null || value === undefined)) return 0;
  const values = [rowTop, rowHeight, viewTop, viewHeight].map(Number);
  if (values.some(value => !Number.isFinite(value))) return 0;
  return values[0] + values[1] / 2 - (values[2] + values[3] / 2);
}

/** Bounding box of painted rects relative to `originTop`. Rects without a
 * painted area (a display:none node reports an all-zero DOMRect at the
 * viewport origin) are ignored; a group with no painted rect returns null
 * instead of a misleading zero-height box. */
export function visibleRectBounds(rects, originTop = 0) {
  let top = Infinity;
  let bottom = -Infinity;
  for (const rect of rects ?? []) {
    if (!rect) continue;
    const width = Number(rect.width);
    const height = Number(rect.height);
    const rectTop = Number(rect.top);
    const rectBottom = Number(rect.bottom);
    if (!(width > 0 && height > 0) || !Number.isFinite(rectTop) || !Number.isFinite(rectBottom)) continue;
    if (rectTop < top) top = rectTop;
    if (rectBottom > bottom) bottom = rectBottom;
  }
  if (!Number.isFinite(top) || !Number.isFinite(bottom)) return null;
  const offset = Number.isFinite(Number(originTop)) ? Number(originTop) : 0;
  const relTop = top - offset;
  const relBottom = bottom - offset;
  return { top: relTop, bottom: relBottom, height: Math.max(0, relBottom - relTop) };
}

/** Insertion-ordered bounded map for per-owner disclosure state. Reads and
 * writes mark an entry as most recently used; the oldest entry is evicted. */
export class BoundedOwnerMap {
  constructor(options = {}) {
    const requested = typeof options === 'number' ? options : options?.maxOwners;
    this.maxOwners = Math.max(1, Math.floor(Number(requested) || DEFAULT_MAX_DISCLOSURE_OWNERS));
    this.entries = new Map();
  }

  get size() {
    return this.entries.size;
  }

  _key(key) { return String(key ?? ''); }

  _touch(key, value) {
    this.entries.delete(key);
    this.entries.set(key, value);
    while (this.entries.size > this.maxOwners) {
      this.entries.delete(this.entries.keys().next().value);
    }
  }

  has(key) { return this.entries.has(this._key(key)); }

  get(key) {
    const keyId = this._key(key);
    if (!this.entries.has(keyId)) return undefined;
    const value = this.entries.get(keyId);
    this._touch(keyId, value);
    return value;
  }

  set(key, value) {
    this._touch(this._key(key), value);
    return this;
  }

  delete(key) { return this.entries.delete(this._key(key)); }

  keys() { return [...this.entries.keys()]; }

  clear() { this.entries.clear(); }
}

/** Identity for one transcript position: source + session (+ optional scope). */
export function transcriptOwnerKey(source, sessionId, scope = '') {
  const sourcePart = source == null ? '' : String(source);
  const sessionPart = sessionId == null ? '' : String(sessionId);
  const scopePart = scope == null ? '' : String(scope);
  return `${sourcePart}\u0000${sessionPart}\u0000${scopePart}`;
}

/** Estimated pixel height for a block before its real DOM height is measured. */
export function blockEstimate(block) {
  const explicit = Number(block?.estimate);
  if (Number.isFinite(explicit) && explicit > 0) return explicit;
  const rows = Number.isFinite(block?.rows) ? Math.max(1, block.rows) : 1;
  const chars = Number.isFinite(block?.chars) ? Math.max(0, block.chars) : 0;
  return 48 + rows * 44 + Math.min(2400, Math.ceil(chars / 80) * 20);
}

export class TranscriptWindow {
  constructor(rawOptions = {}) {
    const options = rawOptions ?? {};
    this.key = options.key == null ? '' : String(options.key);
    this.viewportHeight = Math.max(0, Number(options.viewportHeight) || 0);
    this.followThreshold = Number.isFinite(options.followThreshold)
      ? options.followThreshold : DEFAULT_FOLLOW_THRESHOLD;
    this.overscan = Number.isFinite(options.overscan) ? options.overscan : DEFAULT_OVERSCAN_PX;
    this.fullRenderMaxBlocks = Number.isFinite(options.fullRenderMaxBlocks)
      ? options.fullRenderMaxBlocks : FULL_RENDER_MAX_BLOCKS;
    this.fullRenderMaxRows = Number.isFinite(options.fullRenderMaxRows)
      ? options.fullRenderMaxRows : FULL_RENDER_MAX_ROWS;
    this.maxMountedBlocks = Number.isFinite(options.maxMountedBlocks)
      ? Math.max(1, Math.floor(options.maxMountedBlocks)) : DEFAULT_MAX_MOUNTED_BLOCKS;
    this.blocks = [];
    this.heights = new Map();
    this.scrollTop = Math.max(0, Number(options.scrollTop) || 0);
    this.following = options.following === undefined ? true : options.following === true;
    this.anchor = options.anchor && typeof options.anchor.key === 'string'
      ? { key: options.anchor.key, offset: Number(options.anchor.offset) || 0 }
      : null;
    this.pinned = new Set();
    this.lastScrollTop = this.scrollTop;
    this.fullRender = true;
    this.lastLayout = null;
    this._index = new Map();
    this._keys = new Set();
    this._heights = [];
    this._tops = [0];
    this._total = 0;
    this._dirty = true;
    if (Array.isArray(options.blocks)) this.setBlocks(options.blocks);
  }

  setBlocks(blocks = []) {
    const next = [];
    const seen = new Set();
    for (const block of blocks ?? []) {
      if (!block || typeof block.key !== 'string' || !block.key) continue;
      if (seen.has(block.key)) continue;
      seen.add(block.key);
      next.push(block);
    }
    this.blocks = next;
    this._keys = seen;
    this.fullRender = this._computeFullRender();
    this._dirty = true;
    if (this.anchor && !seen.has(this.anchor.key)) this.anchor = null;
    return this;
  }

  /** Refresh one block after a streaming frame updated it in place. The block
   * list is not rescanned; false means the window no longer owns the key, so
   * the caller must fall back to a full block sync. */
  updateBlock(key) {
    if (typeof key !== 'string' || !key) return false;
    if (!this._keys.has(key)) return false;
    // The block's content grew or changed, so any earlier DOM measurement for
    // it is stale. Drop only this key's measurement; layout re-estimates it now
    // and a mounted block is measured again on the next paint.
    this.heights.delete(key);
    this._dirty = true;
    return true;
  }

  _computeFullRender() {
    if (this.blocks.length > this.fullRenderMaxBlocks) return false;
    let rows = 0;
    for (const block of this.blocks) {
      rows += Number.isFinite(block.rows) ? Math.max(0, block.rows) : 1;
      if (rows > this.fullRenderMaxRows) return false;
    }
    return true;
  }

  _rebuild() {
    if (!this._dirty) return;
    const heights = new Array(this.blocks.length);
    const tops = new Array(this.blocks.length + 1);
    const index = new Map();
    tops[0] = 0;
    let total = 0;
    for (let at = 0; at < this.blocks.length; at += 1) {
      const block = this.blocks[at];
      const measured = this.heights.get(block.key);
      const height = Number.isFinite(measured) && measured >= 0 ? measured : blockEstimate(block);
      heights[at] = height;
      total += height;
      tops[at + 1] = total;
      index.set(block.key, at);
    }
    this._heights = heights;
    this._tops = tops;
    this._total = total;
    this._index = index;
    this._dirty = false;
  }

  totalHeight() {
    this._rebuild();
    return this._total;
  }

  indexOf(key) {
    this._rebuild();
    return this._index.has(key) ? this._index.get(key) : -1;
  }

  blockTop(key) {
    this._rebuild();
    const at = this.indexOf(key);
    return at < 0 ? null : this._tops[at];
  }

  blockHeight(key) {
    this._rebuild();
    const at = this.indexOf(key);
    return at < 0 ? null : this._heights[at];
  }

  activeBlockIndexAt(offset) {
    this._rebuild();
    return this._indexAtOffset(offset);
  }

  activeKeyAt(offset) {
    this._rebuild();
    const at = this._indexAtOffset(offset);
    return at < 0 ? null : this.blocks[at].key;
  }

  _indexAtOffset(offset) {
    this._rebuild();
    const count = this.blocks.length;
    if (!count) return -1;
    const value = Number(offset) || 0;
    if (value <= 0) return 0;
    if (value >= this._total) return count - 1;
    let low = 0;
    let high = count - 1;
    while (low < high) {
      const mid = (low + high + 1) >> 1;
      if (this._tops[mid] <= value) low = mid;
      else high = mid - 1;
    }
    return low;
  }

  _lowerBoundTop(offset) {
    // First block index whose top is at or after offset; count when none.
    const count = this.blocks.length;
    if (offset <= 0) return 0;
    if (offset > this._total) return count;
    let low = 0;
    let high = count;
    while (low < high) {
      const mid = (low + high) >> 1;
      if (this._tops[mid] >= offset) high = mid;
      else low = mid + 1;
    }
    return low;
  }

  _syncAnchorFromScrollTop(scrollTop) {
    this._rebuild();
    if (!this.blocks.length) { this.anchor = null; return; }
    const clamped = Math.max(0, Math.min(this.scrollTopOrValue(scrollTop), this._total));
    const at = this._indexAtOffset(clamped);
    this.anchor = { key: this.blocks[at].key, offset: this._tops[at] - clamped };
  }

  scrollTopOrValue(value) {
    const number = Number(value);
    return Number.isFinite(number) ? number : 0;
  }

  setPinned(keys) {
    const next = new Set();
    for (const key of keys ?? []) if (typeof key === 'string' && key) next.add(key);
    let changed = next.size !== this.pinned.size;
    if (!changed) {
      for (const key of next) {
        if (!this.pinned.has(key)) { changed = true; break; }
      }
    }
    this.pinned = next;
    return changed;
  }

  measure(key, height) {
    const value = Number(height);
    if (typeof key !== 'string' || !key || !Number.isFinite(value) || value < 0) return false;
    const prior = this.heights.get(key);
    if (prior !== undefined && Math.abs(prior - value) < 0.5) return false;
    if (!this.following && !this.anchor) this._syncAnchorFromScrollTop(this.scrollTop);
    this.heights.set(key, value);
    this._dirty = true;
    return true;
  }

  measureMany(entries) {
    if (!entries) return false;
    const pairs = entries instanceof Map ? [...entries.entries()]
      : Array.isArray(entries)
        ? entries.map(entry => (Array.isArray(entry) ? entry : [entry?.key, entry?.height]))
        : Object.entries(entries);
    if (!this.following && !this.anchor) this._syncAnchorFromScrollTop(this.scrollTop);
    let changed = false;
    for (const [key, height] of pairs) {
      const value = Number(height);
      if (typeof key !== 'string' || !key || !Number.isFinite(value) || value < 0) continue;
      const prior = this.heights.get(key);
      if (prior !== undefined && Math.abs(prior - value) < 0.5) continue;
      this.heights.set(key, value);
      changed = true;
    }
    if (changed) this._dirty = true;
    return changed;
  }

  handleScroll(scrollTop, viewportHeight = this.viewportHeight, { programmatic = false } = {}) {
    this.viewportHeight = Math.max(0, Number(viewportHeight) || 0);
    this._rebuild();
    const maxScroll = Math.max(0, this._total - this.viewportHeight);
    let top = this.scrollTopOrValue(scrollTop);
    top = Math.max(0, Math.min(top, maxScroll));
    if (programmatic) {
      this.scrollTop = top;
      this.lastScrollTop = top;
      if (!this.following) this._syncAnchorFromScrollTop(top);
      return { following: this.following, scrollTop: top };
    }
    const distance = this._total - top - this.viewportHeight;
    const upward = top < this.lastScrollTop - 0.5;
    const wasFollowing = this.following;
    if (this.following) {
      // Leaving the bottom requires moving beyond the follow band; a clamp
      // caused by shrinking content while pinned at the bottom keeps following.
      if (upward && distance > this.followThreshold) this.following = false;
    } else if (distance <= this.followThreshold) {
      this.following = true;
    }
    this.scrollTop = top;
    this.lastScrollTop = top;
    if (this.following) this.anchor = null;
    else this._syncAnchorFromScrollTop(top);
    return { following: this.following, scrollTop: top, changed: wasFollowing !== this.following };
  }

  followBottom() {
    this.following = true;
    this.anchor = null;
    return this.layout();
  }

  scrollToOffset(scrollTop) {
    this._rebuild();
    const maxScroll = Math.max(0, this._total - this.viewportHeight);
    const top = Math.max(0, Math.min(this.scrollTopOrValue(scrollTop), maxScroll));
    this.scrollTop = top;
    this.following = maxScroll - top <= this.followThreshold;
    if (this.following) this.anchor = null;
    else this._syncAnchorFromScrollTop(top);
    return this.layout();
  }

  scrollToKey(key, { align = 'start', padding = 0, viewportHeight = this.viewportHeight } = {}) {
    this.viewportHeight = Math.max(0, Number(viewportHeight) || 0);
    this._rebuild();
    const at = this.indexOf(key);
    if (at < 0) return null;
    const top = this._tops[at];
    const height = this._heights[at];
    const view = this.viewportHeight;
    let offset;
    if (align === 'center') offset = view / 2 - height / 2;
    else if (align === 'end') offset = view - padding - height;
    else offset = padding;
    const maxScroll = Math.max(0, this._total - view);
    const scrollTop = Math.max(0, Math.min(top - offset, maxScroll));
    offset = top - scrollTop;
    this.scrollTop = scrollTop;
    this.following = maxScroll - scrollTop <= 0.5;
    if (this.following) this.anchor = null;
    else this.anchor = { key, offset };
    return this.layout();
  }

  layout(viewportHeight = this.viewportHeight) {
    this.viewportHeight = Math.max(0, Number(viewportHeight) || 0);
    this._rebuild();
    const count = this.blocks.length;
    const total = this._total;
    const maxScroll = Math.max(0, total - this.viewportHeight);
    if (this.following) {
      this.scrollTop = maxScroll;
      this.anchor = null;
    } else {
      if (!this.anchor) this._syncAnchorFromScrollTop(Math.max(0, Math.min(this.scrollTop, maxScroll)));
      const at = this.anchor ? this.indexOf(this.anchor.key) : -1;
      if (at >= 0) {
        const desired = this._tops[at] - this.anchor.offset;
        this.scrollTop = Math.max(0, Math.min(desired, maxScroll));
        const clampedOffset = this._tops[at] - this.scrollTop;
        if (clampedOffset !== this.anchor.offset) {
          this.anchor = { key: this.anchor.key, offset: clampedOffset };
        }
      } else {
        this.scrollTop = Math.max(0, Math.min(this.scrollTop, maxScroll));
      }
    }

    let start = 0;
    let end = count;
    if (!this.fullRender && count > 0) {
      const low = this.scrollTop - this.overscan;
      const high = this.scrollTop + this.viewportHeight + this.overscan;
      if (this.following) {
        start = this._indexAtOffset(low);
        end = count;
      } else {
        start = this._indexAtOffset(low);
        end = this._lowerBoundTop(high);
        if (end <= start) end = Math.min(count, start + 1);
      }
      // The mounted range is always capped, including the base window itself.
      if (end - start > this.maxMountedBlocks) {
        if (this.following) start = end - this.maxMountedBlocks;
        else end = start + this.maxMountedBlocks;
      }
      // Follow mode keeps only the tail window: stale focus or caret pins far
      // above it must never drag the whole history into the DOM.
      if (!this.following) {
        const pins = [];
        for (const key of this.pinned) {
          const at = this.indexOf(key);
          if (at < 0) continue;
          const distance = at < start ? start - at : at >= end ? at - end + 1 : 0;
          pins.push({ at, distance });
        }
        pins.sort((a, b) => a.distance - b.distance || a.at - b.at);
        for (const pin of pins) {
          const nextStart = Math.min(start, pin.at);
          const nextEnd = Math.max(end, pin.at + 1);
          // Mount the nearest pins first; a far endpoint that would exceed
          // the DOM budget is skipped instead of mounting everything between.
          if (nextEnd - nextStart > this.maxMountedBlocks) continue;
          start = nextStart;
          end = nextEnd;
        }
      }
      start = Math.max(0, Math.min(start, count - 1));
      end = Math.max(start + 1, Math.min(end, count));
    } else if (count === 0) {
      start = 0;
      end = 0;
    }

    const blockKeys = [];
    for (let at = start; at < end; at += 1) blockKeys.push(this.blocks[at].key);
    const result = {
      key: this.key,
      full: this.fullRender,
      windowed: !this.fullRender,
      start,
      end,
      blockKeys,
      topHeight: total === 0 ? 0 : this._tops[start],
      bottomHeight: this._tops[end] === total ? 0 : total - this._tops[end],
      totalHeight: total,
      scrollTop: this.scrollTop,
      maxScroll,
      following: this.following,
      viewportHeight: this.viewportHeight,
      anchor: this.anchor ? { ...this.anchor } : null,
    };
    this.lastLayout = result;
    this.lastScrollTop = this.scrollTop;
    return result;
  }

  /** Drop message/tool payload references while keeping light geometry so an
   * inactive owner can restore its position when reopened. */
  releaseHeavy() {
    const light = [];
    let stripped = false;
    for (const block of this.blocks) {
      if (!block || typeof block.key !== 'string') continue;
      if (block.parts !== undefined || block.item !== undefined || block.tool !== undefined) stripped = true;
      const copy = { key: block.key };
      for (const field of ['estimate', 'rows', 'chars', 'turnKey']) {
        if (block[field] !== undefined) copy[field] = block[field];
      }
      light.push(copy);
    }
    if (stripped || light.length !== this.blocks.length) {
      this.blocks = light;
      this._dirty = true;
    }
    this.pinned = new Set();
    return this;
  }
}

export class TranscriptWindowStore {
  constructor(options = {}) {
    this.options = { ...(options ?? {}) };
    this.windows = new Map();
    this.positions = new Map();
    const requestedWindows = Number(options?.maxWindows);
    this.maxWindows = Number.isFinite(requestedWindows) && requestedWindows >= 1
      ? Math.floor(requestedWindows) : DEFAULT_MAX_WINDOWS;
    const requestedPositions = Number(options?.maxPositions);
    this.maxPositions = Number.isFinite(requestedPositions) && requestedPositions >= 0
      ? Math.floor(requestedPositions) : DEFAULT_MAX_POSITIONS;
  }

  get size() {
    return this.windows.size;
  }

  _touch(key, win) {
    this.windows.delete(key);
    this.windows.set(key, win);
  }

  _rememberPosition(key, win) {
    if (this.maxPositions <= 0) return;
    this.positions.delete(key);
    this.positions.set(key, {
      scrollTop: win.scrollTop,
      following: win.following,
      anchor: win.anchor ? { ...win.anchor } : null,
      viewportHeight: win.viewportHeight,
      blocks: win.blocks.map(block => ({ ...block })),
    });
    while (this.positions.size > this.maxPositions) {
      this.positions.delete(this.positions.keys().next().value);
    }
  }

  _evict() {
    while (this.windows.size > this.maxWindows) {
      const oldest = this.windows.keys().next().value;
      const win = this.windows.get(oldest);
      win.releaseHeavy();
      this._rememberPosition(oldest, win);
      this.windows.delete(oldest);
    }
  }

  open(ownerKey, { blocks, viewportHeight, following } = {}) {
    const key = String(ownerKey ?? '');
    let win = this.windows.get(key);
    if (!win) {
      const saved = this.positions.get(key) ?? null;
      if (saved) this.positions.delete(key);
      win = new TranscriptWindow({
        ...this.options,
        key,
        blocks: blocks ?? saved?.blocks ?? [],
        viewportHeight: viewportHeight ?? saved?.viewportHeight ?? this.options.viewportHeight,
        following: following !== undefined ? following : saved ? saved.following : this.options.following,
        scrollTop: saved?.scrollTop,
        anchor: saved?.anchor,
      });
      this.windows.set(key, win);
      this._evict();
    } else {
      this._touch(key, win);
      if (blocks !== undefined) win.setBlocks(blocks);
      if (viewportHeight !== undefined) win.viewportHeight = Math.max(0, Number(viewportHeight) || 0);
      if (following !== undefined) {
        win.following = following === true;
        if (win.following) win.anchor = null;
      }
    }
    // Only the active session keeps its message and tool payloads; other
    // owners retain a light block list for layout and position restoration.
    for (const [otherKey, other] of this.windows) {
      if (otherKey !== key) other.releaseHeavy();
    }
    return win;
  }

  windowFor(ownerKey) {
    return this.windows.get(String(ownerKey ?? '')) ?? null;
  }

  delete(ownerKey) {
    const key = String(ownerKey ?? '');
    this.positions.delete(key);
    return this.windows.delete(key);
  }

  keys() {
    return [...this.windows.keys()];
  }

  clear() {
    this.windows.clear();
    this.positions.clear();
  }
}

/** Build the same literal, case-insensitive matcher the find bar always used. */
export function createFindMatcher(query) {
  const text = String(query ?? '').trim();
  if (!text) return null;
  const escaped = Array.from(text)
    .map(char => '\\^$.*+?()[]{}|'.includes(char) ? `\\${char}` : char)
    .join('');
  return new RegExp(escaped, 'giu');
}

/**
 * Search every logical message entry, mounted or not.
 * @param {Array<{key:string, blockKey:string, text:string}>} entries
 * @param {string} query
 */
export function findEntries(entries, query) {
  const matcher = createFindMatcher(query);
  if (!matcher) return [];
  const matches = [];
  for (const entry of entries ?? []) {
    if (!entry || typeof entry.key !== 'string' || typeof entry.blockKey !== 'string') continue;
    const text = typeof entry.text === 'string' ? entry.text : '';
    let ordinal = 0;
    for (const found of text.matchAll(matcher)) {
      const matched = found[0];
      if (!matched) continue;
      const start = found.index ?? 0;
      matches.push({
        entryKey: entry.key,
        blockKey: entry.blockKey,
        start,
        end: start + matched.length,
        ordinal,
        text: matched,
      });
      ordinal += 1;
    }
  }
  return matches;
}

export function moveFindMatch(selected, direction, total) {
  const count = Number(total) || 0;
  if (count <= 0) return 0;
  const at = Math.max(0, Math.min(Number(selected) || 0, count - 1));
  const step = Number(direction) < 0 ? -1 : 1;
  return (at + step + count) % count;
}

/** Assistant prose a streaming frame may extend in place. Mirrors the
 * conversation projection's rule: runtime notices, compaction summaries and
 * side-question rows are never assistant text. */
function streamingAssistantMessage(message) {
  if (!message || message.role !== 'assistant' || typeof message.text !== 'string') return false;
  if (message.kind === 'runtime_notice' || message.kind === 'compaction_summary') return false;
  return message.btw === undefined;
}

/**
 * Advance the one streaming assistant message inside an already-projected
 * transcript plan. Only the derived item, its block estimate and its find
 * entry change; the rest of the history is never reprojected or rescanned.
 *
 * Returns the updated item, or null when the frame must fall back to a full
 * conversation render: missing plan, another source/session owner, a message
 * not yet projected, a structure mismatch, a non-append text change, or a
 * window that no longer owns the block. Nothing is mutated when null is
 * returned.
 *
 * @param {{plan:any, owner:string, messageId:string|null|undefined, message:any,
 *   estimateBlock?:((block:any)=>number)|null,
 *   window?:{updateBlock?:(key:string)=>boolean}|null}} options
 */
export function updateStreamingPlanItem({
  plan, owner, messageId, message, estimateBlock = null, window: win = null,
} = {}) {
  if (!plan || typeof plan !== 'object' || plan.owner !== owner) return null;
  if (messageId == null || messageId === '' || !streamingAssistantMessage(message)) return null;
  const blockKey = plan.messageBlock?.get(String(messageId));
  if (!blockKey) return null;
  const block = plan.blockByKey?.get(blockKey);
  if (!block || !Array.isArray(block.parts)) return null;
  let part = null;
  for (const candidate of block.parts) {
    if (candidate.kind !== 'assistant' || candidate.item?.message?.id !== messageId) continue;
    if (part) return null;
    part = candidate;
  }
  if (!part || !part.item || part.item.kind !== 'narration' || part.item.terminal) return null;
  const previous = part.item;
  const previousMessage = previous.message;
  if (!streamingAssistantMessage(previousMessage) || previousMessage.id !== message.id) return null;
  if (typeof previous.text !== 'string') return null;
  if (typeof message.seq === 'number' && typeof previousMessage.seq === 'number'
    && message.seq !== previousMessage.seq) return null;
  // A delta only appends to the same text. A reset or replacement changes the
  // shape the full projection must reclassify.
  if (!message.text.startsWith(previous.text)) return null;
  const key = `message:${messageId}`;
  const entry = plan.entryByKey?.get(key);
  if (!entry || entry.blockKey !== blockKey) return null;
  // Resolve the owning turn preview by its base turn key (continuation chunks
  // carry the turn's base key), but never scan the turn list per frame.
  let turnEntry = null;
  if (Array.isArray(plan.turnEntries) && plan.turnEntries.length > 0) {
    if (!(plan.turnEntryByKey instanceof Map)) return null;
    const turnKey = typeof block.turnKey === 'string' && block.turnKey ? block.turnKey : block.key;
    turnEntry = plan.turnEntryByKey.get(turnKey) ?? null;
    if (turnEntry) {
      if (turnEntry.blockKey !== turnKey || typeof turnEntry.narrationText !== 'string') return null;
    } else if (block.turnKey !== block.key || turnKey.startsWith('turn:')) {
      return null;
    }
  }
  if (win) {
    if (typeof win.updateBlock !== 'function') return null;
    if (!win.updateBlock(block.key)) return null;
  }
  const item = { ...previous, message, streaming: true, text: message.text };
  part.item = item;
  if (typeof estimateBlock === 'function') block.estimate = estimateBlock(block);
  entry.text = String(item.text ?? '');
  if (Array.isArray(item.filePaths)) entry.filePaths = [...item.filePaths];
  if (turnEntry) {
    turnEntry.narrationText = String(item.text ?? '');
    if (typeof plan.onTurnEntryUpdated === 'function') plan.onTurnEntryUpdated(turnEntry);
  }
  return item;
}
