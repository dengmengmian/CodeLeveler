import test from 'node:test';
import assert from 'node:assert/strict';
import {
  chromiumLaunchOptions,
  MAC_CHROME_FOR_TESTING_PATH,
  stableChromeCandidates,
} from './browser-options.mjs';

const MAC_STABLE = '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';

function pick(options = {}) {
  const { present = [], platform = 'darwin', env = {}, ...rest } = options;
  return chromiumLaunchOptions({
    platform,
    env,
    exists: candidate => present.includes(candidate),
    ...rest,
  });
}

test('an explicit executable path wins over every detected install', () => {
  const explicit = '/opt/chromium/chrome';
  assert.deepEqual(pick({ present: [explicit, MAC_STABLE], executablePath: explicit }), { executablePath: explicit });
  assert.deepEqual(pick({ present: [explicit], env: { CHROME_PATH: explicit } }), { executablePath: explicit });
});

test('an explicit executable path that does not exist fails loudly', () => {
  assert.throws(
    () => pick({ present: [MAC_STABLE], executablePath: '/missing/chrome' }),
    /Explicit Chrome executable not found: \/missing\/chrome/,
  );
  assert.throws(
    () => pick({ present: [MAC_STABLE], env: { CHROME_PATH: '/missing/chrome' } }),
    /Explicit Chrome executable not found: \/missing\/chrome/,
  );
});

test('macOS prefers an installed stable Chrome over Chrome for Testing', () => {
  assert.deepEqual(pick({ present: [MAC_STABLE, MAC_CHROME_FOR_TESTING_PATH] }), { executablePath: MAC_STABLE });
});

test('macOS uses Chrome for Testing when stable Chrome is absent', () => {
  assert.deepEqual(pick({ present: [MAC_CHROME_FOR_TESTING_PATH] }), { executablePath: MAC_CHROME_FOR_TESTING_PATH });
});

test('macOS falls back to the Playwright bundled Chromium when no Chrome exists', () => {
  assert.deepEqual(pick(), {});
});

test('Chrome for Testing is never selected on other platforms', () => {
  assert.deepEqual(pick({ platform: 'linux', present: [MAC_CHROME_FOR_TESTING_PATH] }), {});
});

test('Linux selects the first installed stable Chrome candidate', () => {
  const candidates = stableChromeCandidates('linux', {});
  assert.ok(candidates.length >= 2);
  assert.deepEqual(pick({ platform: 'linux', present: [candidates[1]] }), { executablePath: candidates[1] });
});

test('Windows includes the per-user install and selects the first present candidate', () => {
  const env = { LOCALAPPDATA: 'C:\\Users\\tester\\AppData\\Local' };
  const candidates = stableChromeCandidates('win32', env);
  assert.ok(candidates.at(-1).endsWith('Google\\Chrome\\Application\\chrome.exe'));
  assert.deepEqual(pick({ platform: 'win32', env, present: [candidates.at(-1)] }), { executablePath: candidates.at(-1) });
});
