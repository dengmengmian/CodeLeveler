#!/usr/bin/env node
/**
 * Standalone offline evidence verifier for DUX v1.1 acceptance results (F3).
 * Refuses false passes: checks required IDs, check statuses, candidate identity,
 * evidence file existence & SHA-256 hashes, renderer errors, and explicit facts.
 */
import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';

export const REQUIRED_CHECK_IDS = Object.freeze([
  'DUX-F5-TERMINAL-001',
  'DUX-F5-TERMINAL-002',
  'DUX-F4-SIDECHAT-001',
  'DUX-F4-SIDECHAT-002',
  'DUX-F7-TOOLS-001',
  'DUX-F8-RIGHTBAR-900',
  'DUX-F6-REPLAY-PERF',
]);

const VALID_STATUSES = new Set(['PASS', 'FAIL', 'NOT_RUN', 'BLOCKED', 'SKIPPED_WITH_REASON', 'INCONCLUSIVE']);

function sha256File(filePath) {
  return createHash('sha256').update(readFileSync(filePath)).digest('hex');
}

/**
 * Verify a candidate acceptance report offline.
 * @param {any} report
 * @param {{ expectedCommit?: string, expectedRuntimeSha256?: string, baseDir?: string, checkFiles?: boolean }} [options]
 * @returns {{ ok: boolean, errors: string[] }}
 */
export function verifyAcceptanceReport(report, options = {}) {
  const errors = [];
  if (!report || typeof report !== 'object' || Array.isArray(report)) {
    return { ok: false, errors: ['Report must be a non-null object'] };
  }
  if (report.mode !== 'ASSERT_CANDIDATE') {
    errors.push(`Invalid mode for candidate verification: ${String(report.mode)}`);
  }
  if (report.completed !== true) {
    errors.push('Acceptance run did not reach normal completion (interrupted or aborted)');
  }
  if (!Array.isArray(report.errors) || report.errors.length > 0) {
    errors.push(`Renderer/runtime page errors present: ${JSON.stringify(report.errors ?? 'missing')}`);
  }
  if (!report.candidate || typeof report.candidate !== 'object') {
    errors.push('Missing candidate identity object');
  } else {
    if (!report.candidate.commit) errors.push('Missing candidate.commit');
    if (!report.candidate.runtimeSha256) errors.push('Missing candidate.runtimeSha256');
    if (options.expectedCommit && report.candidate.commit !== options.expectedCommit) {
      errors.push(`Candidate commit mismatch: expected ${options.expectedCommit}, got ${report.candidate.commit}`);
    }
    if (options.expectedRuntimeSha256 && report.candidate.runtimeSha256 !== options.expectedRuntimeSha256) {
      errors.push(`Runtime SHA-256 mismatch: expected ${options.expectedRuntimeSha256}, got ${report.candidate.runtimeSha256}`);
    }
  }

  if (!Array.isArray(report.checks)) {
    return { ok: false, errors: [...errors, 'Missing checks array'] };
  }

  const byId = new Map();
  for (const check of report.checks) {
    if (!check || typeof check !== 'object' || !check.id) {
      errors.push('Malformed check entry without id');
      continue;
    }
    if (byId.has(check.id)) {
      errors.push(`Duplicate check id: ${check.id}`);
      continue;
    }
    byId.set(check.id, check);
    if (!VALID_STATUSES.has(check.status)) {
      errors.push(`Check ${check.id} has invalid status: ${String(check.status)}`);
    }
    if (check.required && check.status !== 'PASS') {
      errors.push(`Required check ${check.id} did not PASS (status=${check.status}, error=${check.error ?? 'none'})`);
    }
    // Deep semantic truth checks on structured actual payloads
    if (check.id === 'DUX-F5-TERMINAL-001' && check.status === 'PASS') {
      const a = check.actual ?? {};
      if (!a.buttonExists) errors.push('N01: terminal button missing');
      if (!a.clickOpenedTab) errors.push('N02: terminal button click did not open tab');
      if (!a.ptyRunning || !a.pid) errors.push('N03/N04: terminal missing live PTY or PID');
      if (!a.cwdMatchesWorkspace) errors.push('N05: shell working directory does not match target workspace');
      if (!a.fileSideEffectVerified) errors.push('Terminal real file side-effect not verified');
    }
    if (check.id === 'DUX-F4-SIDECHAT-001' && check.status === 'PASS') {
      const a = check.actual ?? {};
      if (!a.iframeFocused || !a.docActiveIsMsg) errors.push('N06: side question opened without composer focus');
      if (!a.typedIntoSideNotMain) errors.push('N07: typed input went to main composer instead of side composer');
      if (!a.mainDraftPreserved) errors.push('N08: main composer draft was cleared or modified');
    }
    if (check.id === 'DUX-F4-SIDECHAT-002' && check.status === 'PASS') {
      const a = check.actual ?? {};
      if (a.focusStolenAfterOverride !== false) errors.push('N09: focus was stolen back after user switched away');
    }
    if (check.id === 'DUX-F7-TOOLS-001' && check.status === 'PASS') {
      const a = check.actual ?? {};
      if (!a.failureVisibleInCollapsedGroup) errors.push('N10: tool failure hidden in collapsed summary');
      if (a.displayedFailureCount !== a.expectedFailureCount) {
        errors.push(`N11: wrong failure count displayed (${a.displayedFailureCount} vs ${a.expectedFailureCount})`);
      }
    }
    if (check.id === 'DUX-F8-RIGHTBAR-900' && check.status === 'PASS') {
      const a = check.actual ?? {};
      if (a.requestedWidth && a.actualWidth && a.actualWidth > a.requestedWidth + 2) {
        errors.push(`N13: declared window size mismatch (${a.actualWidth} vs ${a.requestedWidth})`);
      }
      if (a.rightbarOccluded === true || a.narrowOverflow900 === true) {
        errors.push('N14: rightbar content occluded or horizontal overflow at 900px');
      }
    }
    if (check.actual && typeof check.actual === 'object') {
      for (const [k, v] of Object.entries(check.actual)) {
        if (k.startsWith('must_') && v === false) {
          errors.push(`N17: required boolean actual.${k} is false in ${check.id}`);
        }
      }
    }
  }

  for (const reqId of REQUIRED_CHECK_IDS) {
    if (!byId.has(reqId)) {
      errors.push(`N16: required check missing: ${reqId}`);
    }
  }

  if (options.checkFiles !== false && Array.isArray(report.evidenceFiles)) {
    for (const item of report.evidenceFiles) {
      const fullPath = options.baseDir && !path.isAbsolute(item.path)
        ? path.resolve(options.baseDir, item.path)
        : item.path;
      if (!existsSync(fullPath)) {
        errors.push(`N20: evidence file missing: ${fullPath}`);
      } else if (item.sha256 && sha256File(fullPath) !== item.sha256) {
        errors.push(`N20: evidence file hash mismatch: ${fullPath}`);
      }
    }
  }

  return { ok: errors.length === 0, errors };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const file = process.argv[2];
  if (!file) {
    console.error('Usage: node scripts/dux-verify-evidence.mjs <report.json>');
    process.exit(2);
  }
  const report = JSON.parse(readFileSync(file, 'utf8'));
  const result = verifyAcceptanceReport(report, { baseDir: path.dirname(path.resolve(file)) });
  console.log(JSON.stringify(result, null, 2));
  if (!result.ok) process.exit(1);
}
