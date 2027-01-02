// Legacy PTY assertions inspect xterm's DOM rows. Select the real fallback in
// the isolated acceptance profile, also across renderer reloads.
export async function useTerminalDom(page) {
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session'));
  await page.evaluate(async () => {
    const { savePreferenceFields, SETTINGS_KEY } = await import('./renderer-preferences.mjs');
    savePreferenceFields(localStorage, { terminalGpu: false });
    window.dispatchEvent(new window.StorageEvent('storage', { key: SETTINGS_KEY, newValue: localStorage.getItem(SETTINGS_KEY) }));
  });
  await page.waitForFunction(() => document.documentElement.style.getPropertyValue('--terminal-gpu') === '0');
}
