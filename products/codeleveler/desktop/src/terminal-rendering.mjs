import { Unicode11Addon } from '../node_modules/@xterm/addon-unicode11/lib/addon-unicode11.mjs';
import { WebglAddon } from '../node_modules/@xterm/addon-webgl/lib/addon-webgl.mjs';

const light = {
  black: '#22252c', red: '#af283c', green: '#167044', yellow: '#895803',
  blue: '#2055b5', magenta: '#7941a4', cyan: '#096874', white: '#c6ccd5',
  brightBlack: '#68707e', brightRed: '#c02e43', brightGreen: '#07824d', brightYellow: '#9a6408',
  brightBlue: '#2563d1', brightMagenta: '#8949bb', brightCyan: '#08737f', brightWhite: '#f5f7fb',
  selectionBackground: '#286fd633', selectionInactiveBackground: '#77829333',
};
const dark = {
  black: '#24262d', red: '#ff737b', green: '#54cd89', yellow: '#efbf5b',
  blue: '#6c9fff', magenta: '#c291f4', cyan: '#59c8d4', white: '#d9dce2',
  brightBlack: '#8a92a0', brightRed: '#ff9296', brightGreen: '#7ee2a1', brightYellow: '#ffda7e',
  brightBlue: '#95bbff', brightMagenta: '#d5aaff', brightCyan: '#82dee5', brightWhite: '#ffffff',
  selectionBackground: '#679afe57', selectionInactiveBackground: '#9ca7b841',
};

export function styleTerminal(term, css) {
  const value = name => css.getPropertyValue(name).trim();
  const foreground = value('--text-primary');
  const background = value('--bg-base');
  const palette = css.colorScheme === 'dark' ? dark : light;
  // xterm measures cells itself. CSS line-height on the container has no effect on this grid.
  term.options = {
    fontFamily: value('--terminal-font') || 'monospace',
    fontSize: parseFloat(value('--terminal-font-size')) || 14,
    fontWeight: 400, fontWeightBold: 600, lineHeight: 1.2,
    minimumContrastRatio: 4.5, rescaleOverlappingGlyphs: true,
    cursorStyle: 'bar', cursorWidth: 2, cursorInactiveStyle: 'outline',
    theme: { ...palette, foreground, background, cursor: foreground, cursorAccent: background },
  };
}

export function enhanceTerminal(term, screen, gpu = true, refit = () => {}) {
  // Keep xterm's native composition handling: it owns the textarea and delivers IME commits once.
  term.loadAddon(new Unicode11Addon());
  term.unicode.activeVersion = '11';
  const host = screen.ownerDocument.defaultView;
  const motion = host.matchMedia?.('(prefers-reduced-motion: reduce)');
  const updateMotion = () => {
    term.options.smoothScrollDuration = motion?.matches ? 0 : 80;
    term.options.cursorBlink = !motion?.matches;
  };
  updateMotion();
  motion?.addEventListener('change', updateMotion);

  // Release hidden tabs' GPU contexts. Disposing the addon restores xterm's DOM
  // renderer on the same terminal, preserving its selection, scrollback and PTY.
  let visible = false;
  let failed = false;
  let closed = false;
  let addon;
  function release() {
    if (!addon) return;
    addon.dispose();
    addon = undefined;
    screen.dataset.renderer = 'dom';
    if (visible && !closed) refit();
  }
  function fallback() {
    failed = true;
    release();
  }
  function updateRenderer() {
    if (closed || !visible || !gpu || failed) return release();
    if (addon) return;
    try {
      addon = new WebglAddon();
      term.loadAddon(addon);
      addon.onContextLoss(fallback);
      screen.dataset.renderer = 'webgl';
    } catch {
      // WebGL2 can be unavailable on this host even if the API is exposed.
      return fallback();
    }
    // WebGL rounds glyph widths to device pixels. Recompute the PTY grid.
    refit();
  }
  screen.dataset.renderer = 'dom';
  const observer = new host.IntersectionObserver(entries => {
    visible = entries.at(-1).isIntersecting;
    updateRenderer();
  });
  observer.observe(screen);
  return {
    setGpu(enabled) {
      if (gpu === enabled) return;
      gpu = enabled;
      failed = false;
      updateRenderer();
    },
    dispose() {
      closed = true;
      observer.disconnect();
      motion?.removeEventListener('change', updateMotion);
      release();
    },
  };
}
