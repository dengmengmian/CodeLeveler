import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { createHash } from 'node:crypto';
import os from 'node:os';
import path from 'node:path';
import { verifyAcceptanceReport } from '../scripts/dux-verify-evidence.mjs';

function makeValidReport(evidencePath, evidenceSha) {
  return {
    mode: 'ASSERT_CANDIDATE',
    completed: true,
    errors: [],
    candidate: { commit: 'abc1234', runtimeSha256: 'deadbeef' },
    evidenceFiles: [{ path: evidencePath, sha256: evidenceSha }],
    checks: [
      {
        id: 'DUX-F5-TERMINAL-001',
        name: 'Interactive terminal real PTY & file side effect',
        required: true,
        status: 'PASS',
        actual: { buttonExists: true, clickOpenedTab: true, ptyRunning: true, pid: 12345, cwdMatchesWorkspace: true, fileSideEffectVerified: true },
      },
      { id: 'DUX-F5-TERMINAL-002', name: 'Reuse live terminal', required: true, status: 'PASS', actual: { reusedSamePid: true } },
      {
        id: 'DUX-F4-SIDECHAT-001',
        name: 'Side Question direct focus',
        required: true,
        status: 'PASS',
        actual: { iframeFocused: true, docActiveIsMsg: true, typedIntoSideNotMain: true, mainDraftPreserved: true },
      },
      { id: 'DUX-F4-SIDECHAT-002', name: 'No focus steal after override', required: true, status: 'PASS', actual: { focusStolenAfterOverride: false } },
      {
        id: 'DUX-F7-TOOLS-001',
        name: 'Collapsed failure visibility',
        required: true,
        status: 'PASS',
        actual: { failureVisibleInCollapsedGroup: true, displayedFailureCount: 3, expectedFailureCount: 3 },
      },
      {
        id: 'DUX-F8-RIGHTBAR-900',
        name: '900px rightbar layout',
        required: true,
        status: 'PASS',
        actual: { requestedWidth: 900, actualWidth: 900, rightbarOccluded: false, narrowOverflow900: false },
      },
      { id: 'DUX-F6-REPLAY-PERF', name: 'Replay performance', required: true, status: 'PASS', actual: { L_ms: 35, XL_ms: 110 } },
    ],
  };
}

test('F3 Negative Controls N01-N20: offline verifier reliably rejects all 20 false-pass conditions', () => {
  const tmp = mkdtempSync(path.join(os.tmpdir(), 'dux-neg-'));
  try {
    const pngPath = path.join(tmp, 'sample.png');
    writeFileSync(pngPath, 'real-evidence-bytes');
    const sha = createHash('sha256').update('real-evidence-bytes').digest('hex');

    // Control baseline: valid report passes
    const base = makeValidReport(pngPath, sha);
    assert.equal(verifyAcceptanceReport(base, { expectedCommit: 'abc1234', expectedRuntimeSha256: 'deadbeef' }).ok, true);

    const mutate = fn => {
      const clone = structuredClone(base);
      fn(clone);
      return verifyAcceptanceReport(clone, { expectedCommit: 'abc1234', expectedRuntimeSha256: 'deadbeef' });
    };
    const byId = (r, id) => r.checks.find(c => c.id === id);

    // N01: terminal button missing
    assert.equal(mutate(r => { byId(r, 'DUX-F5-TERMINAL-001').actual.buttonExists = false; }).ok, false, 'N01');
    // N02: terminal button click ineffective
    assert.equal(mutate(r => { byId(r, 'DUX-F5-TERMINAL-001').actual.clickOpenedTab = false; }).ok, false, 'N02');
    // N03: terminal tab without real PTY
    assert.equal(mutate(r => { byId(r, 'DUX-F5-TERMINAL-001').actual.ptyRunning = false; }).ok, false, 'N03');
    // N04: PTY shell exited (no live PID)
    assert.equal(mutate(r => { byId(r, 'DUX-F5-TERMINAL-001').actual.pid = null; }).ok, false, 'N04');
    // N05: wrong shell working directory
    assert.equal(mutate(r => { byId(r, 'DUX-F5-TERMINAL-001').actual.cwdMatchesWorkspace = false; }).ok, false, 'N05');
    // N06: side question opened without composer focus
    assert.equal(mutate(r => { byId(r, 'DUX-F4-SIDECHAT-001').actual.docActiveIsMsg = false; }).ok, false, 'N06');
    // N07: typed input went into main composer
    assert.equal(mutate(r => { byId(r, 'DUX-F4-SIDECHAT-001').actual.typedIntoSideNotMain = false; }).ok, false, 'N07');
    // N08: main draft cleared
    assert.equal(mutate(r => { byId(r, 'DUX-F4-SIDECHAT-001').actual.mainDraftPreserved = false; }).ok, false, 'N08');
    // N09: focus stolen after user override
    assert.equal(mutate(r => { byId(r, 'DUX-F4-SIDECHAT-002').actual.focusStolenAfterOverride = true; }).ok, false, 'N09');
    // N10: tool failure hidden in collapsed summary
    assert.equal(mutate(r => { byId(r, 'DUX-F7-TOOLS-001').actual.failureVisibleInCollapsedGroup = false; }).ok, false, 'N10');
    // N11: wrong failure count
    assert.equal(mutate(r => { byId(r, 'DUX-F7-TOOLS-001').actual.displayedFailureCount = 1; }).ok, false, 'N11');
    // N12: session switch stale data overwrite (required check FAIL)
    assert.equal(mutate(r => { byId(r, 'DUX-F6-REPLAY-PERF').status = 'FAIL'; }).ok, false, 'N12');
    // N13: window size mismatch
    assert.equal(mutate(r => { byId(r, 'DUX-F8-RIGHTBAR-900').actual.actualWidth = 1280; }).ok, false, 'N13');
    // N14: rightbar occluded
    assert.equal(mutate(r => { byId(r, 'DUX-F8-RIGHTBAR-900').actual.rightbarOccluded = true; }).ok, false, 'N14');
    // N15: uncaught renderer pageerror
    assert.equal(mutate(r => { r.errors.push('TypeError: boom'); }).ok, false, 'N15');
    // N16: required check missing
    assert.equal(mutate(r => { r.checks = r.checks.filter(c => c.id !== 'DUX-F5-TERMINAL-002'); }).ok, false, 'N16');
    // N17: required boolean check result is false
    assert.equal(mutate(r => { byId(r, 'DUX-F5-TERMINAL-002').actual.must_keep_pid = false; }).ok, false, 'N17');
    // N18: wrong candidate commit or runtime hash
    assert.equal(mutate(r => { r.candidate.commit = 'wrong-sha'; }).ok, false, 'N18a');
    assert.equal(mutate(r => { r.candidate.runtimeSha256 = 'wrong-bin'; }).ok, false, 'N18b');
    // N19: acceptance script interrupted before completion
    assert.equal(mutate(r => { r.completed = false; }).ok, false, 'N19');
    // N20: evidence file missing or hash mismatch
    assert.equal(mutate(r => { r.evidenceFiles[0].path = path.join(tmp, 'missing.png'); }).ok, false, 'N20a');
    assert.equal(mutate(r => { r.evidenceFiles[0].sha256 = '0'.repeat(64); }).ok, false, 'N20b');
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});
