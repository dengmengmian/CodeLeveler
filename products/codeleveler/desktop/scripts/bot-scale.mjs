// Non-executing, synthetic load only. All writes are confined to the fixture
// profile. Never open a user database, dispatch a Worker or call a provider.
import { DatabaseSync } from 'node:sqlite';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import path from 'node:path';
import { realpath } from 'node:fs/promises';
import { botJourney } from './bot-ux-fixture.mjs';

await botJourney('scale', () => { throw new Error('Unexpected inference'); }, async fixture => {
  const { page, app, workspace, home, evidence, record, choose, query, screenshot, resize, execute, binary } = fixture;
  await resize(1024, 768);
  const resident = () => app.evaluate(({app}) => app.getAppMetrics().map(m => [m.type, m.memory.workingSetSize]));
  evidence.initial = await resident();
  await choose();
  await page.evaluate(async id => {
    const folder = await window.desktop.chooseFolder();
    await window.desktop.createTask(folder.id, id);
  }, randomUUID());
  await page.locator('#bot-add').waitFor();
  const bots = [];
  for (let i = 0; i < 20; i++) {
    const {bot} = await query({type:'create', request_id:randomUUID(), create:{name:'Desk ' + (100+i), workspace}});
    assert.ok(bot.accessible_here);
    bots.push(bot);
  }
  for (let i = 0; i < 5; i++) {
    const group = await query({type:'group_create', name:'Team ' + i, request_id:randomUUID(),members:bots.slice(i,i+2).map(b=>b.id)});
    assert.ok(group.group);
  }
  const index = await page.evaluate(() => window.desktop.listTasks());
  assert.equal(index.tasks.length, 1);
  const dbInProfile = async file => {
    const resolved = await realpath(file);
    assert.ok(resolved.startsWith(home + path.sep));
    return new DatabaseSync(resolved);
  };
  const sessions = await dbInProfile(index.tasks[0].source_id);
  try {
    const cols = sessions.prepare('PRAGMA table_info(sessions)').all().map(c => c.name);
    assert.ok(cols.every(c => /^[a-z_]+$/.test(c)));
    const copy = sessions.prepare('INSERT INTO sessions SELECT ' + cols.map(c => ['id','title'].includes(c) ? '?' : c).join(',') + ' FROM sessions WHERE id=?');
    sessions.exec('BEGIN');
    for (let i=0; i<100; ++i) copy.run(randomUUID(), 'Ordinary fixture ' + i, index.tasks[0].id);
    sessions.exec('COMMIT');
  } finally { sessions.close(); }
  const db = await dbInProfile(path.join(home, 'bots', 'bots.db'));
  const date = new Date().toISOString();
  try {
    db.exec('PRAGMA busy_timeout=5000; BEGIN IMMEDIATE');
    const task = db.prepare(`INSERT INTO bot_tasks(id,bot_id,title,description,acceptance_json,state,version,created_by,created_at,updated_at,workspace,workspace_kind)
      VALUES(?,?,?,'Load test','[]','planned',1,'user',?,?,?,'project')`);
    const worker = db.prepare(`INSERT INTO bot_workers(id,bot_id,task_id,title,brief,session_request_id,workspace_kind,workspace_path,workspace_state,
      permission_mode,config_snapshot_json,state,version,attempt,created_by,created_at,updated_at)
      VALUES(?,?,?,?,'Load test',?,'shared',?,'ready','request_approval',?,?,1,1,'user',?,?)`);
    const attempt = db.prepare('INSERT INTO bot_worker_attempts(attempt_id,worker_id,attempt,request_id,state,settled_at) VALUES(?,?,1,?,?,?)');
    for (let i=0; i<200; ++i) {
      const b = bots[i % bots.length];
      const tid = 'btask_' + randomUUID();
      task.run(tid, b.id, 'Synthetic queue ' + i, date, date, workspace);
      for (let j=i; j<500; j+=200) {
        const wid = 'bworker_' + randomUUID();
        const state = j < 3 ? 'interrupted' : 'cancelled';
        worker.run(wid, b.id, tid, 'Processing ' + j, randomUUID(), workspace, JSON.stringify(b.config), state, date, date);
        attempt.run(wid+'-a1', wid, randomUUID(), state, date);
      }
    }
    db.exec('COMMIT');
    evidence.attempts = db.prepare('SELECT count(*) AS n FROM bot_worker_attempts').get().n;
  } finally { db.close(); }
  const lists = [];
  for (const b of bots) {
    const result = await query({type:'task_list',bot_ref:b.id,include_closed:true});
    assert.equal(result.type, 'tasks', result.message);
    lists.push(...result.tasks);
  }
  assert.equal((await query({type:'group_list'})).groups.length, 5);
  assert.equal(evidence.attempts, 500);
  assert.equal(lists.length, 200);
  assert.equal(lists.flatMap(t => t.workers).length, 500);
  record('20 Bots, 5 teams, 101 ordinary sessions, 200 tasks and 500 synthetic terminal Workers');
  await page.locator('#bot-shortcuts .bot-quick').first().click();
  await page.locator('#bot-tasks').waitFor();
  assert.equal((await page.evaluate(() => window.desktop.listTasks())).tasks.length, 102);
  const list = page.locator('#workspace-list');
  assert.ok((await list.boundingBox()).height > 100);
  await list.evaluate(el => { el.scrollTop = el.scrollHeight; });
  await screenshot('sidebar');
  await page.locator('#nav-bots').click();
  const directory = page.locator('#bot-directory .bot-sheet-list');
  await directory.locator('.bot-quick').last().scrollIntoViewIfNeeded();
  assert.equal(await directory.locator('.bot-quick').count(),25);
  await page.keyboard.press('Escape');
  await page.locator('#message').fill('Original unsent draft');
  await page.locator('#session-search').click();
  const search = page.locator('.sidebar-search-input');
  const start = performance.now();
  await search.fill('Synthetic queue 199');
  await list.locator('.bot-search-result').filter({hasText:'Synthetic queue 199'}).click();
  await page.locator('.bot-task-detail').filter({hasText:'Synthetic queue 199'}).waitFor();
  evidence.searchAndDetailMs = performance.now() - start;
  await screenshot('detail');
  await search.press('Escape');
  const t = performance.now();
  await page.locator('#message').pressSequentially(' + typed');
  evidence.inputMs = performance.now() - t;
  const before = await page.locator('#message').inputValue();
  await execute(binary, ['--repo',workspace,'bot','pause',bots.at(-1).id,'--json']);
  await page.locator('#bot-shortcuts').getByText('已暂停').waitFor();
  assert.equal(await page.locator('#message').inputValue(),before);
  await page.locator('#nav-needs').click();
  await page.locator('.bot-need-row').first().waitFor();
  assert.equal(await page.locator('.bot-need-row').count(), 3);
  assert.equal(await page.locator('#nav-needs').getAttribute('data-count'), '3');
  await screenshot('attention');
  // A paused owner may have tasks without having a Home session. Inspection
  // must not start one or resume the Bot.
  await execute(binary, ['--repo',workspace,'bot','pause',bots[0].id,'--json']);
  await page.locator('#nav-bots').click();
  await page.locator('#bot-directory [data-entry-id="' + bots[0].id + '"]').filter({hasText:'已暂停'}).waitFor();
  await page.keyboard.press('Escape');
  const priorSessions = (await page.evaluate(() => window.desktop.listTasks())).tasks.length;
  await page.locator('.bot-need-row').filter({hasText:'Processing 0'}).locator('button').click();
  await page.locator('.bot-worker-detail').filter({hasText:'Processing 0'}).waitFor({timeout:4000});
  assert.equal((await query({type:'get',bot_ref:bots[0].id})).bot.lifecycle, 'paused');
  assert.equal((await page.evaluate(() => window.desktop.listTasks())).tasks.length, priorSessions);
  record('Interrupted Worker inspection did not resume the paused owner');
  evidence.final = await resident();
  assert.equal(evidence.loopback,0);
  record('Scrolled directory and project tree, searched and opened a task, typed through CLI update, inspected three interrupted Workers');
});
