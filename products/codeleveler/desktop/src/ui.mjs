// Small DOM and overlay primitives shared by the desktop views. Every overlay
// is a real element in the document (never native title/popup chrome), which
// keeps positioning and theming identical across platforms.

import { icon } from './icons.mjs';

/** @param {string} tag @param {string} [className] @param {string} [text] */
export function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

/** @param {string} name @param {object} [options] */
export function iconNode(name, options) { return icon(name, options); }

/** @param {HTMLElement} parent @param {Node[]} children */
export function append(parent, ...children) {
  for (const child of children) if (child) parent.append(child);
  return parent;
}

/** A button with an icon and an accessible name. */
export function iconButton(name, label, { size = 16, className = 'icon-button', tooltip, keys, onClick } = {}) {
  const button = el('button', className);
  button.type = 'button';
  button.setAttribute('aria-label', label);
  if (tooltip) button.dataset.tooltip = tooltip;
  if (keys) button.dataset.keys = keys;
  button.append(icon(name, { size }));
  if (onClick) button.addEventListener('click', onClick);
  return button;
}

/* ------------------------------------------------------------------ tooltip */

let tooltipNode = null;
let tooltipAnchor = null;
let tooltipTimer = null;

function ensureTooltip() {
  if (tooltipNode) return tooltipNode;
  tooltipNode = el('div', 'ui-tooltip');
  tooltipNode.setAttribute('role', 'tooltip');
  tooltipNode.hidden = true;
  const label = el('span', 'ui-tooltip-label');
  const keys = el('span', 'ui-tooltip-keys');
  tooltipNode.append(label, keys);
  document.body.append(tooltipNode);
  return tooltipNode;
}

export function showTooltip(anchor) {
  if (!anchor?.isConnected || !anchor.dataset.tooltip) return;
  const node = ensureTooltip();
  node.querySelector('.ui-tooltip-label').textContent = anchor.dataset.tooltip;
  const parts = (anchor.dataset.keys ?? '').split(' ').filter(Boolean);
  node.querySelector('.ui-tooltip-keys').replaceChildren(...parts.map(key => el('kbd', undefined, key)));
  node.hidden = false;
  const rect = anchor.getBoundingClientRect();
  const box = node.getBoundingClientRect();
  let side = anchor.dataset.tooltipSide || (anchor.closest('.sidebar') ? 'right' : 'bottom');
  let left = 0;
  let top = 0;
  if (side === 'right') {
    left = rect.right + 10;
    top = rect.top + rect.height / 2 - box.height / 2;
    if (left + box.width > innerWidth - 8) { left = rect.left - box.width - 10; side = 'left'; }
  } else if (side === 'top') {
    left = rect.left + rect.width / 2 - box.width / 2;
    top = rect.top - box.height - 8;
  } else {
    left = rect.left + rect.width / 2 - box.width / 2;
    top = rect.bottom + 8;
    if (top + box.height > innerHeight - 8) { top = rect.top - box.height - 8; side = 'top'; }
  }
  left = Math.max(8, Math.min(innerWidth - box.width - 8, left));
  top = Math.max(8, Math.min(innerHeight - box.height - 8, top));
  node.dataset.side = side;
  node.style.left = `${Math.round(left)}px`;
  node.style.top = `${Math.round(top)}px`;
  if (tooltipAnchor !== anchor) {
    tooltipAnchor?.removeAttribute('aria-describedby');
    tooltipAnchor = anchor;
    anchor.setAttribute('aria-describedby', 'ui-tooltip-live');
  }
  node.id = 'ui-tooltip-live';
}

export function hideTooltip() {
  if (tooltipTimer) { clearTimeout(tooltipTimer); tooltipTimer = null; }
  if (tooltipNode) tooltipNode.hidden = true;
  tooltipAnchor?.removeAttribute('aria-describedby');
  tooltipAnchor = null;
}

function scheduleTooltip(anchor, delay = 450) {
  if (tooltipAnchor === anchor && tooltipNode && !tooltipNode.hidden) return;
  clearTimeout(tooltipTimer);
  tooltipTimer = setTimeout(() => showTooltip(anchor), delay);
}

export function installTooltips() {
  document.addEventListener('pointerover', event => {
    const anchor = event.target.closest?.('[data-tooltip]');
    if (!anchor || anchor.contains(event.relatedTarget)) return;
    scheduleTooltip(anchor);
  });
  document.addEventListener('pointerout', event => {
    const anchor = event.target.closest?.('[data-tooltip]');
    if (!anchor || anchor.contains(event.relatedTarget)) return;
    hideTooltip();
  });
  document.addEventListener('focusin', event => {
    const anchor = event.target.closest?.('[data-tooltip]');
    if (anchor && anchor.matches(':focus-visible')) scheduleTooltip(anchor, 0);
  });
  document.addEventListener('focusout', event => { if (event.target.closest?.('[data-tooltip]')) hideTooltip(); });
  document.addEventListener('pointerdown', hideTooltip, true);
  document.addEventListener('keydown', event => { if (event.key === 'Escape') hideTooltip(); }, true);
  window.addEventListener('resize', hideTooltip);
  document.addEventListener('scroll', hideTooltip, true);
}

/* -------------------------------------------------------------------- toast */

let toastHost = null;
let toastTimer = null;

/** @param {string} text @param {{tone?:'info'|'success'|'warning'|'error', holdMs?:number, action?:{label:string,onClick:()=>void}}} [options] */
export function toast(text, { tone = 'info', holdMs = 3000, action = null } = {}) {
  toastHost ??= el('div', 'toast-host');
  if (!toastHost.isConnected) document.body.append(toastHost);
  const message = String(text ?? '');
  const existing = toastHost.firstElementChild;
  // Collapse repeated identical notices into the visible toast instead of
  // stacking or re-animating duplicate feedback.
  if (existing && existing.dataset.tone === tone && !action && !existing.querySelector('.toast-action')
    && existing.querySelector('.toast-text')?.textContent === message) {
    clearTimeout(toastTimer);
    toastHost.replaceChildren(existing);
    toastTimer = setTimeout(() => dismissToast(existing), holdMs);
    return;
  }
  const node = el('div', 'toast');
  node.dataset.tone = tone;
  node.setAttribute('role', tone === 'error' ? 'alert' : 'status');
  node.setAttribute('aria-live', tone === 'error' ? 'assertive' : 'polite');
  node.setAttribute('aria-atomic', 'true');
  const glyph = { success: 'checkCircle', error: 'xCircle', warning: 'alert', info: 'info' }[tone] ?? 'info';
  node.append(icon(glyph, { size: 16 }), el('span', 'toast-text', message));
  if (action) {
    const button = el('button', 'toast-action', action.label);
    button.type = 'button';
    button.addEventListener('click', () => { action.onClick(); node.remove(); });
    node.append(button);
  }
  toastHost.replaceChildren(node);
  removeAnimation(node);
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => dismissToast(node), holdMs);
}

function dismissToast(node) {
  if (!node.isConnected) return;
  node.classList.add('leaving');
  setTimeout(() => node.remove(), 180);
}

function removeAnimation(node) {
  node.classList.remove('entering');
  void node.offsetWidth;
  node.classList.add('entering');
}

/* --------------------------------------------------------------------- menu */

/**
 * @typedef {{label?:string, icon?:string, image?:string, shortcut?:string, disabled?:boolean,
 *   danger?:boolean, badge?:string, checked?:boolean, divider?:boolean,
 *   heading?:string, onSelect?:()=>void, title?:string}} MenuItem
 */

let activeMenu = null;
let activePopover = null;

/** Close the header popover without moving focus. */
export function closePopover() {
  if (!activePopover) return;
  const { node, anchor, controller } = activePopover;
  activePopover = null;
  controller.abort();
  anchor.setAttribute('aria-expanded', 'false');
  node.remove();
  window.dispatchEvent(new Event('ui-overlay-change'));
}

// A modal <dialog> lives in the browser's top layer; anything appended to
// document.body is painted behind it and cannot receive pointer events.
// Menus opened from inside Settings must join the same top-layer subtree.
function overlayHost() {
  const dialog = [...document.querySelectorAll('dialog[open]')].at(-1);
  return dialog ?? document.body;
}

/**
 * Open a header-anchored panel. The caller renders arbitrary content into the
 * panel; Escape and outside pointerdown close it and restore trigger focus.
 * @param {{anchor:HTMLElement,width?:number,align?:'start'|'end'|'center',className?:string,render:(node:HTMLElement)=>void}} options
 */
export function openPopover({ anchor, width = 336, align = 'start', className = '', render }) {
  closePopover();
  closeMenu();
  const node = el('div', `menu header-popover ${className}`.trim());
  node.setAttribute('role', 'dialog');
  node.style.minWidth = `${width}px`;
  node.style.maxWidth = 'min(400px, calc(100vw - 32px))';
  render(node);
  overlayHost().append(node);
  window.dispatchEvent(new Event('ui-overlay-change'));
  const controller = new AbortController();
  activePopover = { node, anchor, controller };
  anchor.setAttribute('aria-expanded', 'true');
  const rect = anchor.getBoundingClientRect();
  const box = node.getBoundingClientRect();
  const placed = popoverPlacement({
    anchor: rect,
    panel: { width: box.width, height: box.height },
    viewport: { width: innerWidth, height: innerHeight },
    align,
    minLeft: conversationPaneLeft(),
  });
  // Shrink only when the preferred width would leave the conversation pane.
  // The right edge stays on the trigger either way.
  if (box.width > 0 && placed.width + 0.5 < box.width) {
    node.style.minWidth = '0px';
    node.style.maxWidth = `${placed.width}px`;
    node.style.width = `${placed.width}px`;
  }
  node.style.left = `${placed.left}px`;
  node.style.top = `${placed.top}px`;
  const focusable = node.querySelector('button:not([disabled]), [href], [tabindex="0"]');
  focusable?.focus({ preventScroll: true });
  node.addEventListener('keydown', event => {
    if (event.key !== 'Escape') return;
    event.preventDefault();
    event.stopPropagation();
    closePopover();
    anchor.focus();
  });
  setTimeout(() => {
    const onPointer = event => {
      if (!node.contains(event.target) && !anchor.contains(event.target)) {
        closePopover();
      }
    };
    document.addEventListener('pointerdown', onPointer, { capture: true, signal: controller.signal });
  }, 0);
  return node;
}

export function closeMenu() {
  if (!activeMenu) return;
  const hadFocus = activeMenu.node.contains(document.activeElement);
  if (activeMenu.onDocKey) document.removeEventListener('keydown', activeMenu.onDocKey, true);
  if (activeMenu.onPointer) document.removeEventListener('pointerdown', activeMenu.onPointer, true);
  activeMenu.node.remove();
  window.dispatchEvent(new Event('ui-overlay-change'));
  activeMenu.anchor?.setAttribute('aria-expanded', 'false');
  const { restoreFocus, anchor } = activeMenu;
  activeMenu = null;
  if ((restoreFocus || hadFocus) && anchor?.isConnected) anchor.focus();
}

/**
 * Place a header popover. End alignment keeps the panel's right edge on the
 * trigger. When that would cross `minLeft` (the conversation pane, not the
 * window edge), the panel shrinks instead of sliding over the sidebar.
 * @param {{anchor:{left:number,right:number,top:number,bottom:number},
 *   panel:{width:number,height:number}, viewport:{width:number,height:number},
 *   align?:'start'|'end'|'center', minLeft?:number, margin?:number, gap?:number}} options
 */
export function popoverPlacement({ anchor, panel, viewport, align = 'start', minLeft = 16, margin = 16, gap = 5 }) {
  let width = panel.width;
  let left = align === 'end'
    ? anchor.right - width
    : align === 'center'
      ? (anchor.left + anchor.right - width) / 2
      : anchor.left;
  if (align === 'end' && width > 0 && left < minLeft) {
    const room = Math.floor(anchor.right - minLeft);
    width = Math.min(width, Math.max(0, room));
    left = anchor.right - width;
  }
  const maxLeft = viewport.width - width - margin;
  left = Math.min(Math.max(minLeft, left), Math.max(minLeft, maxLeft));
  let top = anchor.bottom + gap;
  if (top + panel.height > viewport.height - 12) top = Math.max(12, anchor.top - panel.height - gap);
  return { left: Math.round(left), top: Math.round(top), width: Math.round(width) };
}

/** The conversation column's left edge. A popover may not cover the sidebar. */
function conversationPaneLeft() {
  const main = document.getElementById('main');
  if (!main) return 16;
  return Math.max(16, Math.round(main.getBoundingClientRect().left) + 8);
}

/** Place a context menu at the pointer, flipping when the edge has no room. */
export function menuAtPoint(point, size, viewport, margin = 8) {
  const width = size.width;
  const height = size.height;
  let left = point.x;
  let top = point.y;
  if (left + width > viewport.width - margin) left = point.x - width;
  if (top + height > viewport.height - margin) top = point.y - height;
  const maxLeft = Math.max(margin, viewport.width - width - margin);
  left = Math.min(Math.max(margin, left), maxLeft);
  const maxTop = Math.max(margin, viewport.height - height - margin);
  top = Math.min(Math.max(margin, top), maxTop);
  return { left: Math.round(left), top: Math.round(top) };
}

/**
 * @param {{anchor:HTMLElement, items:MenuItem[], align?:'start'|'end'|'center',
 *   width?:number, side?:'bottom'|'top', className?:string,
 *   point?:{x:number,y:number}|null}} options
 */
export function openMenu({ anchor, items, align = 'start', width = 220, side = 'bottom', className = '', point = null }) {
  closePopover();
  closeMenu();
  const node = el('div', `menu ${className}`.trim());
  node.setAttribute('role', 'menu');
  node.style.minWidth = `min(${width}px, calc(100vw - 16px))`;
  let focusable = [];
  for (const item of items) {
    if (item.divider) { node.append(el('div', 'menu-divider')); continue; }
    if (item.heading) { node.append(el('div', 'menu-heading', item.heading)); continue; }
    const button = el('button', 'menu-item');
    button.type = 'button';
    button.setAttribute('role', item.checked === undefined ? 'menuitem' : 'menuitemradio');
    if (item.checked !== undefined) button.setAttribute('aria-checked', String(!!item.checked));
    if (item.disabled) button.disabled = true;
    if (item.danger) button.dataset.danger = 'true';
    if (item.title) button.title = item.title;
    if (item.image) {
      const image = el('img', 'menu-image');
      image.src = item.image;
      image.alt = '';
      image.width = 16;
      image.height = 16;
      button.append(image);
    } else if (item.icon) button.append(icon(item.icon, { size: 16 }));
    else if (item.checked !== undefined) button.append(el('span', 'menu-check', item.checked ? '✓' : ''));
    else button.append(el('span', 'menu-check'));
    const label = el('span', 'menu-label', item.label ?? '');
    button.append(label);
    if (item.badge) {
      const badge = el('span', 'badge-unconnected', item.badge);
      button.append(badge);
    }
    if (item.shortcut) button.append(el('span', 'menu-shortcut', item.shortcut));
    if (!item.disabled) {
      button.addEventListener('click', () => {
        closeMenu();
        item.onSelect?.();
      });
      focusable.push(button);
    }
    node.append(button);
  }
  overlayHost().append(node);
  window.dispatchEvent(new Event('ui-overlay-change'));
  const onDocKey = event => {
    if (event.key !== 'Escape') return;
    event.preventDefault();
    closeMenu();
    anchor.focus();
  };
  document.addEventListener('keydown', onDocKey, true);
  // The pointerdown listener belongs to this menu and must die with it.
  // A stale listener from an earlier menu would close the next menu during
  // its pointerdown, so the click never reaches the item.
  const entry = { node, anchor, restoreFocus: false, onDocKey, onPointer: null };
  activeMenu = entry;
  setTimeout(() => {
    if (activeMenu !== entry) return;
    const onPointer = event => {
      if (!node.contains(event.target) && !anchor.contains(event.target)) {
        document.removeEventListener('pointerdown', onPointer, true);
        entry.onPointer = null;
        closeMenu();
      }
    };
    entry.onPointer = onPointer;
    document.addEventListener('pointerdown', onPointer, true);
  }, 0);
  anchor.setAttribute('aria-expanded', 'true');
  const box = node.getBoundingClientRect();
  let left;
  let top;
  if (point && Number.isFinite(point.x) && Number.isFinite(point.y)) {
    ({ left, top } = menuAtPoint(point, box, { width: innerWidth, height: innerHeight }));
  } else {
    const rect = anchor.getBoundingClientRect();
    left = align === 'end' ? rect.right - box.width : align === 'center' ? rect.left + rect.width / 2 - box.width / 2 : rect.left;
    // Prefer the requested side when it fits. Otherwise use the larger
    // space and scroll within it, leaving the trigger accessible.
    const above = Math.floor(rect.top - 6 - 8);
    const below = Math.floor(innerHeight - rect.bottom - 6 - 8);
    const fits = (side === 'top' ? above : below) >= box.height;
    const onTop = fits ? side === 'top' : above > below;
    const room = Math.max(42, onTop ? above : below);
    const height = Math.min(box.height, room);
    if (height < box.height) node.style.maxHeight = `${height}px`;
    node.dataset.side = onTop ? 'top' : 'bottom';
    top = onTop ? rect.top - height - 6 : rect.bottom + 6;
    top = Math.max(8, Math.min(innerHeight - height - 8, top));
    left = Math.max(8, Math.min(innerWidth - box.width - 8, left));
    left = Math.round(left);
    top = Math.round(top);
  }
  node.style.left = `${left}px`;
  node.style.top = `${top}px`;
  const focusItem = button => {
    if (!button) return;
    button.focus({ preventScroll: true });
    button.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  };
  // A pointer menu stays under the cursor. Focusing the first row would draw
  // the accent ring before the pointer has chosen anything. Arrow keys still
  // move, because the menu itself holds focus until a row takes it.
  if (point && Number.isFinite(point.x) && Number.isFinite(point.y)) {
    node.tabIndex = -1;
    node.focus({ preventScroll: true });
  } else {
    const selected = focusable.find(button => button.getAttribute('aria-checked') === 'true') ?? focusable[0];
    focusItem(selected);
  }
  node.addEventListener('keydown', event => {
    if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeMenu(); anchor.focus(); return; }
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
    event.preventDefault();
    const at = focusable.indexOf(document.activeElement);
    const next = at < 0
      ? (event.key === 'ArrowUp' || event.key === 'End' ? focusable.length - 1 : 0)
      : event.key === 'Home' ? 0 : event.key === 'End' ? focusable.length - 1
        : (at + (event.key === 'ArrowDown' ? 1 : -1) + focusable.length) % focusable.length;
    focusItem(focusable[next]);
  });
  return node;
}

/* ------------------------------------------------------------------- dialog */

const dialogSessions = new WeakMap();

function isUsableFocusTarget(node) {
  if (!node || node === document.body || node === document.documentElement) return false;
  if (!node.isConnected) return false;
  if (node.disabled || node.hidden) return false;
  if (node.closest?.('[inert]')) return false;
  const owner = node.closest?.('dialog');
  if (owner && !owner.open) return false;
  const rect = node.getBoundingClientRect?.();
  if (!rect || rect.width <= 0 || rect.height <= 0) return false;
  return true;
}

function resolveFocusNode(source, root) {
  if (typeof source === 'function') return source();
  if (typeof source === 'string') return root.querySelector(source);
  return source ?? null;
}

function captureDialogTrigger(dialog) {
  const active = document.activeElement;
  if (!active || active === dialog || dialog.contains(active)) return null;
  return isUsableFocusTarget(active) ? active : null;
}

function isFocusableInDialog(node) {
  if (!node || node === document.body || !node.isConnected) return false;
  if (node.disabled || node.hidden) return false;
  if (node.getAttribute('type') === 'hidden') return false;
  if (node.closest?.('[inert]')) return false;
  const rect = node.getBoundingClientRect?.();
  if (!rect || rect.width <= 0 || rect.height <= 0) return false;
  return true;
}

function focusDialogInitial(dialog, initialFocus) {
  let target = null;
  if (initialFocus != null) {
    const candidate = resolveFocusNode(initialFocus, dialog);
    // Native focus containment: a target outside the dialog is ignored rather
    // than moving focus out of the modal top layer.
    if (candidate === dialog) target = dialog;
    else if (candidate && dialog.contains(candidate) && isFocusableInDialog(candidate)) target = candidate;
  }
  if (!target) {
    const autofocus = dialog.querySelector('[autofocus]');
    if (autofocus && isFocusableInDialog(autofocus)) target = autofocus;
  }
  if (!target) {
    const candidates = [...dialog.querySelectorAll('button, [href], input, select, textarea, [tabindex]')];
    target = candidates.find(node => isFocusableInDialog(node) && node.getAttribute('tabindex') !== '-1') ?? null;
  }
  if (!target) {
    if (!dialog.hasAttribute('tabindex')) dialog.setAttribute('tabindex', '-1');
    target = dialog;
  }
  target.focus({ preventScroll: true });
}

/**
 * Open an existing native <dialog> as a modal. Mounts it if detached, binds a
 * single set of cancel/close (and optional backdrop) listeners, restores focus
 * to the return target on close, and invokes onClose exactly once per open.
 * @param {HTMLDialogElement} dialog
 * @param {{initialFocus?:Element|string|(()=>Element|null),
 *   returnFocus?:Element|string|(()=>Element|null),
 *   removeOnClose?:boolean, closeOnBackdrop?:boolean,
 *   onClose?:(reason:string)=>void}} [options]
 */
export function openDialog(dialog, {
  initialFocus = null,
  returnFocus = null,
  removeOnClose = false,
  closeOnBackdrop = false,
  onClose = null,
} = {}) {
  if (!dialog || dialog.tagName !== 'DIALOG' || typeof dialog.showModal !== 'function') {
    throw new TypeError('openDialog requires a native <dialog> element');
  }
  const existing = dialogSessions.get(dialog);
  if (existing?.active) {
    if (dialog.open) return dialog;
    // A same-task reopen can race a queued native close event: settle the
    // stale session synchronously instead of stacking another set of listeners.
    existing.close('close');
  }

  const trigger = captureDialogTrigger(dialog);
  if (!dialog.isConnected) document.body.append(dialog);

  const controller = new AbortController();
  const { signal } = controller;
  const session = { active: true, close: null };
  dialogSessions.set(dialog, session);

  const restoreTarget = () => {
    if (returnFocus != null) {
      const explicit = resolveFocusNode(returnFocus, document);
      if (isUsableFocusTarget(explicit)) return explicit;
    }
    if (isUsableFocusTarget(trigger)) return trigger;
    for (const selector of ['#message', '#new-session']) {
      const fallback = document.querySelector(selector);
      if (isUsableFocusTarget(fallback)) return fallback;
    }
    return null;
  };

  const close = reason => {
    if (!session.active) return;
    session.active = false;
    controller.abort();
    if (dialogSessions.get(dialog) === session) dialogSessions.delete(dialog);
    if (dialog.open) dialog.close();
    // A close listener on the dialog may have reopened it through openDialog.
    const superseded = dialogSessions.has(dialog);
    if (!superseded) {
      if (removeOnClose) dialog.remove();
      window.dispatchEvent(new Event('ui-overlay-change'));
      restoreTarget()?.focus({ preventScroll: true });
    }
    onClose?.(reason);
  };
  session.close = close;

  dialog.addEventListener('close', () => {
    // Ignore a stale close event queued by an earlier close while this session
    // has already reopened the same dialog.
    if (dialog.open) return;
    close('close');
  }, { signal });

  dialog.addEventListener('cancel', event => {
    // Business handlers may reserve the cancel action (for example while a
    // save is in flight). Only close when no earlier listener blocked it.
    if (event.defaultPrevented) return;
    event.preventDefault();
    close('cancel');
  }, { signal });

  if (closeOnBackdrop) {
    let pressedBackdrop = false;
    dialog.addEventListener('pointerdown', event => {
      pressedBackdrop = event.target === dialog;
    }, { signal });
    dialog.addEventListener('click', event => {
      const fromBackdrop = pressedBackdrop;
      pressedBackdrop = false;
      if (!fromBackdrop || event.target !== dialog) return;
      if (event.button && event.button !== 0) return;
      close('backdrop');
    }, { signal });
  }

  try {
    if (!dialog.open) dialog.showModal();
  } catch (error) {
    session.active = false;
    controller.abort();
    if (dialogSessions.get(dialog) === session) dialogSessions.delete(dialog);
    throw error;
  }
  window.dispatchEvent(new Event('ui-overlay-change'));
  focusDialogInitial(dialog, initialFocus);
  return dialog;
}

/**
 * Close a dialog opened with openDialog, running the same cleanup, focus
 * restore and onClose callback as a native close. Falls back to dialog.close()
 * when the dialog was not opened through openDialog.
 * @param {HTMLDialogElement} dialog
 * @param {string} [reason]
 */
export function closeDialog(dialog, reason = 'close') {
  const session = dialog ? dialogSessions.get(dialog) : null;
  if (session?.active) {
    session.close(reason);
    return true;
  }
  if (dialog?.open) dialog.close();
  return false;
}

/** A confirm dialog rendered with native <dialog>. @param {{title:string, body:string, confirm?:string, cancel?:string, danger?:boolean}} options */
export function confirmDialog({ title, body, confirm = '确认', cancel = '取消', danger = false }) {
  return new Promise(resolve => {
    const dialog = el('dialog', 'modal confirm-modal');
    dialog.setAttribute('aria-label', title);
    const form = el('form', 'modal-card');
    form.method = 'dialog';
    const head = el('div', 'modal-head');
    head.append(el('h2', undefined, title));
    const text = el('p', 'confirm-body', body);
    const actions = el('div', 'modal-actions');
    const cancelButton = el('button', 'button secondary', cancel);
    const confirmButton = el('button', `button ${danger ? 'danger' : 'primary'}`, confirm);
    cancelButton.type = 'button'; confirmButton.type = 'button';
    actions.append(cancelButton, confirmButton);
    form.append(head, text, actions);
    dialog.append(form);

    let settled = false;
    const settle = value => {
      if (settled) return;
      settled = true;
      resolve(value);
    };
    cancelButton.addEventListener('click', () => { settle(false); closeDialog(dialog, 'cancel'); });
    confirmButton.addEventListener('click', () => { settle(true); closeDialog(dialog, 'confirm'); });

    // Only an explicitly focused action button may handle Enter. Anywhere
    // else Enter could implicitly submit the form (closing a danger confirm
    // or leaving the promise pending), so it is refused.
    dialog.addEventListener('keydown', event => {
      if (event.key !== 'Enter' || event.defaultPrevented) return;
      if (event.target === cancelButton || event.target === confirmButton) return;
      event.preventDefault();
      event.stopPropagation();
    });

    openDialog(dialog, {
      initialFocus: cancelButton,
      removeOnClose: true,
      onClose: () => settle(false),
    });
  });
}

/* --------------------------------------------------------------------- tabs */

const tabStates = new WeakMap();

function collectTabs(tablist) {
  let tabs = [...tablist.querySelectorAll('[role="tab"]')];
  if (!tabs.length) tabs = [...tablist.querySelectorAll('[data-tab]')];
  if (!tabs.length) {
    tabs = [...tablist.children].filter(child =>
      child.tagName === 'BUTTON' || child.tagName === 'A' || child.getAttribute('role') === 'tab');
  }
  return tabs;
}

function isTabDisabled(tab) {
  return tab.disabled === true
    || tab.hasAttribute('disabled')
    || tab.getAttribute('aria-disabled') === 'true';
}

function findMarkedTab(tabs) {
  return tabs.find(tab => !isTabDisabled(tab) && (
    tab.getAttribute('aria-selected') === 'true'
    || tab.classList.contains('active')
    || tab.classList.contains('selected')
    || tab.classList.contains('is-active')
  )) ?? null;
}

function syncTabs(tablist, forced) {
  if (tablist.getAttribute('role') !== 'tablist') tablist.setAttribute('role', 'tablist');
  const state = tabStates.get(tablist);
  const tabs = collectTabs(tablist);
  // Rendered markup is authoritative: pages rebuild tabs with the active
  // class or aria-selected already set from their own state, while forced
  // wins for a click or keyboard activation handled in this module.
  let selected = forced ?? findMarkedTab(tabs) ?? null;
  if (!selected || !tabs.includes(selected) || isTabDisabled(selected)) {
    const remembered = state?.selected && tabs.includes(state.selected) && !isTabDisabled(state.selected)
      ? state.selected : null;
    selected = findMarkedTab(tabs) ?? remembered ?? tabs.find(tab => !isTabDisabled(tab)) ?? null;
  }
  if (state) state.selected = selected;
  for (const tab of tabs) {
    if (tab.getAttribute('role') !== 'tab') tab.setAttribute('role', 'tab');
    const active = tab === selected;
    tab.setAttribute('aria-selected', active ? 'true' : 'false');
    tab.setAttribute('tabindex', active ? '0' : '-1');
  }
  return { tabs, selected };
}

function tabAttribute(tab, name) {
  return tab?.getAttribute?.(name) ?? null;
}

function isDetachedTab(node) {
  if (!node || node.isConnected) return false;
  return tabAttribute(node, 'role') === 'tab'
    || tabAttribute(node, 'data-tab') != null
    || tabAttribute(node, 'data-key') != null;
}

function findReplacementTab(tab, tablist) {
  if (tab.isConnected) return tab;
  const doc = tablist.ownerDocument ?? (typeof document !== 'undefined' ? document : null);
  const candidates = [];
  const roots = [];
  if (tablist.isConnected && tablist.querySelectorAll) roots.push(tablist);
  if (doc?.querySelectorAll) roots.push(doc);
  else if (!roots.length && tablist.querySelectorAll) roots.push(tablist);
  for (const root of roots) {
    for (const node of root.querySelectorAll('[role="tab"], [data-tab], [data-key]')) {
      if (node !== tab && !candidates.includes(node)) candidates.push(node);
    }
  }
  for (const name of ['data-key', 'data-tab']) {
    const value = tabAttribute(tab, name);
    if (value == null || value === '') continue;
    const match = candidates.find(node => tabAttribute(node, name) === value);
    if (match) return match;
  }
  const id = tabAttribute(tab, 'id');
  if (id) {
    const match = candidates.find(node => tabAttribute(node, 'id') === id);
    if (match) return match;
  }
  // Tabs without a stable attribute can still be matched by their label when
  // the rebuilt page renders exactly one tab with the same text.
  const label = (tab.textContent ?? '').trim();
  if (label) {
    const matches = candidates.filter(node => (node.textContent ?? '').trim() === label);
    if (matches.length === 1) return matches[0];
  }
  return null;
}

function closestTab(tablist, target) {
  const tabs = collectTabs(tablist);
  let node = target;
  while (node && node !== tablist) {
    if (tabs.includes(node)) return node;
    // The click handler may have rebuilt the page before this bubble
    // listener runs. The detached original tab still identifies the target.
    if (isDetachedTab(node)) return node;
    // A nested control inside a tab is not the tab itself.
    if (['BUTTON', 'A', 'INPUT', 'SELECT', 'TEXTAREA'].includes(node.tagName)) return null;
    node = node.parentElement;
  }
  return null;
}

function stepTab(tablist, event, direction) {
  const state = tabStates.get(tablist);
  if (!state) return;
  const tabs = collectTabs(tablist);
  const enabled = tabs.filter(tab => !isTabDisabled(tab));
  if (!enabled.length) return;
  event.preventDefault();
  const active = document.activeElement;
  let index = enabled.findIndex(tab => tab === active || tab.contains(active));
  if (index < 0 && state.selected) index = enabled.indexOf(state.selected);
  let nextIndex;
  if (direction === 'home') nextIndex = 0;
  else if (direction === 'end') nextIndex = enabled.length - 1;
  else if (index < 0) nextIndex = direction === 'next' ? 0 : enabled.length - 1;
  else nextIndex = (index + (direction === 'next' ? 1 : -1) + enabled.length) % enabled.length;
  const next = enabled[nextIndex];
  const current = index >= 0 ? enabled[index] : null;
  if (next === current && next === state.selected) {
    next.focus({ preventScroll: true });
    return;
  }
  state.selected = next;
  next.focus({ preventScroll: true });
  // Activation stays with the tab's existing click handler.
  next.click();
  const tabsAfter = collectTabs(tablist);
  if (tabsAfter.includes(next) && !isTabDisabled(next)) state.selected = next;
  else {
    const replacement = findReplacementTab(next, tablist);
    if (replacement && tabsAfter.includes(replacement) && !isTabDisabled(replacement)) state.selected = replacement;
  }
  syncTabs(tablist);
}

function onTablistKeydown(tablist, event) {
  const vertical = tablist.getAttribute('aria-orientation') === 'vertical';
  let direction = null;
  if (event.key === (vertical ? 'ArrowDown' : 'ArrowRight')) direction = 'next';
  else if (event.key === (vertical ? 'ArrowUp' : 'ArrowLeft')) direction = 'prev';
  else if (event.key === 'Home') direction = 'home';
  else if (event.key === 'End') direction = 'end';
  if (!direction) return;
  if (event.altKey || event.ctrlKey || event.metaKey) return;
  const target = event.target;
  if (target && ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName)) return;
  if (target?.isContentEditable) return;
  stepTab(tablist, event, direction);
}

/**
 * Wire a tablist for roving ARIA state and keyboard navigation. Arrow keys,
 * Home and End skip disabled tabs and activate the target through its existing
 * click handler. Repeated calls reuse the same listeners.
 * @param {HTMLElement} tablist
 */
export function wireTabs(tablist) {
  if (!tablist) return tablist;
  let state = tabStates.get(tablist);
  if (!state) {
    state = { selected: null };
    tabStates.set(tablist, state);
    tablist.addEventListener('keydown', event => onTablistKeydown(tablist, event));
    tablist.addEventListener('click', event => {
      const tab = closestTab(tablist, event.target);
      if (!tab || isTabDisabled(tab)) return;
      if (tab.isConnected) {
        state.selected = tab;
        syncTabs(tablist, tab);
        return;
      }
      // The click handler replaced the DOM. Follow the rebuilt tab so focus
      // and ARIA state do not end up on a detached node.
      const replacement = findReplacementTab(tab, tablist);
      const selected = replacement ?? tab;
      state.selected = selected;
      syncTabs(tablist, selected);
      if (replacement && !isTabDisabled(replacement)) replacement.focus({ preventScroll: true });
    });
  }
  syncTabs(tablist);
  return tablist;
}

/* ------------------------------------------------------------------ helpers */

/** Copy through the sandboxed preload, with visible success/failure. */
export async function copyText(api, text, { quiet = false, showFailure = false } = {}) {
  try {
    await api.copyText(String(text ?? ''));
    if (!quiet) toast('已复制', { tone: 'success', holdMs: 1600 });
    return true;
  } catch (error) {
    if (!quiet || showFailure) toast(`复制失败：${error.message}`, { tone: 'error', holdMs: 4000 });
    return false;
  }
}

/** Format a byte count for file rows. */
export function fileSize(bytes) {
  if (!Number.isFinite(bytes) || bytes < 0) return '';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10240 ? 1 : 0)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

/** Platform-aware label for shortcuts. */
export function shortcutLabel(mac, other) {
  return /darwin/.test(navigator.platform) ? mac : other;
}

/** Trap Tab inside a modal element. */
export function trapTab(container, event) {
  if (event.key !== 'Tab') return;
  const focusable = [...container.querySelectorAll('button:not(:disabled),input:not(:disabled),select:not(:disabled),textarea:not(:disabled),[tabindex]:not([tabindex="-1"])')]
    .filter(node => node.getClientRects().length);
  if (!focusable.length) return;
  const first = focusable[0];
  const last = focusable.at(-1);
  if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last.focus(); }
  else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
}
