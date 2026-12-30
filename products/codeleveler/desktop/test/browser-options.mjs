// Shared Chromium launch selection for desktop behavior tests. This module is
// deliberately free of Playwright imports so the decision logic can be tested
// with node:test alone; callers pass the returned options to chromium.launch.
import { existsSync } from 'node:fs';

export const MAC_CHROME_FOR_TESTING_PATH = '/Applications/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing';

/** Stable Chrome install locations, in preference order, for a platform. */
export function stableChromeCandidates(platform = process.platform, env = process.env) {
  if (platform === 'darwin') return ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'];
  if (platform === 'linux') {
    return ['/usr/bin/google-chrome', '/usr/bin/google-chrome-stable', '/opt/google/chrome/chrome'];
  }
  if (platform === 'win32') {
    const candidates = [
      'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
      'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
    ];
    if (env.LOCALAPPDATA) candidates.push(`${env.LOCALAPPDATA}\\Google\\Chrome\\Application\\chrome.exe`);
    return candidates;
  }
  return [];
}

/**
 * Choose Chromium launch options: an explicit executable path (option or
 * CHROME_PATH) wins, then an installed stable Chrome, then macOS Chrome for
 * Testing, then Playwright's bundled Chromium ({}). A missing explicit path
 * throws instead of silently falling back so launch problems stay visible.
 */
export function chromiumLaunchOptions({
  env = process.env,
  executablePath = env.CHROME_PATH,
  platform = process.platform,
  exists = existsSync,
} = {}) {
  if (executablePath) {
    if (!exists(executablePath)) {
      throw new Error(`Explicit Chrome executable not found: ${executablePath}`);
    }
    return { executablePath };
  }
  const stable = stableChromeCandidates(platform, env).find(candidate => exists(candidate));
  if (stable) return { executablePath: stable };
  if (platform === 'darwin' && exists(MAC_CHROME_FOR_TESTING_PATH)) {
    return { executablePath: MAC_CHROME_FOR_TESTING_PATH };
  }
  return {};
}
