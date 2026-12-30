// Desktop summary / background-task integration contract.
//
// The header keeps one summary entry, the summary routes to existing right
// workspace surfaces, background tasks become a right workspace tab, and the
// summary dock adapts to the real width left by the sidebar and workspace.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { functionSource, moduleDepsFor, rendererSource as renderer } from './renderer-source.mjs';

const css = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');
const source = name => functionSource(name) ?? '';

test('the header exposes no standalone collaboration or background-task entry or duplicate popovers', () => {
  assert.doesNotMatch(renderer, /headerSubagentButton|headerJobsButton|headerCountButton/);
  assert.doesNotMatch(renderer, /openSubagentPopover|openJobsPopover|jobsPopoverState/);
  assert.doesNotMatch(renderer, /header-count-action/);
});

test('the single summary entry carries real running and error state', () => {
  assert.match(renderer, /import\s*\{[^}]*summaryIndicator[^}]*\}\s*from\s*'\.\/summary\.mjs'/);
  assert.match(renderer, /summary-state-dot/);
  const update = source('updateSummaryButtons');
  assert.ok(update, 'updateSummaryButtons exists');
  assert.match(update, /summaryIndicator|currentSummaryIndicator/);
  assert.match(update, /dataset\.state/);
  assert.match(update, /aria-label/);
});

test('summary navigation routes to existing collaboration, plan, changes and background details', () => {
  const render = source('renderSummary');
  assert.ok(render, 'renderSummary exists');
  const mode = source('nextSummaryMode');
  assert.ok(mode, 'nextSummaryMode exists');
  assert.match(mode, /summaryPresentation\(\{[\s\S]*availableWidth/);
  assert.match(render, /openRightbarTab\('subagent'\)/);
  assert.match(render, /openRightbarTab\('background'/);
  assert.match(render, /openRightbarTab\('plan'\)/);
  assert.match(render, /openRightbarTab\('changes'/);
  assert.match(render, /openAgentDrilldown/);
  assert.match(render, /item\.kind === 'aggregate'/);
  assert.match(render, /summaryAggregateOpen/);
});

test('summary section fold arrows are independent from title navigation', () => {
  const render = source('renderSummary');
  assert.match(render, /el\('button',\s*'summary-section-toggle'/);
  assert.match(render, /el\('button',\s*'summary-section-link'/);
  assert.match(render, /summary-section-toggle[\s\S]*summary-section-link/);
});

test('background tasks are a first-class right workspace tab with filter, detail and session state', () => {
  const rightbarDeps = moduleDepsFor('createRightbarModule');
  assert.ok(rightbarDeps?.includes('backgroundTasksView') && rightbarDeps.includes('sideMode'),
    'entry must inject background view and side mode into the rightbar module');
  assert.match(renderer, /background:\s*'后台任务'/);
  assert.match(renderer, /TAB_ICON[\s\S]*background:/);
  assert.match(renderer, /if \(tab\.kind === 'background'\) return deps\.backgroundTasksView\(tab\)/);
  assert.match(renderer, /function backgroundTasksView/);
  assert.match(renderer, /function renderBackgroundTasksInto/);
  assert.match(renderer, /BACKGROUND_FILTERS/);
  assert.match(renderer, /selectBackgroundTasks/);
  assert.match(renderer, /tab\.taskId/);
  assert.match(renderer, /tab\.filter/);
  assert.match(renderer, /jobsArmed/);
  assert.match(renderer, /clearedJobsBySession|clearedJobsFor/);
  assert.match(renderer, /updateBackgroundOutput|background_task_output/);
});

test('summary width adapts to real sidebar and rightbar width with temporary float semantics', () => {
  assert.match(renderer, /function summaryAvailableWidth\(\)/);
  assert.match(renderer, /function closeTemporarySummary/);
  assert.match(renderer, /temporaryOpen:\s*summaryTemporary/);
  assert.match(renderer, /previousMode:\s*summaryMode\s*,/);
  assert.doesNotMatch(renderer, /summaryLastDock/, 'hysteresis must follow the live summary mode, not a sticky latch');
  assert.match(renderer, /sideMode/);
  const render = source('renderSummary');
  const mode = source('nextSummaryMode');
  assert.ok(mode, 'nextSummaryMode exists');
  assert.match(render, /summaryMode\s*=/);
  assert.match(mode, /summaryTemporary/);
  assert.match(renderer, /document\.addEventListener\('pointerdown'[\s\S]*closeTemporarySummary/);
  assert.match(renderer, /summaryMode === 'float'/);
  assert.match(renderer, /summaryOpen = false/);
  assert.match(css, /\.summary-state-dot/);
  assert.match(css, /body\.rightbar-open[^{]*\.summary-panel\.summary-float/);
  assert.match(css, /\.background-tasks-view/);
});
