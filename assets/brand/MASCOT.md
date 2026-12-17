# CodeLeveler mascot

`codeleveler-mascot.png` is the original user-supplied brand illustration
(a waving otter in a hoodie and headphones), copied unchanged from
`代码水獭欢迎挥手 mascots-2.png`. It is 1312×1199 and has a real alpha channel.
Reference screenshots are layout references, not image assets.

`codeleveler-app-icon-*.png` is the square app-icon artwork supplied by the
user, derived from the same character. The PNG set carries a transparent
surround so the icon sits on light and dark surfaces without a baked tile.

The TUI used to embed this PNG; it now embeds `codeleveler-tui-mark.png`
(see "Desktop app icon" below) at compile time and displays it using a native
terminal image protocol when the terminal is supported. It does not convert the
illustration to colored character art. A small terminal, a monochrome theme, or
an unsupported terminal uses the existing Level Mark instead.

Native presentation uses `ratatui-image` 8.0.2 with Kitty graphics for Kitty and
Ghostty, and the iTerm2 image protocol for iTerm2 and WezTerm. Detection uses
the terminal's explicit identity without opening a second input reader.
Unknown terminals and tmux/screen sessions use the Level Mark. The image is
decoded once, embedded in the binary, and fitted to the available area with
its aspect ratio and alpha channel preserved. The welcome card sizes the image
slot from the decoded source dimensions, so replacing the PNG keeps the
layout correct without touching hard-coded ratios.

Keep the original resource in the repository so packaged binaries do not depend
on a user's Desktop folder. Do not bake a dark or light background into it.

## Desktop app icon

`codeleveler-desktop-icon.svg` is the desktop (Dock / Finder / Windows) icon:
the "indent" level mark (`codeleveler-mark-indent.svg`) in white on a graphite
tile, laid out on the macOS 1024 grid (824px tile, 100px margin). The
`codeleveler-desktop-icon-{16…1024}.png` set is rendered from it and is what
`package-desktop.mjs`, `package-windows.mjs` and the dev Dock icon use.
`codeleveler-tui-mark.png` is the bare indent mark in one CodeLeveler Blue
(no tile, transparent ground); the TUI welcome card shows it two rows tall,
beside the name and tagline. The mascot set above stays for the README.
