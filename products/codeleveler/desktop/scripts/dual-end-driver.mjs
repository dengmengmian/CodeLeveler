// Companion driver for scripts/dogfood_dual_end_pty_electron.py.
//
// One real Electron window against an isolated LEVELER_HOME. The Python
// orchestrator owns the real TUI (PTY) and the model server; this process only
// types into the real composer and reports what the real renderer shows. No
// DOM injection: inputs go through the same elements a person uses.
import { useTerminalDom } from './terminal-renderer.mjs';
import { _electron as electron } from 'playwright';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import readline from 'node:readline';
import { shortcut } from './shortcut.mjs';

// The candidate may be a clean clone without this script; DUAL_DESKTOP_ROOT
// lets the same driver launch that source while the Playwright dependency and
// the Electron binary come from this checkout.
const root = path.resolve(
  process.env.DUAL_DESKTOP_ROOT ?? fileURLToPath(new URL('..', import.meta.url)),
);
const home = process.env.LEVELER_HOME;
const binary = process.env.LEVELER_BINARY;
const workspace = process.env.DUAL_WORKSPACE;
const output = process.env.DUAL_OUTPUT;
if (!home || !binary || !workspace || !output) {
  console.error('LEVELER_HOME, LEVELER_BINARY, DUAL_WORKSPACE and DUAL_OUTPUT are required');
  process.exit(2);
}

const result = value => process.stdout.write(`@@RESULT@@${JSON.stringify(value)}\n`);
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

let app;
let page;
const errors = [];

async function openSession(sessionId) {
  const row = page.locator(`.session-row[data-session-id="${sessionId}"]`);
  await row.waitFor({ state: 'visible', timeout: 60000 });
  await row.click();
  await page.locator('#message').waitFor({ state: 'visible', timeout: 30000 });
  // The snapshot that follows the click is the authority that the session is
  // attached, not merely that a row exists.
  await page.waitForFunction(
    id => document.querySelector(`.session-row[data-session-id="${id}"]`)?.classList.contains('active'),
    sessionId,
    { timeout: 30000 },
  ).catch(() => {});
}

async function attach(path) {
  // The native picker is the real ingress; the seam returns the file a person
  // would have chosen. The bytes still go through Main's validation and the
  // Runtime's attachment command.
  await app.evaluate(({ dialog }, file) => {
    dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [file] });
  }, path);
  await page.locator('#attachment-add').click();
  await page.locator('#command-popover button[data-command-id="file"]').click();
  await page.waitForSelector('.attachment-chip[data-attachment-status="ready"]', { timeout: 120000 });
  const count = await page.locator('.attachment-chip[data-attachment-status="ready"]').count();
  return { ok: true, ready: count };
}

async function clarifyAttach(path) {
  await app.evaluate(({ dialog }, file) => {
    dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [file] });
  }, path);
  await page.getByRole('button', { name: '添加图片', exact: true }).click();
  await page.waitForSelector('.clarification-attachment', { timeout: 120000 });
  await page.waitForFunction(
    () => !document.querySelector('.clarification-attachment')?.textContent.includes('上传中'),
    null,
    { timeout: 120000 },
  );
  return { ok: true };
}

async function snapshot() {
  const messages = await page.evaluate(() =>
    [...document.querySelectorAll('.message')].map(node => ({
      id: node.dataset.messageId ?? null,
      role: node.classList.contains('user') ? 'user' : node.classList.contains('assistant') ? 'assistant' : 'other',
      // The rendered row may append a timestamp to the bubble's own text; the
      // snapshot keeps the raw article text so callers can match their own
      // rows, and the durable identity above is what acceptance asserts on.
      text: (node.querySelector('.markdown') ?? node).textContent.trim(),
    })),
  );
  const busy = await page.evaluate(() => {
    const stop = document.querySelector('#stop');
    return !!stop && !stop.hidden;
  });
  const notices = await page.evaluate(() =>
    [...document.querySelectorAll('.notice, .system-notice, .runtime-notice, [data-notice]')]
      .map(node => node.textContent.trim())
      .filter(Boolean),
  );
  const attachments = await page.evaluate(() =>
    [...document.querySelectorAll('.attachment-chip')].map(node => ({
      name: node.querySelector('.attachment-name')?.textContent?.trim() ?? '',
      status: node.dataset.attachmentStatus ?? '',
    })),
  );
  const body = await page.evaluate(() => document.body.textContent);
  const file = path.join(output, `desktop-${Date.now()}.png`);
  await page.screenshot({ path: file });
  return { messages, busy, notices, attachments, body, screenshot: file, errors };
}

async function send(text, { enter = false } = {}) {
  await page.locator('#message').fill(text);
  // The renderer disables Send while a command of its own is still loading
  // (the submit acknowledgement, a metadata refresh). Typing into that window
  // is silently dropped, so a real user would wait for the control to enable.
  await page.waitForFunction(
    () => {
      const send = document.querySelector('#send');
      const composer = document.querySelector('#message');
      return !!send && !send.disabled && !send.hidden && !!composer && !composer.disabled;
    },
    null,
    { timeout: 60000 },
  );
  if (enter) await page.locator('#message').press('Enter');
  else await page.locator('#send').click();
  // A submitted or steered instruction clears the composer. Text that stays
  // there was not sent, and the scenario must not proceed as if it had been.
  await page.waitForFunction(
    () => (document.querySelector('#message')?.value ?? '') === '',
    null,
    { timeout: 30000 },
  );
}

async function configureBusyInterrupt() {
  await page.keyboard.press(shortcut(','));
  await page.waitForSelector('#settings-dialog[open]', { timeout: 15000 });
  const row = page.locator('.setting-row').filter({ hasText: '繁忙时的发送行为' }).first();
  await row.locator('button').first().click();
  await page.locator('.menu .menu-item').filter({ hasText: '插话发送' }).first().click();
  await page.locator('#settings-close').click();
  await page.waitForFunction(() => !document.querySelector('#settings-dialog[open]'));
}

async function handle(command) {
  switch (command.cmd) {
    case 'open':
      await openSession(command.session);
      return { ok: true };
    case 'composer':
      return { ok: true, value: await page.locator('#message').inputValue() };
    case 'send-existing': {
      // Submit whatever the person already has in the composer. This is the
      // draft-preservation path: no fill, no replacement text.
      const before = await page.locator('#message').inputValue();
      await page.locator('#send').click();
      return { ok: true, sent: before };
    }
    case 'send':
      await send(command.text, command);
      return { ok: true };
    case 'attach':
      return await attach(command.path);
    case 'clarify-attach':
      return await clarifyAttach(command.path);
    case 'clarify-answer': {
      await page.locator('.clarification-card .clarification-send').click();
      return { ok: true };
    }
    case 'stop': {
      const stop = page.locator('#stop');
      if (!(await stop.isVisible())) return { ok: true, already_idle: true };
      try {
        await stop.click({ timeout: 5000 });
      } catch (error) {
        // The other client may have ended the same turn first. The stop
        // request still succeeded; nothing is left to cancel.
        if (await stop.isVisible()) throw error;
        return { ok: true, already_idle: true };
      }
      return { ok: true };
    }
    case 'recover-open': {
      await send('/recover', { enter: true });
      await page.waitForSelector('dialog.recovery-dialog[open]', { timeout: 15000 });
      const calls = await page.evaluate(() =>
        [...document.querySelectorAll('.recovery-row')].map(row => row.textContent),
      );
      return { ok: true, calls };
    }
    case 'recover-confirm': {
      await page.getByRole('button', { name: '确认结果未知', exact: true }).click();
      await page.waitForFunction(
        () => !document.querySelector('dialog.recovery-dialog[open]'),
        null,
        { timeout: 15000 },
      );
      return { ok: true };
    }
    case 'recover': {
      // The person's own path: `/recover` in the composer opens the
      // confirmation from the runtime's snapshot, and the dialog's confirm
      // button is the acknowledgement. No protocol call is injected here.
      await send('/recover', { enter: true });
      await page.waitForSelector('dialog.recovery-dialog[open]', { timeout: 15000 });
      const calls = await page.evaluate(() =>
        [...document.querySelectorAll('.recovery-row')].map(row => row.textContent),
      );
      await page.getByRole('button', { name: '确认结果未知', exact: true }).click();
      await page.waitForFunction(
        () => !document.querySelector('dialog.recovery-dialog[open]'),
        null,
        { timeout: 15000 },
      );
      return { ok: true, calls };
    }
    case 'snapshot':
      return { ok: true, snapshot: await snapshot() };
    case 'runtime-snapshot':
      return {
        ok: true,
        snapshot: await page.evaluate(id => window.desktop.snapshot(id), command.session),
      };
    case 'wait-text': {
      await page.waitForFunction(
        needle => document.body.textContent.includes(needle),
        command.needle,
        { timeout: command.timeout_ms ?? 60000 },
      );
      return { ok: true };
    }
    case 'wait-busy': {
      await page.waitForFunction(
        () => {
          const stop = document.querySelector('#stop');
          return !!stop && !stop.hidden;
        },
        null,
        { timeout: command.timeout_ms ?? 60000 },
      );
      return { ok: true };
    }
    case 'wait-plan': {
      const deadline = Date.now() + (command.timeout_ms ?? 60000);
      for (;;) {
        const snapshot = await page.evaluate(id => window.desktop.snapshot(id), command.session);
        const steps = snapshot?.plan?.steps ?? [];
        if (steps.some(step => String(step.description ?? '').includes(command.needle))) {
          return { ok: true, plan: snapshot.plan };
        }
        if (Date.now() >= deadline) {
          return { ok: false, error: `plan never contained ${command.needle}`, plan: snapshot?.plan ?? null };
        }
        await new Promise(resolve => setTimeout(resolve, 500));
      }
    }
    case 'wait-idle': {
      await page.waitForFunction(
        () => {
          const stop = document.querySelector('#stop');
          return !stop || stop.hidden;
        },
        null,
        { timeout: command.timeout_ms ?? 60000 },
      );
      return { ok: true };
    }
    case 'wait-plan': {
      const deadline = Date.now() + (command.timeout_ms ?? 60000);
      for (;;) {
        const snapshot = await page.evaluate(id => window.desktop.snapshot(id), command.session);
        const steps = snapshot?.plan?.steps ?? [];
        if (steps.some(step => String(step.description ?? '').includes(command.needle))) {
          return { ok: true, plan: snapshot.plan };
        }
        if (Date.now() >= deadline) {
          return { ok: false, error: `plan never contained ${command.needle}`, plan: snapshot?.plan ?? null };
        }
        await new Promise(resolve => setTimeout(resolve, 500));
      }
    }
    case 'wait-idle': {
      await page.waitForFunction(
        () => {
          const stop = document.querySelector('#stop');
          return !stop || stop.hidden;
        },
        null,
        { timeout: command.timeout_ms ?? 60000 },
      );
      return { ok: true };
    }
    case 'debug':
      return {
        ok: true,
        debug: await page.evaluate(() => {
          const row = [...document.querySelectorAll('.setting-row')].find(node =>
            node.textContent.includes('繁忙时的发送行为'),
          );
          const composer = document.querySelector('#message');
          const stop = document.querySelector('#stop');
          return {
            busySetting: row?.textContent ?? null,
            composerVisible: !!composer && !composer.hidden,
            composerDisabled: composer?.disabled ?? null,
            stopVisible: !!stop && !stop.hidden,
            bodyTail: document.body.textContent.slice(-1200),
          };
        }),
      };
    case 'user-shells':
      return {
        ok: true,
        shells: await page.evaluate(() => [...document.querySelectorAll('.user-shell-row')].map(node => ({
          key: node.dataset.key,
          status: node.dataset.status,
          command: node.querySelector('.user-shell-command')?.textContent ?? '',
          state: node.querySelector('.user-shell-status')?.textContent ?? '',
          output: node.querySelector('.user-shell-output pre')?.textContent ?? '',
        }))),
      };
    case 'wait-user-shell': {
      const deadline = Date.now() + (command.timeout_ms ?? 60000);
      for (;;) {
        const shells = await page.evaluate(() => [...document.querySelectorAll('.user-shell-row')].map(node => ({
          key: node.dataset.key,
          status: node.dataset.status,
          command: node.querySelector('.user-shell-command')?.textContent ?? '',
          state: node.querySelector('.user-shell-status')?.textContent ?? '',
          output: node.querySelector('.user-shell-output pre')?.textContent ?? '',
        })));
        const found = shells.find(shell => (!command.command || shell.command === command.command)
          && (!command.status || shell.status === command.status));
        if (found) return { ok: true, shell: found };
        if (Date.now() >= deadline) return { ok: false, error: `user shell never matched ${JSON.stringify(command)}`, shells };
        await new Promise(resolve => setTimeout(resolve, 200));
      }
    }
    case 'terminal-status':
      return { ok: true, status: await page.evaluate(() => document.querySelector('.terminal-view.user-shell-view')?.dataset.status ?? null) };
    case 'terminal-text':
      return { ok: true, text: await page.evaluate(() => document.querySelector('.terminal-view.user-shell-view .xterm-rows')?.textContent ?? '') };
    case 'wait-terminal-text': {
      const deadline = Date.now() + (command.timeout_ms ?? 60000);
      for (;;) {
        const text = await page.evaluate(() => document.querySelector('.terminal-view.user-shell-view .xterm-rows')?.textContent ?? '');
        if (text.includes(command.needle)) return { ok: true, text };
        if (Date.now() >= deadline) return { ok: false, error: `terminal never showed ${command.needle}`, text };
        await new Promise(resolve => setTimeout(resolve, 150));
      }
    }
    case 'terminal-type': {
      await page.locator('.terminal-view.user-shell-view .xterm-screen').click();
      await page.waitForTimeout(200);
      await page.keyboard.type(command.text ?? '', { delay: command.delay ?? 30 });
      if (command.enter !== false) await page.keyboard.press('Enter');
      return { ok: true };
    }
    case 'terminal-key':
      await page.locator('.terminal-view.user-shell-view .xterm-screen').click();
      await page.waitForTimeout(150);
      await page.keyboard.press(command.key);
      return { ok: true };
    case 'reload': {
      await page.reload();
      page.setDefaultTimeout(30000);
      await page.waitForFunction(() => window.desktop && document.querySelector('#message'), null, { timeout: 120000 });
      if (command.session) await openSession(command.session);
      // The saved tab layout is restored with the session, but the dock's
      // open/closed state is a live UI state. A person reopening the window
      // uses the visible control; do the same so an attached terminal is
      // actually mounted.
      const expanded = await page.evaluate(() => document.querySelector('#header-right-toggle')?.getAttribute('aria-expanded'));
      if (expanded !== 'true') {
        await page.locator('#header-right-toggle').click();
        await page.waitForTimeout(300);
      }
      return { ok: true };
    }
    case 'sessions':
      return {
        ok: true,
        sessions: await page.evaluate(() =>
          [...document.querySelectorAll('.session-row[data-session-id]')].map(row => ({
            id: row.dataset.sessionId,
            text: row.textContent.trim(),
          })),
        ),
      };
    case 'quit':
      return { ok: true, quit: true };
    default:
      return { ok: false, error: `unknown command ${command.cmd}` };
  }
}

async function main() {
  const packaged = process.env.DUAL_DESKTOP_APP;
  const profile = `--user-data-dir=${path.join(home, 'desktop-profile')}`;
  app = await electron.launch(
    packaged
      ? {
          executablePath: path.join(packaged, 'Contents/MacOS/CodeLeveler'),
          args: [profile],
          env: { ...process.env },
        }
      : { args: [root, profile], env: { ...process.env } },
  );
  page = await app.firstWindow();
  await useTerminalDom(page);
  page.setDefaultTimeout(30000);
  page.on('pageerror', error => errors.push(error.message));
  try {
    // The brand version is filled once the bridge has an identity; the
    // window is ready to use before that. The controls a scenario needs are
    // the preload API and the composer/workspace entry points.
    await page.waitForFunction(
      () =>
        window.desktop &&
        document.querySelector('#add-workspace') &&
        document.querySelector('#message'),
      null,
      { timeout: 120000 },
    );
  } catch (error) {
    const state = await page.evaluate(() => ({
      url: location.href,
      title: document.title,
      desktop: typeof window.desktop,
      brand: document.querySelector('#brand-version')?.textContent ?? null,
      body: document.body.textContent.slice(0, 2000),
    })).catch(() => ({}));
    await page.screenshot({ path: path.join(output, 'desktop-ready-failure.png') }).catch(() => {});
    throw new Error(`renderer not ready: ${error.message}; state=${JSON.stringify(state)}`);
  }
  await app.evaluate(({ dialog }, folder) => {
    dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] });
  }, workspace);
  await page.locator('#add-workspace').click();
  try {
    await page.waitForFunction(
      name => document.querySelector('#workspace-picker')?.textContent.includes(name),
      path.basename(workspace),
      { timeout: 120000 },
    );
  } catch (error) {
    const state = await page.evaluate(() => ({
      picker: document.querySelector('#workspace-picker')?.textContent ?? null,
      body: document.body.textContent.slice(0, 2000),
    })).catch(() => ({}));
    await page.screenshot({ path: path.join(output, 'desktop-workspace-failure.png') }).catch(() => {});
    throw new Error(`workspace add failed: ${error.message}; state=${JSON.stringify(state)}`);
  }
  await configureBusyInterrupt();
  result({ ok: true, ready: true, errors });

  const lines = readline.createInterface({ input: process.stdin });
  for await (const line of lines) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    let command;
    try {
      command = JSON.parse(trimmed);
    } catch (error) {
      result({ ok: false, error: `bad command JSON: ${error.message}` });
      continue;
    }
    try {
      const response = await handle(command);
      result(response);
      if (response.quit) break;
    } catch (error) {
      result({ ok: false, error: error.message, errors });
    }
  }
}

main().catch(error => {
  result({ ok: false, fatal: error.message, errors });
  process.exitCode = 1;
}).finally(async () => {
  try {
    await Promise.race([
      app?.evaluate(({ app: electronApp }) => electronApp.exit(0)),
      sleep(3000),
    ]);
  } catch { /* gone */ }
  try { app?.process()?.kill('SIGKILL'); } catch { /* gone */ }
});
