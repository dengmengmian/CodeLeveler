// Isolated Electron acceptance for shared desktop preferences: the main
// window and the independent MindSpace window exchange theme, typography and
// folded-group fields through the existing localStorage key with no IPC
// contract change and no chat/model traffic.
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, realpath, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { _electron as electron } from 'playwright';
import { SETTINGS_KEY } from '../src/renderer-preferences.mjs';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await realpath(await mkdtemp(path.join(os.tmpdir(), 'leveler-preferences-sync-')));
const home = path.join(temporary, 'home');
const userHome = path.join(temporary, 'user');
const profile = path.join(temporary, 'profile');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(home, { recursive: true });
await mkdir(userHome, { recursive: true });
await mkdir(output, { recursive: true });

const env = {
  ...process.env,
  HOME: userHome,
  USERPROFILE: userHome,
  LEVELER_HOME: home,
  LEVELER_CONFIG_DIR: undefined,
  LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10',
  LEVELER_BINARY: process.env.LEVELER_BINARY
    || path.resolve(root, '../../..', 'target/debug', process.platform === 'win32' ? 'leveler.exe' : 'leveler'),
};

const seeded = {
  theme: 'dark',
  fontSize: 18,
  codeFontSize: 14,
  terminalFontSize: 15,
  textFontFamily: 'Georgia',
  codeFontFamily: 'Menlo',
  terminalFontFamily: 'Menlo',
  foldedGroups: ['pref-sync-folded'],
  sidebarWorkspaces: [{ id: 'default', name: '默认分区' }],
  futureField: { keep: 'yes' },
};

const errors = [];
const failures = [];
const includeMindspace = process.env.LEVELER_PREFS_MINDSPACE === '1';
const evidence = {
  scope: includeMindspace
    ? 'isolated HOME/profile; real main + MindSpace windows; localStorage preference sync only; no model/provider traffic'
    : 'isolated HOME/profile; real main window settings controls plus same-origin second storage realm and controlled storage events; MindSpace acceptance paused; no model/provider traffic',
  model_calls: 0,
  mindspace_acceptance: includeMindspace ? 'enabled' : 'paused',
};
const check = (name, actual, expected) => {
  evidence[name] = actual;
  try { assert.deepEqual(actual, expected, name); }
  catch (error) { failures.push(error.message); }
};

let app;
let main;
let mindspace;
const openSettings = async () => {
  await main.bringToFront();
  await main.keyboard.press(process.platform === 'darwin' ? 'Meta+,' : 'Control+,');
  await main.waitForSelector('#settings-dialog[open] .theme-card');
};
const closeSettings = async () => {
  await main.locator('#settings-close').click();
  await main.waitForFunction(() => !document.querySelector('#settings-dialog[open]'));
};
const mainPreferences = () => main.evaluate(() => ({
  theme: document.documentElement.dataset.theme,
  content: document.documentElement.style.getPropertyValue('--content-font-size'),
  contentDelta: document.documentElement.style.getPropertyValue('--content-font-delta'),
  code: document.documentElement.style.getPropertyValue('--code-font-size'),
  terminalSize: document.documentElement.style.getPropertyValue('--terminal-font-size'),
  textFont: document.documentElement.style.getPropertyValue('--font-text'),
  codeFont: document.documentElement.style.getPropertyValue('--font-code'),
  terminalFont: document.documentElement.style.getPropertyValue('--terminal-font'),
}));
const mindspacePreferences = () => mindspace.evaluate(() => ({
  theme: document.documentElement.dataset.theme,
  content: document.documentElement.style.getPropertyValue('--content-font-size'),
  contentDelta: document.documentElement.style.getPropertyValue('--content-font-delta'),
  code: document.documentElement.style.getPropertyValue('--code-font-size'),
  terminalSize: document.documentElement.style.getPropertyValue('--terminal-font-size'),
  textFont: document.documentElement.style.getPropertyValue('--font-text'),
  codeFont: document.documentElement.style.getPropertyValue('--font-code'),
  terminalFont: document.documentElement.style.getPropertyValue('--terminal-font'),
}));
const stored = () => main.evaluate(key => {
  const raw = localStorage.getItem(key);
  return raw ? JSON.parse(raw) : null;
}, SETTINGS_KEY);
// A same-origin hidden iframe is an independent storage realm in the same
// page: writing there fires a genuine storage event on the main window.
const externalStorage = patch => main.evaluate(({ key, patch }) => {
  let frame = document.querySelector('iframe#pref-sync-external');
  if (!frame) {
    frame = document.createElement('iframe');
    frame.id = 'pref-sync-external';
    frame.hidden = true;
    frame.setAttribute('aria-hidden', 'true');
    document.body.append(frame);
  }
  const realm = frame.contentWindow;
  const current = JSON.parse(realm.localStorage.getItem(key) || '{}');
  const next = { ...current, ...patch };
  realm.localStorage.setItem(key, JSON.stringify(next));
  return next;
}, { key: SETTINGS_KEY, patch });
const settingsUi = () => main.evaluate(() => {
  const content = document.querySelector('#settings-content');
  const rows = [...(content?.querySelectorAll('.setting-row') ?? [])];
  const rowFor = label => rows.find(row => row.querySelector('.setting-label')?.textContent?.trim() === label);
  const display = label => rowFor(label)?.querySelector('.font-stepper-value')?.textContent?.trim() ?? '';
  const select = label => rowFor(label)?.querySelector('.select-button span')?.textContent?.trim() ?? '';
  const input = label => content?.querySelector(`input[aria-label="${label}"]`)?.value ?? null;
  const active = document.activeElement;
  return {
    theme: document.documentElement.dataset.theme,
    contentSize: document.documentElement.style.getPropertyValue('--content-font-size'),
    terminalSize: document.documentElement.style.getPropertyValue('--terminal-font-size'),
    cards: [...(content?.querySelectorAll('.theme-card') ?? [])].map(node => ({
      label: node.textContent.trim(),
      checked: node.getAttribute('aria-checked'),
      tabIndex: node.tabIndex,
    })),
    contentSizeDisplay: display('字号大小'),
    codeSizeDisplay: display('代码字号'),
    terminalSizeDisplay: display('终端字号'),
    contentSizeArrows: [...(rowFor('字号大小')?.querySelectorAll('.font-stepper-arrow') ?? [])].map(node => ({
      label: node.getAttribute('aria-label') ?? '',
      disabled: node.disabled === true,
    })),
    linkOpenDisplay: select('网页链接默认打开方式'),
    busySendDisplay: select('繁忙时的发送行为'),
    textFontInput: input('文本字体'),
    codeFontInput: input('代码字体'),
    terminalFontInput: input('终端字体'),
    activeLabel: active?.getAttribute?.('aria-label') ?? '',
    activeTheme: active?.classList?.contains('theme-card') ? active.textContent.trim() : '',
  };
});

try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${profile}`],
    env,
  });
  main = await app.firstWindow();
  main.setDefaultTimeout(15000);
  main.on('pageerror', error => errors.push(`main: ${error.message}`));
  await main.waitForFunction(() => window.desktop && !!document.querySelector('#new-session'));

  // Seed only this temporary profile's localStorage, then reload so the
  // main window's first paint must read the shared key.
  await main.evaluate(({ key, value }) => localStorage.setItem(key, JSON.stringify(value)), { key: SETTINGS_KEY, value: seeded });
  await main.reload();
  await main.waitForFunction(() => window.desktop && !!document.querySelector('#new-session'));
  const mainFirstPaint = await mainPreferences();
  check('main_first_paint_theme', mainFirstPaint.theme, 'dark');
  check('main_first_paint_content_size', mainFirstPaint.content, '18px');
  check('main_first_paint_content_delta', mainFirstPaint.contentDelta, '4px');
  check('main_first_paint_code_size', mainFirstPaint.code, '14px');
  check('main_first_paint_terminal_size', mainFirstPaint.terminalSize, '15px');
  check('main_first_paint_text_font', mainFirstPaint.textFont.startsWith('Georgia'), true);
  check('main_first_paint_code_font', mainFirstPaint.codeFont.startsWith('Menlo'), true);
  check('main_first_paint_terminal_font', mainFirstPaint.terminalFont.startsWith('Menlo'), true);

  if (includeMindspace) {
  // Open the independent MindSpace window from the main window. It reads the
  // same origin localStorage and applies preferences before its async setup.
  const opened = app.waitForEvent('window');
  await main.locator('#nav-knowledge').click();
  mindspace = await opened;
  mindspace.setDefaultTimeout(15000);
  mindspace.on('pageerror', error => errors.push(`mindspace: ${error.message}`));
  await mindspace.waitForFunction(() => ['dark', 'light'].includes(document.documentElement.dataset.theme));
  await mindspace.waitForFunction(() => !!document.querySelector('.ms-shell, .ms-setup, .ms-state button, .ms-backend-card'));
  const mindspaceFirstPaint = await mindspacePreferences();
  check('mindspace_first_paint_theme', mindspaceFirstPaint.theme, 'dark');
  check('mindspace_first_paint_content_size', mindspaceFirstPaint.content, '18px');
  check('mindspace_first_paint_content_delta', mindspaceFirstPaint.contentDelta, '4px');
  check('mindspace_first_paint_code_size', mindspaceFirstPaint.code, '14px');
  check('mindspace_first_paint_terminal_size', mindspaceFirstPaint.terminalSize, '15px');
  check('mindspace_first_paint_text_font', mindspaceFirstPaint.textFont.startsWith('Georgia'), true);
  check('mindspace_first_paint_code_font', mindspaceFirstPaint.codeFont.startsWith('Menlo'), true);
  check('mindspace_first_paint_terminal_font', mindspaceFirstPaint.terminalFont.startsWith('Menlo'), true);

  // Main-window settings changes reach MindSpace through the storage event.
  await openSettings();
  await main.locator('.theme-card').filter({ hasText: '浅色' }).click();
  await main.waitForFunction(() => document.documentElement.dataset.theme === 'light');
  await main.locator('button[aria-label="增大字号"]').click();
  await closeSettings();
  await mindspace.waitForFunction(() => document.documentElement.dataset.theme === 'light');
  await mindspace.waitForFunction(() => document.documentElement.style.getPropertyValue('--content-font-size') === '19px');
  const mainAfterChange = await mainPreferences();
  const mindspaceAfterChange = await mindspacePreferences();
  check('main_theme_after_change', mainAfterChange.theme, 'light');
  check('main_content_size_after_change', mainAfterChange.content, '19px');
  check('mindspace_theme_synced', mindspaceAfterChange.theme, 'light');
  check('mindspace_content_size_synced', mindspaceAfterChange.content, '19px');

  const afterMainSave = await stored();
  check('stored_theme_after_main_change', afterMainSave.theme, 'light');
  check('stored_font_size_after_main_change', afterMainSave.fontSize, 19);
  check('stored_text_font_preserved', afterMainSave.textFontFamily, 'Georgia');
  check('stored_code_font_preserved', afterMainSave.codeFontFamily, 'Menlo');
  check('stored_terminal_font_size_preserved', afterMainSave.terminalFontSize, 15);
  check('stored_folded_groups_preserved', afterMainSave.foldedGroups, ['pref-sync-folded']);
  check('stored_future_field_preserved', afterMainSave.futureField, { keep: 'yes' });

  // A field-level write from the MindSpace window's localStorage reaches the
  // main window without a reload; untouched fields stay intact.
  await mindspace.evaluate(({ key }) => {
    const current = JSON.parse(localStorage.getItem(key) || '{}');
    localStorage.setItem(key, JSON.stringify({ ...current, terminalFontFamily: 'Courier New', terminalFontSize: 16 }));
  }, { key: SETTINGS_KEY });
  await main.waitForFunction(() => document.documentElement.style.getPropertyValue('--terminal-font-size') === '16px');
  await main.waitForFunction(() => document.documentElement.style.getPropertyValue('--terminal-font').startsWith('Courier New'));
  const mainAfterMindspace = await mainPreferences();
  check('main_theme_after_mindspace_write', mainAfterMindspace.theme, 'light');
  check('main_text_font_after_mindspace_write', mainAfterMindspace.textFont.startsWith('Georgia'), true);
  check('main_terminal_size_after_mindspace_write', mainAfterMindspace.terminalSize, '16px');
  check('main_terminal_font_after_mindspace_write', mainAfterMindspace.terminalFont.startsWith('Courier New'), true);

  const afterMindspaceWrite = await stored();
  check('stored_terminal_font_after_mindspace_write', afterMindspaceWrite.terminalFontFamily, 'Courier New');
  check('stored_terminal_size_after_mindspace_write', afterMindspaceWrite.terminalFontSize, 16);
  check('stored_folded_groups_after_mindspace_write', afterMindspaceWrite.foldedGroups, ['pref-sync-folded']);

  // The main window's own save after the remote field change merges instead of
  // restoring its older terminal typography.
  await openSettings();
  await main.locator('.theme-card').filter({ hasText: '深色' }).click();
  await closeSettings();
  await mindspace.waitForFunction(() => document.documentElement.dataset.theme === 'dark');
  const finalStored = await stored();
  check('final_theme', finalStored.theme, 'dark');
  check('final_content_size', finalStored.fontSize, 19);
  check('final_terminal_font', finalStored.terminalFontFamily, 'Courier New');
  check('final_terminal_size', finalStored.terminalFontSize, 16);
  check('final_folded_groups', finalStored.foldedGroups, ['pref-sync-folded']);
  }

  // Real main-window settings controls stay open while another same-origin
  // realm writes shared preferences. Visible state must follow the change,
  // while focus and the unsaved font draft stay untouched.
  await openSettings();
  await main.locator('.font-expander').click();
  await main.waitForSelector('#settings-content input[aria-label="文本字体"]');
  const textFontInput = main.locator('#settings-content input[aria-label="文本字体"]');
  await textFontInput.focus();
  await textFontInput.fill('Draft Font, sans-serif');
  await externalStorage({
    theme: 'light', fontSize: 21, terminalFontSize: 16,
    terminalFontFamily: 'Courier New', linkOpen: 'system',
  });
  await main.waitForFunction(() => document.documentElement.dataset.theme === 'light'
    && document.documentElement.style.getPropertyValue('--content-font-size') === '21px');
  await main.waitForFunction(() => {
    const row = [...document.querySelectorAll('#settings-content .setting-row')]
      .find(item => item.querySelector('.setting-label')?.textContent?.trim() === '字号大小');
    return row?.querySelector('.font-stepper-value')?.textContent?.trim() === '21';
  });
  const uiAfterExternal = await settingsUi();
  check('open_settings_theme_light_checked', uiAfterExternal.cards.find(card => card.label === '浅色'),
    { label: '浅色', checked: 'true', tabIndex: 0 });
  check('open_settings_theme_dark_unchecked', uiAfterExternal.cards.find(card => card.label === '深色'),
    { label: '深色', checked: 'false', tabIndex: -1 });
  check('open_settings_theme_system_unchecked', uiAfterExternal.cards.find(card => card.label === '跟随系统'),
    { label: '跟随系统', checked: 'false', tabIndex: -1 });
  check('open_settings_content_size_display', uiAfterExternal.contentSizeDisplay, '21');
  check('open_settings_terminal_size_display', uiAfterExternal.terminalSizeDisplay, '16');
  check('open_settings_link_open_display', uiAfterExternal.linkOpenDisplay, '默认浏览器');
  check('open_settings_terminal_font_synced', uiAfterExternal.terminalFontInput, 'Courier New');
  check('open_settings_unsaved_font_draft_kept', uiAfterExternal.textFontInput, 'Draft Font, sans-serif');
  check('open_settings_focus_kept_on_draft', uiAfterExternal.activeLabel, '文本字体');
  check('open_settings_root_theme_after_external', uiAfterExternal.theme, 'light');
  check('open_settings_root_content_size_after_external', uiAfterExternal.contentSize, '21px');
  const storedAfterExternal = await stored();
  check('stored_after_external_theme', storedAfterExternal.theme, 'light');
  check('stored_after_external_font_size', storedAfterExternal.fontSize, 21);
  check('stored_after_external_future_field', storedAfterExternal.futureField, { keep: 'yes' });

  // A focused theme card keeps focus even when the external theme change
  // turns it into the unchecked tabIndex=-1 radio.
  await main.locator('.theme-card').filter({ hasText: '深色' }).focus();
  await externalStorage({ theme: 'dark' });
  await main.waitForFunction(() => document.querySelector('.theme-card[aria-checked="true"]')?.textContent?.includes('深色'));
  let uiState = await settingsUi();
  check('theme_focus_before_external_change', uiState.activeTheme, '深色');
  await externalStorage({ theme: 'light' });
  await main.waitForFunction(() => document.querySelector('.theme-card[aria-checked="true"]')?.textContent?.includes('浅色'));
  uiState = await settingsUi();
  check('theme_focus_kept_after_external_change', uiState.activeTheme, '深色');
  check('theme_unchecked_card_after_external', uiState.cards.find(card => card.label === '深色'),
    { label: '深色', checked: 'false', tabIndex: -1 });
  check('theme_checked_card_after_external', uiState.cards.find(card => card.label === '浅色'),
    { label: '浅色', checked: 'true', tabIndex: 0 });

  // If the focused font-size arrow becomes disabled, focus moves to the
  // sibling arrow instead of dropping to the document body.
  await main.locator('.setting-row').filter({ hasText: '字号大小' })
    .locator('button[aria-label="增大字号"]').focus();
  await externalStorage({ fontSize: 22 });
  await main.waitForFunction(() => document.documentElement.style.getPropertyValue('--content-font-size') === '22px');
  uiState = await settingsUi();
  check('font_stepper_display_at_max', uiState.contentSizeDisplay, '22');
  check('font_stepper_focus_moved_to_sibling', uiState.activeLabel, '减小字号');
  check('font_stepper_up_disabled_at_max', uiState.contentSizeArrows.find(arrow => arrow.label === '增大字号'),
    { label: '增大字号', disabled: true });

  // Delayed-event repro: A changes font size, B saves dark through the real
  // theme button, then A's late storage event still carries the old theme.
  await externalStorage({ fontSize: 19 });
  await main.waitForFunction(() => document.documentElement.style.getPropertyValue('--content-font-size') === '19px');
  const delayedSnapshot = await main.evaluate(key => localStorage.getItem(key), SETTINGS_KEY);
  await main.locator('.theme-card').filter({ hasText: '深色' }).click();
  await main.waitForFunction(() => document.documentElement.dataset.theme === 'dark');
  const lateState = await main.evaluate(({ key, stale }) => {
    window.dispatchEvent(new window.StorageEvent('storage', {
      key, newValue: stale, oldValue: null, storageArea: localStorage, url: location.href,
    }));
    const rows = [...document.querySelectorAll('#settings-content .setting-row')];
    const rowFor = label => rows.find(row => row.querySelector('.setting-label')?.textContent?.trim() === label);
    return {
      theme: document.documentElement.dataset.theme,
      content: document.documentElement.style.getPropertyValue('--content-font-size'),
      contentSizeDisplay: rowFor('字号大小')?.querySelector('.font-stepper-value')?.textContent?.trim() ?? '',
      checked: [...document.querySelectorAll('.theme-card')]
        .filter(node => node.getAttribute('aria-checked') === 'true')
        .map(node => node.textContent.trim()),
    };
  }, { key: SETTINGS_KEY, stale: delayedSnapshot });
  check('late_stale_event_keeps_theme', lateState.theme, 'dark');
  check('late_stale_event_keeps_content_size', lateState.content, '19px');
  check('late_stale_event_keeps_display', lateState.contentSizeDisplay, '19');
  check('late_stale_event_keeps_theme_checked', lateState.checked, ['深色']);
  const afterLateStored = await stored();
  check('late_stale_event_stored_theme', afterLateStored.theme, 'dark');
  check('late_stale_event_stored_font_size', afterLateStored.fontSize, 19);
  check('late_stale_event_stored_future_field', afterLateStored.futureField, { keep: 'yes' });

  // A delayed deletion payload cannot clear the newer valid write either.
  const deletionState = await main.evaluate(({ key }) => {
    window.dispatchEvent(new window.StorageEvent('storage', {
      key, newValue: null, oldValue: null, storageArea: localStorage, url: location.href,
    }));
    return {
      theme: document.documentElement.dataset.theme,
      content: document.documentElement.style.getPropertyValue('--content-font-size'),
    };
  }, { key: SETTINGS_KEY });
  check('late_deletion_event_keeps_theme', deletionState.theme, 'dark');
  check('late_deletion_event_keeps_content_size', deletionState.content, '19px');
  await closeSettings();

  check('page_errors', errors, []);
  Object.assign(evidence, { passed: failures.length === 0, failures });
  await writeFile(path.join(output, 'preferences-sync-evidence.json'), JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify(evidence, null, 2));
  assert.deepEqual(failures, []);
} catch (error) {
  Object.assign(evidence, { passed: false, error: error.message, failures });
  try {
    await writeFile(path.join(output, 'preferences-sync-evidence.json'), JSON.stringify(evidence, null, 2) + '\n');
  } catch { /* evidence write is best-effort on failure */ }
  console.error(error);
  throw error;
} finally {
  if (app) {
    try { await app.evaluate(({ app: desktop }) => desktop.exit(0)); } catch { /* already closed */ }
  }
  await rm(temporary, { recursive: true, force: true, maxRetries: 4 });
}
