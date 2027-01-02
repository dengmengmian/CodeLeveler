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

test('one content view owns navigation, plan steps and disclosure without a floating plan or second timer', () => {
  const view = readFileSync(new URL('../src/summary-view.mjs', import.meta.url), 'utf8');
  const html = readFileSync(new URL('../src/index.html', import.meta.url), 'utf8');
  assert.match(source('renderSummary'), /summaryView.render\(panel, sections\)/);
  assert.match(view, /openRightbarTab\('subagent'\)/);
  assert.match(view, /openRightbarTab\('background'/);
  assert.match(view, /openRightbarTab\('changes', \{ source: 'confirmed'/);
  assert.match(view, /openAgentDrilldown/);
  assert.match(view, /openPreviewForPath/);
  assert.match(view, /planStepLabel/);
  assert.match(view, /aria-expanded/);
  assert.doesNotMatch(html + renderer + css, /conversation-plan|installConversationPlan|renderConversationPlan/);
  assert.doesNotMatch(view, /setInterval|onEvent\(/);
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

test('summary follows available sidebar width and keeps the same anchored popover while workspace is open', () => {
  const mode = source('nextSummaryMode');
  assert.match(mode, /availableWidth/);
  assert.match(mode, /workspaceOpen: rightbarOpen/);
  assert.match(mode, /temporaryOpen:\s*summaryTemporary/);
  assert.match(mode, /previousMode:\s*summaryMode/);
  assert.match(renderer, /document\.addEventListener\('pointerdown'[\s\S]*closeTemporarySummary/);
  assert.match(css, /\.summary-state-dot/);
  assert.match(css, /position-anchor:\s*--summary-anchor/);
  assert.match(css, /\.background-tasks-view/);
});
