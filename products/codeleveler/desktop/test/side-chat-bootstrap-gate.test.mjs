// Regression: the side-chat iframe must not expose an actionable composer
// until its bootstrap session has been opened and bound to `current`.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const renderer = readFileSync(new URL('../src/renderer.mjs', import.meta.url), 'utf8');
const source = name => renderer.match(new RegExp(`function ${name}\\([^)]*\\) \\{[\\s\\S]*?\\n\\}`))?.[0] ?? '';
const asyncSource = name => renderer.match(new RegExp(`async function ${name}\\([^)]*\\) \\{[\\s\\S]*?\\n\\}`))?.[0] ?? '';

test('side chat starts with its composer gated until bootstrap binds current', () => {
  assert.match(renderer, /let sideReady\s*=\s*!sideMode\s*;/, 'side chat starts not ready without touching main mode');
  const fn = source('controls');
  assert.ok(fn, 'controls exists');
  assert.match(fn, /sideMode\s*&&\s*!sideReady/, 'controls derives the side bootstrap gate');
  assert.match(fn, /composer-seat/);
  assert.match(fn, /\.hidden\s*=\s*sideGated/);
  assert.match(fn, /\.inert\s*=\s*sideGated/);
  assert.match(fn, /const frozen\s*=\s*sideGated\s*\|\|/, 'gate joins existing frozen state');
  assert.match(fn, /\$\('message'\)\.disabled\s*=\s*sideGated\s*\|\|/);
  assert.match(fn, /\$\('send'\)\.disabled\s*=\s*sideGated\s*\|\|/);
});

test('side chat rejects submit and draft writes before bootstrap is ready', () => {
  const submit = asyncSource('submitComposer');
  assert.ok(submit, 'submitComposer exists');
  const gate = submit.indexOf('sideMode && !sideReady');
  assert.ok(gate >= 0, 'submit checks side bootstrap state');
  assert.ok(gate < submit.indexOf('ensureProviderState'), 'gate precedes provider/new-session work');
  assert.ok(gate < submit.indexOf('createTask'), 'gate precedes main session creation');
  assert.match(source('syncComposerDraft'), /sideMode\s*&&\s*!sideReady/);
  assert.match(source('stashDraft'), /sideMode\s*&&\s*!sideReady/);
  assert.match(source('saveDrafts'), /sideMode\s*&&\s*!sideReady/);
});

test('side chat becomes ready only after openTask resolves and current matches bootstrap', () => {
  const start = asyncSource('startSideChat');
  assert.ok(start, 'startSideChat exists');
  const open = start.indexOf('await openTask(');
  const validate = start.indexOf("current?.session?.id !== session.id");
  const ready = start.indexOf('sideReady = true');
  assert.ok(open >= 0, 'startSideChat awaits openTask');
  assert.ok(validate > open, 'validates current after openTask resolves');
  assert.ok(ready > validate, 'marks ready only after current validation');
  assert.match(start.slice(validate, ready), /currentSource !== source_id/);
  assert.ok(start.indexOf('controls();') >= 0, 'boot controls hide the composer before the first await');
  assert.ok(start.indexOf('controls();') < start.indexOf('await api.sideBootstrap'), 'composer is hidden before bootstrap await');
  const failure = start.slice(start.indexOf('catch (error)'));
  assert.match(failure, /sideReady = false/);
  assert.match(failure, /controls\(\)/);
  assert.match(failure, /showError\(/, 'bootstrap failure shows a visible error');
});
