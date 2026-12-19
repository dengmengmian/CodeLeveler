// Playwright key chords for acceptance scripts. The renderer accepts both
// metaKey and ctrlKey, but the Windows key itself is reserved by the OS
// (Win+V opens clipboard history, Win+T focuses the taskbar), so a source run
// on Windows must press Control where macOS presses Meta.
export const shortcut = key => `${process.platform === 'win32' ? 'Control' : 'Meta'}+${key}`;
