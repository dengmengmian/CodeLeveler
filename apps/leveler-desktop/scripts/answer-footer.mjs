// Real Electron rendering with the explicit synthetic, read-only layout peer.
import {_electron as electron} from 'playwright';
import assert from 'node:assert/strict';
import {mkdtemp, mkdir, writeFile} from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import {fileURLToPath} from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const output = path.resolve(root, '../../docs/dev/desktop-source-alignment');
await mkdir(output, {recursive:true});
const temp = await mkdtemp(path.join(os.tmpdir(), 'answer-footer-'));
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
const wrapper = path.join(temp, 'peer');
await writeFile(wrapper, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(path.join(root, 'test/fixtures/conversation-layout.cjs'))} "$@"\n`, {mode:0o700});
let app;
try {
  app = await electron.launch({args:[root, `--user-data-dir=${path.join(temp,'profile')}`], env:{...process.env, ELECTRON_RUN_AS_NODE:undefined, LEVELER_BINARY:wrapper, LEVELER_HOME:temp}});
  const page = await app.firstWindow();
  page.setDefaultTimeout(20000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.locator('.session-row').first().waitFor();
  while (!await page.locator('.session-row[data-session-id="footer"]').count()) await page.locator('.group-overflow').first().click();
  await page.locator('.session-row[data-session-id="footer"]').click();
  const usage = page.getByRole('button', {name:'查看本轮 Token 用量', exact:true});
  await usage.waitFor();
  assert.equal(await page.locator('.message.assistant.final .message-elapsed').count(), 1);
  assert.match(await page.locator('.message-elapsed').innerText(), /用时 24 秒/);
  await page.locator('#context-occupancy').waitFor();
  assert.match(await page.locator('#context-occupancy').innerText(), /上下文.*—/);
  await page.locator('#context-occupancy').click();
  await page.locator('#token-stats-dialog').waitFor();
  assert.match(await page.locator('#token-stats-panel').innerText(), /暂无上下文统计/);
  await page.getByRole('button', {name:'关闭模型统计',exact:true}).click();
  assert.equal(await usage.evaluate(node => !!node.closest('.message.assistant.final .message-actions')), true);
  assert.equal(await page.locator('.turn-receipt[data-status="answered"]').isVisible(), false);
  await page.locator('#conversation-plan').waitFor();
  assert.equal(await page.locator('.plan-card-row, .todo-dock').count(), 0, 'no duplicate legacy plan cards');
  assert.match(await page.locator('#conversation-plan').innerText(), /2\/2/);
  await usage.click();
  const dialog = page.locator('.turn-usage-dialog');
  const boxes = await dialog.evaluate(node => {
    const title = node.querySelector('h2').getBoundingClientRect();
    const close = node.querySelector('.icon-button').getBoundingClientRect();
    return {sameRow:Math.abs(title.y + title.height/2 - close.y - close.height/2)<1, closeOnRight:close.x>title.right};
  });
  assert.deepEqual(boxes, {sameRow:true, closeOnRight:true});
  await page.screenshot({path:path.join(output,'usage-dialog.png')});
  await page.getByRole('button', {name:'关闭本轮用量', exact:true}).click();
  await page.screenshot({path:path.join(output,'answer-footer.png')});
  await page.evaluate(() => {
    const key = 'codeleveler.rightbar.v1';
    const stored = JSON.parse(localStorage.getItem(key) || '{}');
    stored.bySession ??= {};
    stored.bySession.footer = {panes:[{id:'pane1',tabs:['stale-browser'],activeId:'stale-browser'}],tabs:{'stale-browser':{id:'stale-browser',kind:'browser',title:'浏览器',browserId:'previous-process-tab'}},activePane:'pane1',seq:2};
    localStorage.setItem(key, JSON.stringify(stored));
  });
  await page.reload();
  await page.locator('.session-row').first().waitFor();
  while (!await page.locator('.session-row[data-session-id="footer"]').count()) await page.locator('.group-overflow').first().click();
  await page.locator('.session-row[data-session-id="footer"]').click();
  await page.locator('#header-right-toggle').click();
  await page.waitForFunction(() => document.querySelector('.browser-view') && document.querySelector('.browser-address-wrap input'));
  await page.waitForFunction(async () => !!document.querySelector('.browser-error') || (await window.desktop.browserState()).tabs.length>0);
  assert.doesNotMatch(await page.locator('.browser-view').innerText(), /Browser tab is no longer available/);
  await app.evaluate(({BrowserWindow}) => BrowserWindow.getAllWindows()[0].setSize(700,820));
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth>innerWidth), false);
  assert.deepEqual(errors, []);
  await writeFile(path.join(output,'evidence.json'), JSON.stringify({scope:'synthetic read-only peer, real Electron renderer',footerSameRow:true,closeTopRight:true,singlePlan:true,elapsedMs:24000,contextUnknownVisible:true,staleBrowserRestored:true,errors,passed:true},null,2));
  console.log('Answer footer, dialog close placement and single plan entry passed.');
} finally {
  if(app) await app.evaluate(({app}) => app.exit(0));
}
