// Project/sidebar acceptance on the current UI: same-basename workspaces are
// distinct groups, rename and archive are real Runtime mutations, code copy is
// exact, and an oversized attachment fails visibly without losing the draft.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, writeFile, realpath } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

import os from 'node:os';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-project-'));
const home = path.join(temporary, 'home');
const first = path.join(temporary, 'a/shared');
const second = path.join(temporary, 'b/shared');
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(home, { recursive: true });
await mkdir(first, { recursive: true });
await mkdir(second, { recursive: true });
await mkdir(output, { recursive: true });
const code = 'console.log("actual clipboard");\nconst lineTwo = true;';
const answer = `# Project answer\n\n\`\`\`js\n${code}\n\`\`\`\n`;
const server = createServer(async (request, response) => {
  for await (const _chunk of request) { /* drain */ }
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  response.write(`data: ${JSON.stringify({ id: 'p', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: { content: answer }, finish_reason: null }] })}\n\n`);
  response.write(`data: ${JSON.stringify({ id: 'p', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\n`);
  response.end('data: [DONE]\n\n');
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\n`, { mode: 0o600 });
const evidence = { scope: 'real Electron + real Runtime; test-only provider and native chooser seam; clipboard restored' };
const errors = [];
let app;
let page;
let clipboardCaptured = false;
const pathAliases = async folder => [...new Set([folder, await realpath(folder)])];
// Choosing a directory returns to the home composer with no session yet; the
// session row is created only by the first message. Wait for the picker to name
// the selected full path (allowing a canonical /tmp alias), never for a row.
const chooseWorkspace = async folder => {
  const aliases = await pathAliases(folder);
  await app.evaluate(({ dialog }, selected) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [selected] }); }, folder);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(candidates => {
    const picker = document.querySelector('#workspace-picker');
    return !!picker && candidates.includes(picker.dataset.tooltip ?? '');
  }, aliases);
  assert.equal(await page.evaluate(() => !!document.querySelector('#home-context #workspace-picker')), true,
    `chosen workspace ${folder} must be shown in the home composer`);
  assert.match(await page.locator('#workspace-picker').innerText(), /shared/, `chosen workspace ${folder} must render its display name`);
  return aliases;
};
const waitSelected = async id => {
  await page.waitForFunction(target => {
    const row = document.querySelector(`.session-row[data-session-id="${target}"]`);
    return !!row && row.getAttribute('aria-selected') === 'true';
  }, id);
};
const replyObservation = async sessionId => page.evaluate(async id => {
  const snapshot = await window.desktop.snapshot(id).catch(error => ({ error: error.message }));
  const status = document.querySelector('#conversation-status');
  const rows = [...document.querySelectorAll('.message.assistant')].map(row => ({
    message_id: row.dataset.messageId ?? null,
    final: row.classList.contains('final'),
    streaming: row.classList.contains('streaming'),
    text_tail: row.querySelector('.markdown')?.innerText.slice(-100) ?? '',
  }));
  return {
    selected_session_id: document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null,
    conversation_status: status ? { text: status.textContent, data_status: status.dataset.status ?? null } : null,
    loading: !!document.querySelector('.conversation-loading'),
    dom_assistant_rows: rows,
    snapshot: snapshot ? {
      error: snapshot.error ?? null,
      task_status: snapshot.task_status ?? null,
      task_terminal: snapshot.task_terminal ?? null,
      messages: (snapshot.messages ?? []).map(message => ({ id: message.id ?? null, role: message.role, text_tail: String(message.text ?? '').slice(-100) })),
    } : null,
  };
}, sessionId);
const homeObservation = async () => page.evaluate(() => ({
  selected_session_id: document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null,
  workspace_tooltip: document.querySelector('#workspace-picker')?.dataset.tooltip ?? null,
  home_picker: !!document.querySelector('#home-context #workspace-picker'),
  session_rows: [...document.querySelectorAll('.session-row')].map(row => ({
    session_id: row.dataset.sessionId ?? null,
    workspace_path: row.closest('.workspace-group')?.dataset.workspacePath ?? null,
  })),
  conversation_status: document.querySelector('#conversation-status')?.textContent ?? null,
  loading: !!document.querySelector('.conversation-loading'),
  send_disabled: document.querySelector('#send')?.disabled ?? null,
}));
const observed = async (label, sessionId, action) => {
  try {
    return await action();
  } catch (error) {
    const observation = await (sessionId ? replyObservation(sessionId) : homeObservation())
      .catch(observeError => ({ error: observeError.message }));
    evidence[`diagnostic:${label}`] = observation;
    throw new Error(`${label} failed: ${error.message}; observation=${JSON.stringify(observation)}`, { cause: error });
  }
};
// Bounded Node-side polling: each probe is a plain page.evaluate value, never
// a waitForFunction handle whose returned Promise resolves to undefined.
const waitForNode = async (label, probe, timeout = 30000) => {
  const deadline = Date.now() + timeout;
  let last = null;
  for (;;) {
    last = await probe();
    if (last?.ready) return last;
    if (Date.now() >= deadline) throw new Error(`${label} did not settle within ${timeout}ms; last=${JSON.stringify(last)}`);
    await new Promise(resolve => setTimeout(resolve, 100));
  }
};
// Switching sessions is not finished when the row turns selected: the old
// transcript can still be mounted and the composer controls can still be
// locked while the loading notice arrives a frame later. Sample the DOM
// before and after the async snapshot, require both sides to agree, and only
// accept several consecutive identical ready polls before touching the input.
const waitIdleEmptySession = async sessionId => {
  let stable = 0;
  let lastSignature = null;
  return waitForNode(`idle empty session ${sessionId}`, async () => {
    const sample = await page.evaluate(async target => {
      const usable = node => !!node && !node.disabled && node.getAttribute('aria-disabled') !== 'true';
      const domState = () => {
        const row = document.querySelector(`.session-row[data-session-id="${CSS.escape(target)}"]`);
        const status = document.querySelector('#conversation-status');
        return {
          selected_session_id: document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null,
          target_row_selected: !!row && row.getAttribute('aria-selected') === 'true',
          loading: !!document.querySelector('.conversation-loading'),
          attachment_usable: usable(document.querySelector('#attachment-add')),
          model_usable: usable(document.querySelector('#model-picker')),
          dom_messages: document.querySelectorAll('#conversation .message').length,
          status_present: !!status,
          status_text: status?.textContent ?? null,
        };
      };
      const before = domState();
      const snapshot = await window.desktop.snapshot(target).catch(error => ({ error: error.message }));
      const after = domState();
      const domReady = JSON.stringify(before) === JSON.stringify(after)
        && before.selected_session_id === target
        && before.target_row_selected
        && !before.loading
        && before.attachment_usable
        && before.model_usable
        && before.dom_messages === 0
        && before.status_present
        && before.status_text !== '连接 Runtime…';
      // An idle session whose turn never started reports task_terminal as
      // null (the field may be omitted during serialization), not true.
      const snapshotReady = !snapshot.error
        && (snapshot.messages ?? []).length === 0
        && snapshot.task_status === 'idle'
        && snapshot.task_terminal == null;
      return {
        ready: domReady && snapshotReady,
        dom_before: before,
        dom_after: after,
        dom_ready: domReady,
        snapshot_error: snapshot.error ?? null,
        snapshot_message_count: (snapshot.messages ?? []).length,
        snapshot_task_status: snapshot.task_status ?? null,
        snapshot_task_terminal: snapshot.task_terminal ?? null,
      };
    }, sessionId);
    const signature = JSON.stringify([
      sample.dom_before,
      sample.snapshot_message_count,
      sample.snapshot_task_status,
      sample.snapshot_task_terminal,
    ]);
    if (sample.ready && signature === lastSignature) stable += 1;
    else stable = sample.ready ? 1 : 0;
    lastSignature = sample.ready ? signature : null;
    return { ...sample, stable, ready: sample.ready && stable >= 3 };
  }, 15000);
};
const awaitReplySnapshot = async (sessionId, prompt, marker) => {
  const settled = await waitForNode(`snapshot reply for ${sessionId}`, () => page.evaluate(async ({ sessionId, prompt, marker }) => {
    const snapshot = await window.desktop.snapshot(sessionId).catch(error => ({ error: error.message }));
    const selected = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null;
    const messages = snapshot.messages ?? [];
    const userIndex = messages.findIndex(message => message.role === 'user'
      && String(message.text ?? '').includes(prompt));
    const user = userIndex >= 0 ? messages[userIndex] : null;
    const assistant = userIndex >= 0
      ? messages.slice(userIndex + 1).filter(message => message.role === 'assistant'
        && String(message.text ?? '').includes(marker)).at(-1) ?? null
      : null;
    return {
      ready: !snapshot.error
        && selected === sessionId
        && !!snapshot.task_terminal && ['answered', 'completed'].includes(snapshot.task_status)
        && !!user && !!assistant,
      session_id: sessionId,
      selected_session_id: selected,
      snapshot_error: snapshot.error ?? null,
      repository: snapshot.repository ?? null,
      task_status: snapshot.task_status ?? null,
      task_terminal: snapshot.task_terminal ?? null,
      user_message_id: user?.id ?? null,
      assistant_message_id: assistant?.id ?? null,
      user_text: String(user?.text ?? ''),
      assistant_text: String(assistant?.text ?? ''),
    };
  }, { sessionId, prompt, marker }));
  assert.ok(settled.user_text.includes(prompt), `snapshot user message must carry the new prompt for ${sessionId}`);
  assert.ok(settled.assistant_text.includes(marker), `snapshot assistant message must carry the new reply for ${sessionId}`);
  return {
    session_id: settled.session_id,
    repository: settled.repository,
    task_status: settled.task_status,
    task_terminal: settled.task_terminal,
    user_message_id: settled.user_message_id,
    assistant_message_id: settled.assistant_message_id,
    user_text: settled.user_text,
    assistant_text: settled.assistant_text,
  };
};
// Lock the selected session's own final assistant row by the real prompt and
// reply content, never by assuming a Runtime message id equals a DOM row id.
// Copy / wrap only runs after this row stays final and unchanged for three
// consecutive page-timer pulses; the evaluate returns a bounded failure.
const replySettled = async (sessionId, prompt, marker) => {
  const locked = await page.evaluate(({ sessionId, prompt, marker, timeout }) => new Promise(resolve => {
    const deadline = performance.now() + timeout;
    let last = null;
    let stable = 0;
    const probe = () => {
      const selected = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null;
      const users = [...document.querySelectorAll('#conversation .message.user')];
      const matched = [...document.querySelectorAll('#conversation .message.assistant')]
        .filter(row => row.querySelector('.markdown')?.innerText.includes(marker));
      const row = matched.length === 1 ? matched[0] : null;
      const markdown = row?.querySelector('.markdown') ?? null;
      const block = row?.querySelector('.md-code-block') ?? null;
      const code = block?.querySelector('pre.md-pre code') ?? null;
      const status = document.querySelector('#conversation-status');
      const ready = selected === sessionId
        && users.length === 1 && users[0].innerText.includes(prompt)
        && !!row && row.classList.contains('final') && !row.classList.contains('streaming')
        && matched.length === 1 && row.querySelectorAll('.md-code-block').length === 1
        && !!markdown && markdown.innerText.includes(marker)
        && !!block && block.querySelectorAll('.md-code-head').length === 1
        && !!code && code.textContent.includes(marker)
        && !!status && ['answered', 'completed'].includes(status.dataset.status)
        && ['已回答', '已完成'].includes(status.textContent);
      if (ready && last && last.row === row && last.markdown === markdown && last.block === block && last.code === code) {
        stable += 1;
        if (stable >= 3) {
          const token = `accept-${crypto.randomUUID()}`;
          row.dataset.acceptanceRow = token;
          resolve({
            ok: true,
            row_token: token,
            dom_message_id: row.dataset.messageId ?? null,
            selected_session_id: selected,
            status_text: status.textContent,
            status_data: status.dataset.status ?? null,
          });
          return;
        }
      } else {
        stable = ready ? 1 : 0;
      }
      last = ready ? { row, markdown, block, code } : null;
      if (performance.now() >= deadline) {
        resolve({
          ok: false,
          selected_session_id: selected,
          user_count: users.length,
          matched_count: matched.length,
          row_final: !!row?.classList.contains('final'),
          row_streaming: !!row?.classList.contains('streaming'),
          code_blocks: row?.querySelectorAll('.md-code-block').length ?? 0,
          status_text: status?.textContent ?? null,
          status_data: status?.dataset.status ?? null,
          stable,
        });
        return;
      }
      setTimeout(probe, 16);
    };
    probe();
  }), { sessionId, prompt, marker, timeout: 30000 });
  assert.equal(locked?.ok, true, `reply for ${sessionId} must stabilize as the selected session's own final row: ${JSON.stringify(locked)}`);
  assert.ok(locked.row_token, `reply for ${sessionId} must lock its own final row`);
  assert.equal(locked.selected_session_id, sessionId);
  return locked;
};
const sendAndAwaitReply = async (sessionId, prompt, marker) => observed(`reply:${sessionId}`, sessionId, async () => {
  await waitSelected(sessionId);
  await page.locator('#message').fill(prompt);
  // The composer lock can drop a frame after the draft lands: wait until the
  // selected session still holds the full prompt with send and composer
  // controls usable across consecutive samples, then click exactly once.
  let stable = 0;
  let lastSignature = null;
  const composer = await waitForNode(`composer ready for ${sessionId}`, async () => {
    const sample = await page.evaluate(({ sessionId, prompt }) => {
      const usable = node => !!node && !node.disabled && node.getAttribute('aria-disabled') !== 'true';
      const input = document.querySelector('#message');
      const send = document.querySelector('#send');
      return {
        ready: document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId === sessionId
          && !!input && input.value === prompt
          && usable(send)
          && usable(document.querySelector('#attachment-add'))
          && usable(document.querySelector('#model-picker'))
          && !document.querySelector('.conversation-loading'),
        selected_session_id: document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null,
        input_value: input?.value ?? null,
        send_disabled: send?.disabled ?? null,
        attachment_usable: usable(document.querySelector('#attachment-add')),
        model_usable: usable(document.querySelector('#model-picker')),
        loading: !!document.querySelector('.conversation-loading'),
      };
    }, { sessionId, prompt });
    const signature = JSON.stringify(sample);
    if (sample.ready && signature === lastSignature) stable += 1;
    else stable = sample.ready ? 1 : 0;
    lastSignature = sample.ready ? signature : null;
    return { ...sample, stable, ready: sample.ready && stable >= 3 };
  });
  assert.equal(composer.input_value, prompt);
  assert.equal(await page.locator('#message').inputValue(), prompt);
  assert.equal(await page.locator('#send').isEnabled(), true, `send must be enabled for ${sessionId}`);
  await page.locator('#send').click();
  const reply = await awaitReplySnapshot(sessionId, prompt, marker);
  const dom = await replySettled(sessionId, prompt, marker);
  return {
    ...reply,
    dom_message_id: dom.dom_message_id,
    dom_row_token: dom.row_token,
    dom_status: { text: dom.status_text, data_status: dom.status_data },
  };
});
// Workspace sends start on the home composer: no session exists until the
// first message is sent, so there is no row to wait for beforehand. Node-side
// bounded polling confirms the new task id, its selected row, the real
// directory, the snapshot repository and the committed prompt.
const waitCreatedSession = async (folder, baselineTasks, canonical) => waitForNode(`new session for ${folder}`, async () => {
  const seen = await page.evaluate(async baseline => {
    const tasks = (await window.desktop.listTasks())?.tasks ?? [];
    const fresh = [];
    for (const task of tasks) {
      if (baseline.includes(task.id)) continue;
      const snapshot = await window.desktop.snapshot(task.id).catch(error => ({ error: error.message }));
      const row = [...document.querySelectorAll('.session-row')].find(node => node.dataset.sessionId === task.id) ?? null;
      fresh.push({
        session_id: task.id,
        repository: snapshot.repository ?? null,
        snapshot_error: snapshot.error ?? null,
        row_present: !!row,
        workspace_path: row?.closest('.workspace-group')?.dataset.workspacePath ?? null,
      });
    }
    return {
      fresh,
      selected_session_id: document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null,
    };
  }, baselineTasks);
  for (const candidate of seen.fresh) {
    const repositoryReal = candidate.repository ? await realpath(candidate.repository).catch(() => null) : null;
    const workspaceReal = candidate.workspace_path ? await realpath(candidate.workspace_path).catch(() => null) : null;
    if (candidate.row_present && !candidate.snapshot_error
      && seen.selected_session_id === candidate.session_id
      && repositoryReal === canonical && workspaceReal === canonical) {
      return {
        ready: true,
        ...candidate,
        selected_session_id: seen.selected_session_id,
        repository_real: repositoryReal,
        workspace_real: workspaceReal,
      };
    }
  }
  return { ready: false, ...seen };
});
const sendFromHome = async (folder, prompt, marker) => observed(`home-reply:${path.basename(folder)}`, null, async () => {
  const canonical = await realpath(folder);
  const baselineTasks = await page.evaluate(async () => ((await window.desktop.listTasks())?.tasks ?? []).map(task => task.id));
  await page.locator('#message').fill(prompt);
  assert.equal(await page.locator('#message').inputValue(), prompt, 'home draft must hold the full prompt');
  await page.waitForFunction(() => {
    const send = document.querySelector('#send');
    return !!send && !send.disabled;
  });
  assert.equal(await page.locator('#send').isEnabled(), true, `send must be enabled for the home prompt: ${prompt}`);
  await page.locator('#send').click();
  const created = await waitCreatedSession(folder, baselineTasks, canonical);
  assert.ok(created?.session_id, `sending from home must create a selected session row for ${folder}`);
  return observed(`reply:${created.session_id}`, created.session_id, async () => {
    assert.equal(created.repository_real, canonical, `snapshot.repository must be the real workspace directory for ${folder}`);
    assert.equal(created.workspace_real, canonical, `the new session row must sit under the real workspace directory for ${folder}`);
    const reply = await awaitReplySnapshot(created.session_id, prompt, marker);
    assert.equal(await realpath(reply.repository), canonical);
    const dom = await replySettled(created.session_id, prompt, marker);
    return {
      ...reply,
      workspace_path: created.workspace_path,
      dom_message_id: dom.dom_message_id,
      dom_row_token: dom.row_token,
      dom_status: { text: dom.status_text, data_status: dom.status_data },
    };
  });
});
const wrapState = async (sessionId, rowToken, token) => page.evaluate(({ sessionId, rowToken, token }) => {
  const selected = document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null;
  const row = document.querySelector(`.message.assistant[data-acceptance-row="${rowToken}"]`);
  const block = row?.querySelector('.md-code-block') ?? null;
  const button = block?.querySelector('.md-wrap-btn') ?? null;
  const pre = block?.querySelector('pre.md-pre') ?? null;
  return {
    selected_session_id: selected,
    row_present: !!row,
    row_final: !!row?.classList.contains('final'),
    row_streaming: !!row?.classList.contains('streaming'),
    block_present: !!block,
    head_count: block?.querySelectorAll('.md-code-head').length ?? 0,
    wrap_buttons: block?.querySelectorAll('.md-wrap-btn').length ?? 0,
    pressed: button?.getAttribute('aria-pressed') ?? null,
    wrap_class: !!pre?.classList.contains('wrap'),
    same_wrap_button: !!button && button.dataset.acceptanceToken === token,
    same_pre: !!pre && pre.dataset.acceptanceToken === token,
    button_connected: !!button?.isConnected,
  };
}, { sessionId, rowToken, token });
const restoreClipboard = async () => {
  if (!app || !clipboardCaptured) return null;
  const restoredText = await app.evaluate(async ({ clipboard }) => {
    const saved = globalThis.__projectClipboard ?? [];
    if (saved.length) await clipboard.write(saved);
    else clipboard.clear();
    delete globalThis.__projectClipboard;
    return clipboard.readText();
  });
  clipboardCaptured = false;
  return restoredText;
};
// Row controls (pin / archive / more) must be laid out in flow: no overlap and
// each centre must be the real hit target, on hover as well as keyboard focus.
const actionLayout = async rowLocator => rowLocator.evaluate(row => {
  const rect = element => {
    const r = element.getBoundingClientRect();
    return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height };
  };
  const boxes = { row: rect(row) };
  const nodes = {
    pin: row.querySelector('.session-pin'),
    archive: row.querySelector('.session-action[aria-label^="归档"]'),
    more: row.querySelector('.session-more'),
  };
  for (const [name, node] of Object.entries(nodes)) {
    if (!node) { boxes[name] = null; continue; }
    const box = rect(node);
    const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
    boxes[name] = { ...box, hit: !!hit && (hit === node || node.contains(hit)) };
  }
  return boxes;
});
const assertActionLayout = async (rowLocator, phase) => {
  const boxes = await actionLayout(rowLocator);
  for (const name of ['pin', 'archive', 'more']) {
    const box = boxes[name];
    assert.ok(box, `${phase}: ${name} control must be rendered`);
    assert.ok(box.width >= 24 && box.height >= 24, `${phase}: ${name} target ${box.width}x${box.height} is below 24px`);
    assert.ok(box.left >= boxes.row.left - 0.5 && box.right <= boxes.row.right + 0.5 && box.top >= boxes.row.top - 0.5 && box.bottom <= boxes.row.bottom + 0.5, `${phase}: ${name} escapes the session row`);
    assert.equal(box.hit, true, `${phase}: ${name} must receive real pointer events at its centre (not covered by another control)`);
  }
  for (const [a, b] of [['pin', 'archive'], ['pin', 'more'], ['archive', 'more']]) {
    const overlap = boxes[a].left < boxes[b].right && boxes[b].left < boxes[a].right && boxes[a].top < boxes[b].bottom && boxes[b].top < boxes[a].bottom;
    assert.equal(overlap, false, `${phase}: ${a} and ${b} must not overlap (${JSON.stringify(boxes[a])} vs ${JSON.stringify(boxes[b])})`);
  }
  return boxes;
};
// Keyboard focus must land on the real control and stay there after the
// pointer leaves the row. Capture the focused node once, never re-focus or
// retry, and report only a redacted active-element shape plus connectivity and
// replacement facts when a sidebar redraw loses focus.
const focusActionControl = async rowLocator => {
  const control = rowLocator.locator('.session-more');
  const token = `accept-${crypto.randomUUID()}`;
  await control.evaluate((node, value) => {
    node.dataset.acceptanceFocus = value;
    // Keep the captured node even if a sidebar redraw detaches it.
    globalThis.__projectFocusTarget = { token: value, node };
  }, token);
  await control.focus();
  const rowBox = await rowLocator.boundingBox();
  const view = await page.evaluate(() => ({ width: innerWidth, height: innerHeight }));
  const corners = [
    { x: 1, y: 1 },
    { x: view.width - 2, y: 1 },
    { x: 1, y: view.height - 2 },
    { x: view.width - 2, y: view.height - 2 },
  ];
  const outside = rowBox
    ? corners.find(point => point.x < rowBox.x || point.x > rowBox.x + rowBox.width || point.y < rowBox.y || point.y > rowBox.y + rowBox.height)
    : null;
  await page.mouse.move(outside?.x ?? 1, outside?.y ?? 1);
  return token;
};
const focusActionState = async token => page.evaluate(value => {
  const entry = globalThis.__projectFocusTarget?.token === value ? globalThis.__projectFocusTarget : null;
  const original = entry?.node ?? null;
  const row = original?.closest('.session-row') ?? null;
  const sessionId = row?.dataset.sessionId ?? null;
  const liveRow = sessionId ? document.querySelector(`.session-row[data-session-id="${CSS.escape(sessionId)}"]`) : null;
  const active = document.activeElement;
  const describe = node => node ? {
    tag: node.tagName?.toLowerCase() ?? null,
    classes: node.classList ? [...node.classList].slice(0, 12) : [],
    is_body: node === document.body,
  } : null;
  const state = {
    target_present: !!original,
    target_connected: !!original?.isConnected,
    active_element: describe(active),
    active_is_target: !!original && (active === original || original.contains(active)),
    active_within_row: !!liveRow && !!active && liveRow.contains(active),
    row_present: !!liveRow,
    row_replaced: !!row && !!liveRow && row !== liveRow,
    more_replaced: !!original && !!liveRow && liveRow.querySelector('.session-more') !== original,
    more_count: liveRow?.querySelectorAll('.session-more').length ?? 0,
  };
  delete globalThis.__projectFocusTarget;
  return state;
}, token);
const assertKeyboardActionLayout = async (rowLocator, token) => {
  let boxes = null;
  let layoutError = null;
  try {
    boxes = await assertActionLayout(rowLocator, 'focus-within');
  } catch (error) {
    layoutError = error;
  }
  const focus = await focusActionState(token);
  const detail = JSON.stringify({ focus, layout_error: layoutError?.message ?? null });
  assert.equal(focus.active_is_target, true,
    `focus-within: the focused control must be the real document.activeElement after the pointer leaves the row; ${detail}`);
  if (layoutError) throw new Error(`${layoutError.message}; focus=${JSON.stringify(focus)}`, { cause: layoutError });
  return { ...boxes, focus };
};
try {
  app = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, LEVELER_HOME: home, LEVELER_BINARY: process.env.LEVELER_BINARY ?? path.resolve(root, '../../../target/debug/leveler'), LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '10' },
  });
  page = await app.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => errors.push(error.message));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.locator('#new-session').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]') && document.querySelector('#conversation-status').textContent !== '连接 Runtime…');
  const looseId = await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id');
  await chooseWorkspace(first);
  const firstReply = await sendFromHome(first, 'first workspace task', 'actual clipboard');
  evidence.first_reply = firstReply;
  const firstId = firstReply.session_id;
  await chooseWorkspace(second);
  const secondReply = await sendFromHome(second, 'second workspace task', 'actual clipboard');
  evidence.second_reply = secondReply;
  const secondId = secondReply.session_id;
  const paths = [firstReply.workspace_path, secondReply.workspace_path];
  assert.equal(await realpath(paths[0]), await realpath(first));
  assert.equal(await realpath(paths[1]), await realpath(second));
  assert.notEqual(paths[0], paths[1]);
  for (const workspacePath of paths) {
    const group = page.locator(`.workspace-group[data-workspace-path="${workspacePath}"]`);
    assert.equal(await group.count(), 1, `group ${workspacePath}`);
    assert.equal(await group.locator('.session-row').count(), 1);
  }
  evidence.same_basename_groups = paths;
  const fold = page.locator(`.workspace-group[data-workspace-path="${paths[0]}"] .group-fold`);
  await page.locator('#message').fill('Draft survives group fold');
  await fold.click();
  assert.equal(await page.locator(`.workspace-group[data-workspace-path="${paths[0]}"] .workspace-sessions`).isVisible(), false);
  assert.equal(await page.locator('#message').inputValue(), 'Draft survives group fold');
  await fold.click();
  evidence.group_fold_draft = true;
  // Inline rename is the current row-level mutation; it must land in Runtime.
  const row = page.locator(`.session-row[data-session-id="${firstId}"]`);
  await row.locator('.session-title').dblclick();
  await page.locator('.sidebar-rename-input').fill('Renamed shared task');
  await page.locator('.sidebar-rename-input').press('Enter');
  await page.waitForFunction(id => window.desktop.snapshot(id).then(snapshot => snapshot.goal === 'Renamed shared task'), firstId);
  await page.waitForFunction(id => document.querySelector(`.session-row[data-session-id="${id}"] .session-title`)?.textContent === 'Renamed shared task', firstId, { timeout: 5000 });
  evidence.rename = (await page.evaluate(id => window.desktop.snapshot(id), firstId)).goal;
  // The session ··· menu must also enter the header title editor. This path
  // opens the task first, so it must not be swallowed by the loading guard.
  await row.hover();
  await row.locator('.session-more').click();
  await page.locator('.menu .menu-item').filter({ hasText: '重命名' }).click();
  await page.locator('#conversation-header .title-input').waitFor({ timeout: 5000 });
  await page.locator('#conversation-header .title-input').fill('Renamed from menu');
  await page.locator('#conversation-header .title-input').press('Enter');
  await page.waitForFunction(id => window.desktop.snapshot(id).then(snapshot => snapshot.goal === 'Renamed from menu'), firstId);
  evidence.menu_rename = (await page.evaluate(id => window.desktop.snapshot(id), firstId)).goal;
  // Archive hides from the default index; the record stays reachable with
  // the archived filter.
  const archiveRow = page.locator(`.session-row[data-session-id="${secondId}"]`);
  await archiveRow.hover();
  evidence.row_actions_hover = await assertActionLayout(archiveRow, 'hover');
  const focusToken = await focusActionControl(archiveRow);
  evidence.row_actions_keyboard = await assertKeyboardActionLayout(archiveRow, focusToken);
  await archiveRow.locator('.session-action[aria-label^="归档"]').click();
  await page.locator('.confirm-modal .button.danger').click();
  await page.waitForFunction(id => !document.querySelector(`.session-row[data-session-id="${id}"]`), secondId);
  assert.equal((await page.evaluate(() => window.desktop.listTasks())).tasks.some(task => task.id === secondId), false);
  await page.locator('#view-options').click();
  await page.locator('.menu .menu-item').filter({ hasText: '包含归档' }).first().click();
  await page.waitForFunction(id => !!document.querySelector(`.session-row[data-session-id="${id}"]`), secondId);
  assert.match(await page.locator(`.session-row[data-session-id="${secondId}"] .session-meta`).innerText(), /已归档/);
  evidence.archive = true;
  await page.locator('#view-options').click();
  await page.locator('.menu .menu-item').filter({ hasText: '默认（不含归档）' }).first().click();
  // Forking a sidebar session that is not currently open must open it first;
  // the runtime rejects fork_session with 'session is not selected' otherwise.
  await page.locator(`.session-row[data-session-id="${firstId}"]`).hover();
  await page.locator(`.session-row[data-session-id="${firstId}"] .session-more`).click();
  await page.locator('.menu .menu-item').filter({ hasText: '分叉会话' }).click();
  await page.waitForFunction(() => [...document.querySelectorAll('.session-title')].some(node => node.textContent.includes('(分叉)')), null, { timeout: 10000 });
  evidence.fork_from_sidebar = (await page.evaluate(() => window.desktop.listTasks())).tasks.filter(task => task.title?.includes('(分叉)')).length;
  // Exact code copy from a real assistant markdown response.
  const originalClipboardText = await app.evaluate(async ({ clipboard, ClipboardItem }) => {
    const saved = [];
    for (const item of await clipboard.read()) {
      const data = Object.create(null);
      for (const type of item.types) data[type] = await item.getType(type);
      saved.push(new ClipboardItem(data));
    }
    globalThis.__projectClipboard = saved;
    return clipboard.readText();
  });
  clipboardCaptured = true;
  await page.locator(`.session-row[data-session-id="${looseId}"]`).click();
  // The selected row alone is not enough: the previous session's transcript
  // stays mounted until the open resolves, so wait for this blank session's
  // own empty history to be rendered before sending.
  await waitIdleEmptySession(looseId);
  const looseReply = await sendAndAwaitReply(looseId, 'show code', 'actual clipboard');
  evidence.loose_reply = looseReply;
  const rowToken = looseReply.dom_row_token;
  const replyRow = page.locator(`.message.assistant[data-acceptance-row="${rowToken}"]`);
  assert.equal(await replyRow.count(), 1, `new reply for ${looseId} must map to exactly one locked assistant row`);
  const lockedRow = await replyRow.evaluate(row => ({
    selected_session_id: document.querySelector('.session-row[aria-selected="true"]')?.dataset.sessionId ?? null,
    final: row.classList.contains('final'),
    streaming: row.classList.contains('streaming'),
    dom_message_id: row.dataset.messageId ?? null,
  }));
  assert.equal(lockedRow.selected_session_id, looseId, `locked row must belong to the selected session ${looseId}`);
  assert.equal(lockedRow.final, true, 'locked reply row must be final');
  assert.equal(lockedRow.streaming, false, 'locked reply row must not be streaming');
  evidence.locked_reply = { snapshot_message_id: looseReply.assistant_message_id, ...lockedRow };
  const codeBlock = replyRow.locator('.md-code-block');
  assert.equal(await codeBlock.count(), 1, `new reply for ${looseId} must contain exactly one code block`);
  assert.equal(await replyRow.locator('.md-code-head').count(), 1, `new reply for ${looseId} must have exactly one code header`);
  assert.equal(await replyRow.locator('.code-banner').count(), 0);
  assert.equal(await replyRow.locator('.code-copy').count(), 0);
  assert.equal(await codeBlock.locator('.md-code-lang').innerText(), 'js');
  const codePre = codeBlock.locator('pre.md-pre');
  assert.equal(await codePre.locator('code.language-js').textContent(), code);
  const wrapButton = codeBlock.locator('.md-wrap-btn');
  assert.equal(await wrapButton.getAttribute('aria-label'), '自动换行');
  assert.equal(await wrapButton.getAttribute('aria-pressed'), 'false');
  const wrapToken = await codeBlock.evaluate(block => {
    const token = `accept-${crypto.randomUUID()}`;
    block.querySelector('.md-wrap-btn').dataset.acceptanceToken = token;
    block.querySelector('pre.md-pre').dataset.acceptanceToken = token;
    return token;
  });
  await wrapButton.click();
  const firstWrap = await wrapState(looseId, rowToken, wrapToken);
  evidence.code_wrap_first = firstWrap;
  assert.equal(firstWrap.selected_session_id, looseId, `wrap 1 ran outside ${looseId}: ${JSON.stringify(firstWrap)}`);
  assert.equal(firstWrap.same_wrap_button, true, `wrap 1 button node was replaced after click: ${JSON.stringify(firstWrap)}`);
  assert.equal(firstWrap.same_pre, true, `wrap 1 pre node was replaced after click: ${JSON.stringify(firstWrap)}`);
  assert.equal(firstWrap.pressed, 'true', `wrap 1 aria-pressed: ${JSON.stringify(firstWrap)}`);
  assert.equal(firstWrap.wrap_class, true, `wrap 1 pre.wrap: ${JSON.stringify(firstWrap)}`);
  await wrapButton.click();
  const secondWrap = await wrapState(looseId, rowToken, wrapToken);
  evidence.code_wrap_second = secondWrap;
  assert.equal(secondWrap.selected_session_id, looseId, `wrap 2 ran outside ${looseId}: ${JSON.stringify(secondWrap)}`);
  assert.equal(secondWrap.same_wrap_button, true, `wrap 2 button node was replaced after click: ${JSON.stringify(secondWrap)}`);
  assert.equal(secondWrap.same_pre, true, `wrap 2 pre node was replaced after click: ${JSON.stringify(secondWrap)}`);
  assert.equal(secondWrap.pressed, 'false', `wrap 2 aria-pressed: ${JSON.stringify(secondWrap)}`);
  assert.equal(secondWrap.wrap_class, false, `wrap 2 pre.wrap: ${JSON.stringify(secondWrap)}`);
  const copyCode = codeBlock.locator('.md-copy-btn');
  assert.equal(await copyCode.getAttribute('aria-label'), '复制 js 代码');
  await copyCode.click();
  await page.waitForFunction(target => document.querySelector(`.message.assistant[data-acceptance-row="${target}"] .md-copy-btn`)?.textContent === '已复制', rowToken, { timeout: 5000 });
  assert.equal(await copyCode.innerText(), '已复制');
  assert.equal(await app.evaluate(({ clipboard }) => clipboard.readText()), code);
  evidence.code_copy = true;
  const restoredClipboardText = await restoreClipboard();
  assert.equal(restoredClipboardText, originalClipboardText, 'clipboard must be restored to its original text');
  evidence.clipboard_restored = true;
  // An oversized pick fails before Runtime and leaves the draft intact.
  const oversized = path.join(temporary, 'oversized.bin');
  await writeFile(oversized, Buffer.alloc(21 * 1024 * 1024));
  await app.evaluate(({ dialog }, selected) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [selected] }); }, oversized);
  await page.locator('#message').fill('Draft survives upload failure');
  await page.locator('#attachment-add').click();
  await page.locator('#command-popover .menu-item[data-command-id="file"]').click();
  await page.waitForSelector('.attachment-chip[data-attachment-status="failed"]');
  assert.match(await page.locator('.attachment-chip').innerText(), /20 MiB/);
  assert.equal(await page.locator('#message').inputValue(), 'Draft survives upload failure');
  evidence.upload_failure = true;
  await page.screenshot({ path: path.join(output, 'project-interactions.png') });
  assert.deepEqual(errors, []);
  Object.assign(evidence, { page_errors: errors, passed: true });
  await writeFile(path.join(output, 'project-interactions-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  Object.assign(evidence, { passed: false, error: error.message, page_errors: errors });
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'project-interactions-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'project-interactions-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  throw error;
} finally {
  try {
    await restoreClipboard();
  } catch (restoreError) {
    console.error('CLIPBOARD_RESTORE_ERROR', restoreError.message);
  } finally {
    if (app) await app.evaluate(({ app }) => app.exit(0)).catch(() => {});
    await new Promise(resolve => server.close(resolve));
  }
}
