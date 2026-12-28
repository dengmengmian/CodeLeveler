// Dedicated isolated user profile. Sampling is observational and sends no
// interaction to the renderer or Runtime between the two checkpoints.
import { botJourney } from './bot-ux-fixture.mjs';
import { setTimeout as delay } from 'node:timers/promises';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { appendFile } from 'node:fs/promises';
import path from 'node:path';

const duration = Number(process.env.LEVELER_SOAK_SECONDS || 1800);
await botJourney('idle', () => { throw new Error('Unexpected inference'); }, async fixture => {
  const { app, page, execute, query, workspace, choose, record, evidence } = fixture;
  await choose();
  await page.evaluate(async id => {
    const folder = await window.desktop.chooseFolder();
    await window.desktop.createTask(folder.id, id);
  }, randomUUID());
  const { bot } = await query({type: 'create', create: {name:'Idle observer', workspace}});
  assert.ok(bot?.accessible_here);
  await page.locator('#bot-shortcuts .bot-quick').click();
  await page.locator('#bot-tasks').waitFor();
  const { pid } = await page.evaluate(() => window.desktop.runtimeInfo());
  const procs = await app.evaluate(({app, ipcMain}) => {
    const handlers = ipcMain._invokeHandlers;
    globalThis.idleIPC = {};
    if (handlers instanceof Map) {
      for (const [name, handler] of handlers) {
        if (!name.startsWith('desktop:')) continue;
        handlers.set(name, (...args) => {
          globalThis.idleIPC[name] = (globalThis.idleIPC[name] || 0) + 1;
          return handler(...args);
        });
      }
    } else globalThis.idleIPC = null;
    return app.getAppMetrics().filter(m => ['Browser','Tab'].includes(m.type)).map(m => [m.type, m.pid]);
  });
  await page.evaluate(() => {
    window.idleStats = {events:{}, projections:0, chat:0};
    window.desktop.onEvent(frame => {
      const events = window.idleStats.events;
      events[frame.event] = (events[frame.event] || 0) + 1;
    });
    for (const [id, key] of [['bot-shortcuts','projections'], ['conversation','chat']]) {
      new MutationObserver(() => window.idleStats[key]++).observe(document.getElementById(id), {childList:true,subtree:true});
    }
  });
  procs.push(['Host', pid]);
  evidence.processes = procs;
  const ids = procs.map(([,p]) => p).join(',');
  const start = performance.now();
  const samples = [];
  for (;;) {
    const elapsed = (performance.now() - start) / 1000;
    const {stdout} = await execute('/bin/ps', ['-p',ids,'-o','pid=,pcpu=,rss=,time=']);
    const sample = {elapsed, values:stdout.trim().split('\n').map(row => row.trim().split(/\s+/)), loopback:evidence.loopback};
    samples.push(sample);
    if (process.env.LEVELER_ACCEPTANCE_OUTPUT) await appendFile(path.join(process.env.LEVELER_ACCEPTANCE_OUTPUT,'idle.ndjson'), JSON.stringify(sample)+'\n');
    assert.equal(sample.values.length, procs.length);
    if (elapsed >= duration) break;
    await delay(Math.min(30000, (duration-elapsed)*1000));
  }
  evidence.samples = samples;
  evidence.ipc = await app.evaluate(() => globalThis.idleIPC);
  evidence.activity = await page.evaluate(() => window.idleStats);
  evidence.elapsed = samples.at(-1).elapsed;
  assert.equal(evidence.loopback, 0);
  assert.equal(await page.locator('#bot-tasks').isVisible(), true);
  record('Idle observation completed with no model calls');
});
