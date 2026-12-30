// Activity icons share the prose edge. Labels follow the icons. Live analysis follows
// narration and execution and stays above the running line. Synthetic JSONL bridge; real Electron renderer.
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, chmod } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

import os from 'node:os';
const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT || path.join(root, '../../../test-output/desktop');
await mkdir(output, { recursive: true });
const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-desktop-thought-'));
const wrapper = path.join(temporary, 'bridge');
const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
await writeFile(wrapper, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(path.join(root, 'test/fixtures/thought-layout.cjs'))}\n`);
await chmod(wrapper, 0o700);

function measureConversationRows(scroller) {
  const viewport = scroller.getBoundingClientRect();
  const row = (labelSelector, glyphSelector) => {
    const label = scroller.querySelector(labelSelector).getBoundingClientRect();
    const glyph = scroller.querySelector(glyphSelector).getBoundingClientRect();
    return {
      labelLeft: label.left,
      glyphLeft: glyph.left, glyphRight: glyph.right,
      glyphVisible: glyph.left >= viewport.left && glyph.right <= viewport.right && glyph.width > 0,
    };
  };
  const proseLeft = selector => {
    const paragraph = scroller.querySelector(selector);
    const range = document.createRange();
    range.selectNodeContents(paragraph);
    return range.getClientRects()[0].left;
  };
  return {
    narrationLeft: proseLeft('.message.assistant.narration .markdown p'),
    answerLeft: proseLeft('.message.assistant.final .markdown p'),
    execution: row('.execution-label', '.execution-glyph svg'),
    analysis: row('.thought-live .thought-label', '.thought-live .running-dot'),
    running: row('.running-text', '.running-dot'),
  };
}

function assertConversationAlignment({ execution, analysis, running, narrationLeft, answerLeft }) {
  assert.deepEqual([analysis.labelLeft, running.labelLeft], [execution.labelLeft, execution.labelLeft], 'status labels start on different columns');
  assert.deepEqual({ narration: narrationLeft, answer: answerLeft }, { narration: execution.glyphLeft, answer: execution.glyphLeft }, 'assistant prose and status icons start on different columns');
  assert.deepEqual([analysis.glyphLeft, running.glyphLeft], [execution.glyphLeft, execution.glyphLeft], 'status glyphs are on different columns');
  assert.equal(execution.labelLeft - execution.glyphRight, 8);
  assert.ok(execution.glyphVisible && analysis.glyphVisible && running.glyphVisible, 'a status glyph is clipped by the conversation viewport');
}

let application;
let page;
const errors = [];
const evidence = { scope: 'test-only synthetic JSONL bridge; real Electron renderer', passed: false };
try {
  application = await electron.launch({
    args: [root, `--user-data-dir=${path.join(temporary, 'profile')}`],
    env: { ...process.env, LEVELER_BINARY: wrapper },
  });
  page = await application.firstWindow();
  page.setDefaultTimeout(15000);
  page.on('pageerror', error => errors.push(error.message));
  await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(1100, 900));
  await page.waitForFunction(() => document.querySelector('.session-row[data-session-id="thoughts"]'));
  await page.locator('.session-row[data-session-id="thoughts"]').click();
  await page.waitForFunction(() => document.querySelector('.thought-row.thought-live .thought-preview')?.textContent.includes('The user repeated'));
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const view = await page.evaluate(() => {
    const list = document.querySelector('#conversation');
    const markers = [...list.querySelectorAll('.thought-row, .message.assistant, .execution-group, .running-row')]
      .map(node => ({ cls: node.className, text: (node.textContent || '').trim().slice(0, 60) }));
    const children = [...list.children].map(node => node.className);
    const live = list.querySelector('.thought-row.thought-live');
    const narration = list.querySelector('.message.assistant.narration');
    const execution = list.querySelector('.execution-group');
    return {
      markers,
      executionLabel: execution?.querySelector('.execution-label')?.textContent ?? null,
      executionOpen: execution?.open ?? null,
      completedRows: list.querySelectorAll('.thought-row:not(.thought-live)').length,
      liveLabel: live?.querySelector('.thought-label')?.textContent ?? null,
      livePreview: live?.querySelector('.thought-preview')?.textContent ?? null,
      liveHasBody: !!live?.querySelector('.thought-body'),
      narrationText: narration?.textContent?.trim() ?? null,
      headings: [...list.querySelectorAll('.process-heading, .process-group')].length,
      last: children.at(-1) ?? null,
      beforeLast: children.at(-2) ?? null,
      runningText: list.querySelector('.running-row .running-text')?.textContent ?? null,
      runningBorder: getComputedStyle(list.querySelector('.running-row .running-divider')).height,
      stop: (() => {
        const button = document.querySelector('#stop');
        const glyph = button?.querySelector('.stop-glyph');
        if (!button || !glyph) return null;
        const style = getComputedStyle(glyph);
        return {
          hidden: button.hidden,
          width: parseFloat(style.width),
          height: parseFloat(style.height),
          radius: parseFloat(style.borderRadius),
          background: style.backgroundColor,
          svgChildren: button.querySelectorAll('svg').length,
        };
      })(),
    };
  });
  evidence.view = view;
  assert.equal(view.completedRows, 0, 'a settled Thought still occupies a conversation row');
  assert.equal(view.headings, 0, 'the removed work-steps wrapper is still rendered');
  assert.match(view.narrationText ?? '', /好，我把运营端 MCP 验证固化成回归用例/, 'interim narration is not painted as prose');
  assert.equal(view.liveLabel, '正在分析请求');
  assert.match(view.livePreview, /The user repeated the same question/, 'live analysis does not show the latest reasoning line');
  assert.equal(view.liveHasBody, false, 'live analysis renders its full body');
  assert.match(view.executionLabel ?? '', /已读取文件.*执行了命令/, 'the mixed execution group is missing');
  assert.equal(view.executionOpen, false, 'the mixed execution group opens by default');
  const scroller = page.locator('#conversation-scroll');
  const thought = scroller.locator('.thought-live');
  const elapsed = thought.locator('.thought-elapsed');
  evidence.wideLayout = await scroller.evaluate(measureConversationRows);
  assertConversationAlignment(evidence.wideLayout);
  assert.match(view.runningText ?? '', /git fetch --all --prune/, 'the running line does not name the command that is executing');
  assert.equal(await elapsed.isVisible(), false, 'the analysis clock duplicates the concrete command clock');
  assert.notEqual(view.runningBorder, '0px', 'the running line has no divider above it');
  assert.ok(view.stop && !view.stop.hidden, 'the running turn exposes no stop control');
  assert.ok(view.stop.width >= 8 && view.stop.height >= 8, `the stop glyph is too small: ${JSON.stringify(view.stop)}`);
  assert.ok(view.stop.radius > 0, 'the stop glyph is not a rounded block');
  assert.equal(view.stop.svgChildren, 0, 'the stop control still draws an outlined icon');
  const order = view.markers.map(marker => marker.cls);
  const answerAt = order.findIndex(cls => cls.includes('message assistant final'));
  const narrationAt = order.findIndex(cls => cls.includes('message assistant narration'));
  const executionAt = order.findIndex(cls => cls.includes('execution-group'));
  const liveAt = order.findIndex(cls => cls.includes('thought-live'));
  const runningAt = order.findIndex(cls => cls.includes('running-row'));
  assert.ok(answerAt >= 0 && answerAt < narrationAt, `the prior final answer does not precede narration: ${JSON.stringify(order)}`);
  assert.ok(narrationAt < executionAt && executionAt < liveAt, `execution does not sit between narration and live analysis: ${JSON.stringify(order)}`);
  assert.equal(runningAt, order.length - 1, `the running line is not last: ${JSON.stringify(order)}`);
  assert.equal(liveAt, runningAt - 1, `live analysis is not directly above the running line: ${JSON.stringify(order)}`);
  assert.equal(view.last, 'running-row');
  assert.ok(view.beforeLast.includes('thought-live'), `live analysis is not directly above the running line in the child list: ${JSON.stringify(view)}`);
  await page.mouse.move(0, 0);
  await scroller.screenshot({ path: path.join(output, 'analysis-order.png') });
  await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(520, 900));
  await page.waitForFunction(() => window.innerWidth <= 520);
  evidence.narrowLayout = await scroller.evaluate(measureConversationRows);
  assertConversationAlignment(evidence.narrowLayout);
  const narrow = await page.locator('.thought-live .thought-preview').evaluate(preview => ({
    clientWidth: preview.clientWidth,
    scrollWidth: preview.scrollWidth,
    textOverflow: getComputedStyle(preview).textOverflow,
  }));
  evidence.narrow = narrow;
  assert.ok(narrow.clientWidth > 0 && narrow.scrollWidth > narrow.clientWidth, 'the narrow layout does not exercise analysis preview overflow');
  assert.equal(narrow.textOverflow, 'ellipsis');
  await scroller.screenshot({ path: path.join(output, 'analysis-order-narrow.png') });
  await application.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setSize(1100, 900));
  await page.locator('.session-row[data-session-id="analysis-only"]').click();
  await page.waitForFunction(() => document.querySelector('.thought-live .thought-preview')?.textContent === 'Analysis without another activity.');
  assert.equal(await scroller.locator('.running-row').count(), 0, 'analysis-only activity repeats itself in the generic running line');
  assert.equal(await thought.locator('.running-dot:visible').count(), 1, 'live analysis must use one visible processing mark');
  assert.equal(await thought.locator('svg').count(), 0, 'live analysis still displays the sparkle');
  const indicators = await thought.evaluate(row => ({
    barAnimation: getComputedStyle(row.querySelector('.running-dot'), '::before').animationName,
    labelDot: getComputedStyle(row.querySelector('.thought-label'), '::after').content,
    previewSeparator: getComputedStyle(row.querySelector('.thought-preview'), '::before').content,
  }));
  assert.notEqual(indicators.barAnimation, 'none', 'the processing mark has no animation');
  assert.equal(indicators.labelDot, 'none', 'the label adds a dot next to the preview separator');
  assert.equal(indicators.previewSeparator, '""', 'the preview lacks its separator');
  await elapsed.waitFor({ state: 'visible' });
  const waitForElapsed = async previous => {
    const tick = await page.waitForFunction(last => {
      const text = document.querySelector('.thought-live .thought-elapsed')?.textContent;
      const seconds = Number(text?.match(/用时\s+(\d+)s/)?.[1]);
      return seconds > last && seconds;
    }, previous);
    return tick.jsonValue();
  };
  const firstTick = await waitForElapsed(0);
  const secondTick = await waitForElapsed(firstTick);
  evidence.analysisOnly = { indicators, firstTick, secondTick };
  await page.mouse.move(0, 0);
  await scroller.screenshot({ path: path.join(output, 'analysis-only.png') });

  await page.locator('.session-row[data-session-id="analysis-finished"]').click();
  await scroller.getByText('Analysis finished; response is streaming.').waitFor();
  assert.equal(await thought.count(), 0, 'completed analysis still occupies the live row');
  const runningRow = scroller.locator('.running-row');
  const running = runningRow.locator('.running-text');
  assert.match(await running.textContent(), /正在处理/, 'the processing fallback is missing after analysis completes');
  const fallbackMark = runningRow.locator('.running-dot:visible');
  assert.equal(await fallbackMark.count(), 1, 'the processing fallback does not use the shared mark');
  assert.equal(await fallbackMark.evaluate(mark => getComputedStyle(mark, '::before').animationName), indicators.barAnimation, 'analysis and fallback animate their mark differently');
  assert.equal(await runningRow.locator('svg').count(), 0, 'the fallback displays a sparkle');

  await page.locator('.session-row[data-session-id="analysis-retry"]').click();
  const retry = running.filter({ hasText: '正在重试模型请求（2/3）' });
  await retry.waitFor();
  assert.equal(await thought.isVisible(), true, 'the retry indicator is not exercised beside live analysis');
  evidence.analysisRetryText = await retry.textContent();
  assert.deepEqual(errors, []);
  evidence.passed = true;
  await writeFile(path.join(output, 'thought-layout-evidence.json'), JSON.stringify(evidence, null, 2) + '\n');
  console.log(JSON.stringify(evidence, null, 2));
} catch (error) {
  evidence.error = error.message;
  if (page && !page.isClosed()) await page.screenshot({ path: path.join(output, 'thought-layout-failure.png') }).catch(() => {});
  await writeFile(path.join(output, 'thought-layout-evidence.json'), JSON.stringify({ ...evidence, page_errors: errors }, null, 2) + '\n');
  throw error;
} finally {
  if (application) await application.evaluate(({ app }) => app.exit(0)).catch(() => {});
}
