import test from 'node:test';
import assert from 'node:assert/strict';
import { Terminal } from '../node_modules/@xterm/xterm/lib/xterm.mjs';
import { WebglAddon } from '../node_modules/@xterm/addon-webgl/lib/addon-webgl.mjs';
import { enhanceTerminal, styleTerminal } from '../src/terminal-rendering.mjs';

function appearance(colorScheme, size) {
  const props = {
    '--terminal-font': '"Custom Mono", Menlo, monospace',
    '--terminal-font-size': size,
    '--bg-base': colorScheme === 'dark' ? '#141415' : '#ffffff',
    '--text-primary': colorScheme === 'dark' ? '#ededee' : '#161617',
  };
  return { colorScheme, getPropertyValue: key => props[key] ?? '' };
}

test('theme refresh uses xterm grid settings and respects custom size, font and read-only state', () => {
  const term = new Terminal({ disableStdin: true });
  styleTerminal(term, appearance('light'));
  const { theme: light } = term.options;
  assert.equal(term.options.fontSize, 14);
  assert.equal(term.options.minimumContrastRatio, 4.5);
  assert.equal(term.options.lineHeight, 1.2);
  assert.match(term.options.fontFamily, /^"Custom Mono"/);
  assert.equal(term.options.cursorInactiveStyle, 'outline');
  styleTerminal(term, appearance('dark', '17px'));
  assert.equal(term.options.disableStdin, true);
  assert.equal(term.options.fontSize, 17);
  const dark = term.options.theme;
  assert.equal(dark.background, '#141415');
  assert.equal(dark.cursorAccent, dark.background);
  for (const name of ['black', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white']) {
    for (const key of [name, 'bright' + name[0].toUpperCase() + name.slice(1)]) {
      assert.match(light[key], /^#[a-f0-9]{6}$/i);
      assert.match(dark[key], /^#[a-f0-9]{6}$/i);
      assert.notEqual(light[key], dark[key]);
    }
  }
  term.dispose();
});

function fixture() {
  const term = new Terminal({ allowProposedApi: true });
  const state = { disconnected: false };
  const screen = {
    dataset: {},
    ownerDocument: { defaultView: {
      IntersectionObserver: class {
        constructor(callback) { state.visible = isIntersecting => callback([{ isIntersecting }]); }
        observe(node) { assert.equal(node, screen); }
        disconnect() { state.disconnected = true; }
      },
    } },
  };
  return { term, state, screen };
}

test('CJK and supplementary emoji occupy their actual cells without forwarding input', async () => {
  const { term, screen } = fixture();
  const input = [];
  term.onData(data => input.push(data));
  const rendering = enhanceTerminal(term, screen, false);
  assert.equal(term.unicode.activeVersion, '11');
  await new Promise(resolve => term.write('中🚀🤔A', resolve));
  assert.equal(term.buffer.active.cursorX, 7);
  assert.deepEqual(input, []);
  rendering.dispose();
  term.dispose();
});

test('only visible enabled tabs allocate WebGL, releasing it on hide, toggle, loss and close', () => {
  const { term, screen, state } = fixture();
  const load = term.loadAddon.bind(term);
  const events = [];
  let loseContext;
  term.loadAddon = addon => {
    if (!(addon instanceof WebglAddon)) return load(addon);
    addon.onContextLoss = callback => { loseContext = callback; };
    addon.dispose = () => events.push('disposed');
    events.push('loaded');
  };
  let refits = 0;
  const rendering = enhanceTerminal(term, screen, true, () => refits++);
  assert.deepEqual(events, []);
  state.visible(true);
  state.visible(false);
  assert.equal(screen.dataset.renderer, 'dom');
  rendering.setGpu(false);
  state.visible(true);
  assert.deepEqual(events, ['loaded', 'disposed']);
  rendering.setGpu(true);
  assert.equal(screen.dataset.renderer, 'webgl');
  loseContext();
  assert.equal(screen.dataset.renderer, 'dom');
  state.visible(false);
  state.visible(true);
  assert.deepEqual(events, ['loaded', 'disposed', 'loaded', 'disposed']);
  rendering.setGpu(false);
  rendering.setGpu(true);
  rendering.dispose();
  assert.equal(state.disconnected, true);
  assert.deepEqual(events.slice(4), ['loaded', 'disposed']);
  assert.equal(refits, 4); // Three WebGL loads and one visible fallback.
  term.dispose();
});

test('unavailable hardware falls back to DOM once, preserving the terminal buffer', async () => {
  const { term, screen, state } = fixture();
  const load = term.loadAddon.bind(term);
  let attempts = 0;
  term.loadAddon = addon => {
    if (!(addon instanceof WebglAddon)) return load(addon);
    attempts++;
    throw new Error('WebGL2 not supported');
  };
  const rendering = enhanceTerminal(term, screen);
  await new Promise(resolve => term.write('命令', resolve));
  state.visible(true);
  state.visible(false);
  state.visible(true);
  assert.equal(attempts, 1);
  assert.equal(screen.dataset.renderer, 'dom');
  assert.equal(term.buffer.active.getLine(0).translateToString(true), '命令');
  rendering.dispose();
  term.dispose();
});

test('motion preference changes disable scrolling animation and cursor blinking together', () => {
  const { term, screen } = fixture();
  let update;
  const motion = {
    matches: true,
    addEventListener(type, fn) { update = fn; },
    removeEventListener(type, fn) { assert.equal(fn, update); update = undefined; },
  };
  screen.ownerDocument.defaultView.matchMedia = () => motion;
  const rendering = enhanceTerminal(term, screen);
  assert.equal(term.options.smoothScrollDuration, 0);
  assert.equal(term.options.cursorBlink, false);
  motion.matches = false;
  update();
  assert.equal(term.options.smoothScrollDuration, 80);
  assert.equal(term.options.cursorBlink, true);
  rendering.dispose();
  assert.equal(update, undefined);
  term.dispose();
});
