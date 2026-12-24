// Reproducible browser verification for the MindSpace UI V1.2 v0.3 prototype.
// Runs offline against file:// with system Chrome via Playwright.
const { chromium } = await import(process.env.PLAYWRIGHT_PATH || 'playwright');
import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const DESIGN = path.resolve(HERE, '..');
const OUT = process.env.VERIFY_OUTPUT || path.resolve(HERE, '../../../dev/mindspace-ui-v1-2-design/evidence/prototype');
const URL = `file://${DESIGN}/prototype/index.html`;
await mkdir(OUT, { recursive: true });
const browser = await chromium.launch({ channel: 'chrome', headless: true });
const result = { scope: 'MindSpace UI V1.2 v0.3 interactive prototype (offline Chrome, isolated browser contexts)', passed: false, checks: [], errors: [], screenshots: [] };
const errors = [];
function record(name, passed, detail = null) {
  result.checks.push({ name, passed: Boolean(passed), detail });
  if (!passed) console.error(`FAIL ${name}`, detail ?? '');
}
async function fresh(theme = 'light', width = 1280, height = 800, permissions = []) {
  const ctx = await browser.newContext({ viewport: { width, height }, permissions });
  const page = await ctx.newPage();
  page.on('pageerror', e => errors.push(`${theme}/${width}: ${e.stack || e.message}`));
  page.on('console', m => { if (m.type() === 'error') errors.push(`${theme}/${width} console: ${m.text()}`); });
  await page.goto(URL, { waitUntil: 'load' });
  await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
  if (theme === 'dark') { await page.click('#theme-toggle'); await page.waitForTimeout(160); }
  return { ctx, page };
}
const snap = page => page.evaluate(() => window.__MS_PROTO__.getSnapshot());
const docOf = page => page.evaluate(() => window.__MS_PROTO__.getSnapshot().doc);
async function waitSaved(page) {
  await page.waitForFunction(() => window.__MS_PROTO__.getSnapshot().dirty === false, null, { timeout: 6000 });
}
async function group(name, fn) {
  try { await fn(); }
  catch (error) { record(name, false, String(error.stack || error)); }
}

let shared;
await group('prototype_initial_edit_mode', async () => {
  shared = await fresh('light', 1280, 800, ['clipboard-read', 'clipboard-write']);
  const { page } = shared;
  const s = await snap(page);
  record('initial_open_directly_editable', s.mode === 'edit' && (await page.locator('.inline-title-input').isVisible()), { mode: s.mode });
  record('same_markdown_document_title', (await page.locator('.inline-title-input').inputValue()) === '复杂 Markdown 与知识工作流', null);
  const editText = await page.locator('.cm-content').innerText();
  record('edit_hides_frontmatter_and_h1', !editText.includes('mkp_version') && !editText.includes('# 复杂 Markdown 与知识工作流'), { sample: editText.slice(0, 60) });
  record('live_preview_styles_markdown', (await page.locator('.cm-lp-strong').count()) > 0 && (await page.locator('.cm-lp-wikilink').count()) > 0 && (await page.locator('.cm-lp-h2').count()) > 0, null);
  record('single_editor_surface', (await page.locator('.cm-editor').count()) === 1, null);
  await page.evaluate(() => { window.__editorNode = document.querySelector('.cm-editor'); });
});

await group('commonmark_gfm_reading', async () => {
  const { page } = shared;
  await page.click('.mode-switch button[data-mode="read"]');
  await page.waitForTimeout(350);
  const info = await page.evaluate(() => {
    const r = document.querySelector('#note-reader');
    const tables = [...r.querySelectorAll('.md-table-scroll')].map(el => ({ cw: el.clientWidth, sw: el.scrollWidth }));
    return {
      h2: r.querySelectorAll('h2').length, h3: r.querySelectorAll('h3').length, h4: r.querySelectorAll('h4').length,
      h5: r.querySelectorAll('h5').length, h6: r.querySelectorAll('h6').length, h1: r.querySelectorAll('h1').length,
      li: r.querySelectorAll('li').length, tasks: r.querySelectorAll('.md-task-checkbox').length,
      checked: [...r.querySelectorAll('.md-task-checkbox')].map(x => x.checked),
      tables, codeBlocks: r.querySelectorAll('.md-code-block').length,
      highlighted: r.querySelectorAll('.hljs-keyword').length, copyButtons: r.querySelectorAll('.md-copy-btn').length,
      inlineCode: r.querySelectorAll('code.md-inline-code').length, strong: r.querySelectorAll('strong').length,
      em: r.querySelectorAll('em').length, del: r.querySelectorAll('del').length,
      blockquote: r.querySelectorAll('blockquote').length, hr: r.querySelectorAll('hr').length,
      wikilinks: r.querySelectorAll('.md-wikilink').length, missingLinks: r.querySelectorAll('.md-missing-link').length,
      externalLinks: [...r.querySelectorAll('a.md-external-link')].map(a => ({ href: a.getAttribute('href'), target: a.getAttribute('target'), rel: a.getAttribute('rel') })),
      scripts: r.querySelectorAll('script').length,
      frontmatterLeak: r.textContent.includes('mkp_version'),
      images: [...r.querySelectorAll('img.md-image')].map(img => ({ src: img.getAttribute('src'), complete: img.complete, nw: img.naturalWidth })),
      missingImages: r.querySelectorAll('.md-image-missing').length,
      bodyOverflow: document.body.scrollWidth - innerWidth,
    };
  });
  await page.locator('.md-image').scrollIntoViewIfNeeded();
  await page.waitForTimeout(450);
  const imageLoaded = await page.evaluate(() => { const i = document.querySelector('.md-image'); return { complete: i.complete, nw: i.naturalWidth, nh: i.naturalHeight, w: i.getBoundingClientRect().width, h: i.getBoundingClientRect().height }; });
  record('gfm_headings_h2_h6', info.h2 >= 6 && info.h3 >= 3 && info.h4 >= 1 && info.h5 >= 1 && info.h6 >= 1 && info.h1 === 0, { h2: info.h2, h3: info.h3, h4: info.h4, h5: info.h5, h6: info.h6 });
  record('gfm_inline_styles', info.strong > 0 && info.em > 0 && info.del > 0 && info.inlineCode > 0, info);
  record('gfm_nested_lists_and_tasks', info.li >= 20 && info.tasks === 3 && JSON.stringify(info.checked) === JSON.stringify([true, false, true]), { li: info.li, tasks: info.tasks, checked: info.checked });
  record('gfm_tables_with_internal_scroll', info.tables.length === 2 && info.tables[1].sw > info.tables[1].cw && info.tables[0].sw === info.tables[0].cw, info.tables);
  record('code_blocks_highlight_and_copy', info.codeBlocks === 3 && info.highlighted > 5 && info.copyButtons === 3, { codeBlocks: info.codeBlocks, highlighted: info.highlighted, copyButtons: info.copyButtons });
  record('blockquote_and_hr', info.blockquote >= 2 && info.hr >= 1, { blockquote: info.blockquote, hr: info.hr });
  record('wikilink_and_missing_link_visible', info.wikilinks >= 7 && info.missingLinks === 1, { wikilinks: info.wikilinks, missingLinks: info.missingLinks });
  record('external_link_is_safe', info.externalLinks.length === 1 && info.externalLinks[0].href.startsWith('https://') && info.externalLinks[0].target === '_blank' && /noopener/.test(info.externalLinks[0].rel), info.externalLinks);
  record('untrusted_html_not_executed', info.scripts === 0, { scripts: info.scripts });
  record('reading_frontmatter_not_leaked', info.frontmatterLeak === false, null);
  record('image_loaded_with_ratio_and_missing_placeholder', imageLoaded.complete && imageLoaded.nw === 1200 && imageLoaded.nh === 680 && Math.abs(imageLoaded.w / imageLoaded.h - 1200 / 680) < 0.02 && info.missingImages === 1, { imageLoaded, missingImages: info.missingImages });
  record('reading_no_page_horizontal_overflow', info.bodyOverflow === 0, { bodyOverflow: info.bodyOverflow });

  // code copy
  const copyBtn = page.locator('.md-copy-btn').first();
  await copyBtn.scrollIntoViewIfNeeded();
  await copyBtn.click();
  await page.waitForTimeout(160);
  const clip = await page.evaluate(() => navigator.clipboard.readText());
  record('code_copy_clipboard', clip.includes('use std::path::PathBuf;') && (await copyBtn.innerText()) === '已复制', (await copyBtn.innerText()));

  // lightbox
  await page.locator('.md-image').scrollIntoViewIfNeeded();
  await page.locator('.md-image').click();
  await page.waitForTimeout(150);
  record('image_lightbox_open_close', await page.locator('.lightbox-image').isVisible() && (await page.locator('.lightbox-image').getAttribute('src')) === 'assets/knowledge-flow.png', null);
  await page.keyboard.press('Escape');
  await page.waitForTimeout(150);
  record('image_lightbox_escape', (await page.locator('.lightbox').count()) === 0, null);

  // find
  await page.keyboard.press('Meta+f');
  await page.waitForTimeout(150);
  await page.locator('#find-input').fill('Wikilink');
  await page.waitForTimeout(220);
  const findState = await page.evaluate(() => ({ count: document.querySelector('#find-count').textContent, all: CSS.highlights.get('ms-find')?.size || 0, cur: CSS.highlights.get('ms-find-current')?.size || 0 }));
  await page.locator('#find-next').click();
  const nextCount = await page.locator('#find-count').innerText();
  await page.keyboard.press('Escape');
  record('document_find_highlights_and_navigation', findState.count === '1/3' && findState.all === 3 && findState.cur === 1 && nextCount === '2/3', { findState, nextCount });
  await page.waitForTimeout(100);
  record('document_find_close_clears', await page.evaluate(() => document.querySelector('#find-bar').hidden && !CSS.highlights.get('ms-find') && !CSS.highlights.get('ms-find-current')), null);

  // toc + anchor
  await page.click('#toc-btn');
  await page.waitForTimeout(150);
  const tocCount = await page.locator('.toc-item').count();
  await page.locator('.toc-item').filter({ hasText: '表格与长内容' }).click();
  await page.waitForTimeout(1000);
  const scrollAfterToc = await page.evaluate(() => document.querySelector('#content').scrollTop);
  record('toc_navigation', tocCount >= 8 && scrollAfterToc > 800, { tocCount, scrollAfterToc });

  // clicking missing link toast
  const missing = page.locator('.md-missing-link').first();
  await missing.scrollIntoViewIfNeeded();
  await missing.click();
  await page.waitForTimeout(150);
  record('missing_wikilink_status', (await page.locator('#toast').innerText()).includes('尚未找到笔记'), await page.locator('#toast').innerText());

  // wikilink opens target in reading
  const wiki = page.locator('#note-reader .md-wikilink').filter({ hasText: '设计原则' }).first();
  await wiki.scrollIntoViewIfNeeded();
  await wiki.click();
  await page.waitForTimeout(300);
  const afterWiki = await snap(page);
  record('wikilink_opens_target_note', afterWiki.activeKey === 'note:nd_demo_design' && afterWiki.mode === 'read', { active: afterWiki.activeKey, mode: afterWiki.mode });
  await page.locator('.tab').filter({ hasText: '复杂 Markdown' }).click();
  await page.waitForTimeout(250);
  const anchor = page.locator('#note-reader .md-anchor-link').filter({ hasText: '表格与长内容' }).first();
  await anchor.scrollIntoViewIfNeeded();
  await anchor.click();
  await page.waitForTimeout(1100);
  const anchorTop = await page.evaluate(() => { const h = document.querySelector('#表格与长内容'); const c = document.querySelector('#content'); return h ? { top: h.getBoundingClientRect().top, contentTop: c.getBoundingClientRect().top, contentBottom: c.getBoundingClientRect().bottom } : null; });
  record('heading_anchor_navigation', anchorTop != null && anchorTop.top >= anchorTop.contentTop && anchorTop.top < anchorTop.contentBottom - 100, anchorTop);
  // relative note link
  await page.evaluate(() => { document.querySelector('#content').scrollTop = 0; });
  const rel = page.locator('#note-reader .md-file-link').filter({ hasText: '产品架构' }).first();
  await rel.scrollIntoViewIfNeeded();
  await rel.click();
  await page.waitForTimeout(300);
  record('relative_markdown_link_opens_note', (await snap(page)).activeKey === 'note:nd_demo_arch', (await snap(page)).activeKey);
  await page.locator('.tab').filter({ hasText: '复杂 Markdown' }).click();
  await page.waitForTimeout(250);
  // attachment opens reader
  const attachment = page.locator('#note-reader .md-file-link').filter({ hasText: '资料附件' }).first();
  await attachment.scrollIntoViewIfNeeded();
  await attachment.click();
  await page.waitForTimeout(300);
  record('attachment_link_opens_asset_reader', (await snap(page)).activeKey === 'asset:asset_txt' && await page.locator('#asset-view').isVisible(), (await snap(page)).activeKey);
});

await group('formatting_modes_document_identity', async () => {
  const { page } = shared;
  await page.locator('.tab').filter({ hasText: '复杂 Markdown' }).click();
  await page.waitForTimeout(250);
  const beforeDoc = await docOf(page);
  await page.click('.mode-switch button[data-mode="edit"]'); await page.waitForTimeout(250);
  const editDoc = await docOf(page);
  await page.click('.mode-switch button[data-mode="source"]'); await page.waitForTimeout(250);
  const sourceDoc = await docOf(page);
  const sourceText = await page.locator('.cm-content').innerText();
  record('three_modes_share_same_markdown', beforeDoc === editDoc && editDoc === sourceDoc, { lengths: [beforeDoc.length, editDoc.length, sourceDoc.length] });
  record('source_mode_shows_frontmatter_and_markers', sourceText.includes('mkp_version') && sourceDoc.includes('```rust') && sourceDoc.includes('[[MindSpace 设计原则|设计原则]]'), null);
  record('same_editor_node_across_modes', await page.evaluate(() => window.__editorNode === document.querySelector('.cm-editor')), null);
});

await group('frontmatter_title_and_autosave', async () => {
  const { page } = shared;
  await page.click('.mode-switch button[data-mode="edit"]'); await page.waitForTimeout(250);
  const original = await docOf(page);
  const originalPrefix = original.match(/^---\n[\s\S]*?\n---\n/)[0];
  await page.locator('.properties-head').click(); await page.waitForTimeout(150);
  const managedInputs = await page.locator('.property-row.is-managed input').count();
  const customInputs = await page.locator('.property-row:not(.is-managed) input').count();
  record('properties_managed_readonly_custom_editable', managedInputs === 0 && customInputs >= 3, { managedInputs, customInputs });
  const author = page.locator('.property-input[data-key="author"]');
  const beforeAuthor = await docOf(page);
  await author.fill('验证作者'); await author.press('Enter'); await page.waitForTimeout(150);
  const afterAuthor = await docOf(page);
  record('property_edit_changes_only_its_line', afterAuthor === beforeAuthor.replace('author: "麻凡"', 'author: "验证作者"'), afterAuthor.split('\n').filter(l => l.startsWith('author:'))[0]);
  const tags = page.locator('.property-input[data-key="tags"]');
  await tags.fill('Markdown, GFM, 验证标签'); await tags.press('Enter'); await page.waitForTimeout(120);
  record('flow_list_property_edit', (await docOf(page)).includes('tags: [Markdown, GFM, 验证标签]'), (await docOf(page)).split('\n').filter(l => l.startsWith('tags:'))[0]);
  // title edit
  const titleInput = page.locator('.inline-title-input');
  await titleInput.fill('复杂 Markdown · 标题同步'); await page.waitForTimeout(160);
  const titleDoc = await docOf(page);
  record('title_edit_updates_h1_and_mkp_title_in_one_doc', titleDoc.includes('\n# 复杂 Markdown · 标题同步\n') && titleDoc.includes('mkp_title: "复杂 Markdown · 标题同步"'), null);
  // ensure rest frontmatter untouched relative to step before title
  const titlePrefix = titleDoc.match(/^---\n[\s\S]*?\n---\n/)[0];
  const expectedPrefix = (await docOf(page)).match(/^---\n[\s\S]*?\n---\n/)[0];
  record('title_edit_preserves_frontmatter_bytes', titlePrefix === expectedPrefix, null);
  await waitSaved(page);
  record('debounced_autosave_saved', (await page.locator('.save-status').innerText()) === '已保存', await page.locator('.save-status').innerText());
  // body edit preserves frontmatter exactly
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowDown');
  await page.keyboard.type('\nAUTOSAVE_BODY_EDIT');
  await page.waitForTimeout(120);
  const dirtyStatus = await page.locator('.save-status').innerText();
  await waitSaved(page);
  const savedDoc = await docOf(page);
  record('body_edit_preserves_frontmatter_exact', savedDoc.startsWith(titlePrefix) && savedDoc.includes('AUTOSAVE_BODY_EDIT'), null);
  record('unsaved_then_autosaved_status', dirtyStatus === '未保存' && (await page.locator('.save-status').innerText()) === '已保存', { dirtyStatus, final: await page.locator('.save-status').innerText() });
  // manual save shortcut
  await page.locator('.cm-content').click();
  await page.keyboard.type('\nMANUAL_SAVE');
  await page.keyboard.press('Meta+s');
  await page.waitForTimeout(550);
  record('manual_save_shortcut', (await snap(page)).dirty === false && (await docOf(page)).includes('MANUAL_SAVE'), null);
  // property source edit jump
  const sourceLink = page.locator('.property-source-link').first();
  await sourceLink.click(); await page.waitForTimeout(300);
  record('multiline_property_jumps_to_source', (await snap(page)).mode === 'source', (await snap(page)).mode);
  await page.click('.mode-switch button[data-mode="edit"]'); await page.waitForTimeout(250);
});

await group('editing_ime_keyboard_and_protection', async () => {
  const ctx = (await fresh('light', 1280, 800, ['clipboard-read', 'clipboard-write']));
  const { page } = ctx;
  const cdp = await ctx.ctx.newCDPSession(page);
  const original = await docOf(page);
  const fmPrefix = original.match(/^---\n[\s\S]*?\n---\n/)[0];
  const h1Line = original.match(/\n# .+\n/)[0];
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowUp');
  await page.keyboard.press('Backspace');
  record('frontmatter_and_h1_protected_at_body_start', (await docOf(page)) === original, null);
  await page.keyboard.press('Meta+a');
  const sel = await page.evaluate(() => window.__MS_PROTO__.getEditorSelection());
  await page.keyboard.type('REPLACED_BODY');
  await page.waitForTimeout(160);
  const replaced = await docOf(page);
  record('select_all_protects_hidden_frontmatter_and_h1', replaced.startsWith(fmPrefix) && replaced.includes('# 复杂 Markdown 与知识工作流') && replaced.trimEnd().endsWith('REPLACED_BODY'), { sel, head: replaced.slice(fmPrefix.length, fmPrefix.length + 40), tail: replaced.slice(-30) });
  await page.keyboard.press('Meta+z'); await page.waitForTimeout(130);
  record('undo_restores_document', (await docOf(page)) === original, null);
  // IME
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+ArrowUp');
  await cdp.send('Input.imeSetComposition', { text: 'zhongwen', selectionStart: 8, selectionEnd: 8 });
  await page.waitForTimeout(100);
  await cdp.send('Input.insertText', { text: '中文输入验证' });
  await page.waitForTimeout(180);
  let d = await docOf(page);
  record('ime_composition_commits_without_corruption', d.includes('中文输入验证') && d.startsWith(fmPrefix) && d.includes(h1Line), null);
  await page.keyboard.press('Meta+z'); await page.waitForTimeout(120);
  record('undo_after_ime', !(await docOf(page)).includes('中文输入验证'), null);
  await page.keyboard.press('Meta+Shift+z'); await page.waitForTimeout(120);
  record('redo_after_ime', (await docOf(page)).includes('中文输入验证'), null);
  await page.keyboard.press('Meta+z'); await page.waitForTimeout(120);
  // list continuation and indent
  await page.keyboard.press('Meta+End');
  await page.keyboard.type('\n\n- 列表第一项');
  await page.keyboard.press('Enter');
  await page.keyboard.type('列表第二项');
  const withList = (await docOf(page)).split('\n').slice(-2);
  record('list_enter_continuation', withList[0] === '- 列表第一项' && withList[1] === '- 列表第二项', withList);
  await page.keyboard.press('Home'); await page.keyboard.press('Tab'); await page.waitForTimeout(80);
  const indented = (await docOf(page)).split('\n').slice(-1)[0];
  await page.keyboard.press('Shift+Tab'); await page.waitForTimeout(80);
  const dedented = (await docOf(page)).split('\n').slice(-1)[0];
  record('tab_and_shift_tab_indent', indented.startsWith('  - 列表第二项') && dedented === '- 列表第二项', { indented, dedented });
  // paste Markdown
  await page.evaluate(() => navigator.clipboard.writeText('\n\n**粘贴 Markdown** [[产品架构]]'));
  await page.keyboard.press('Meta+v'); await page.waitForTimeout(180);
  record('markdown_paste_preserves_source', (await docOf(page)).includes('**粘贴 Markdown** [[产品架构]]'), null);
  // selection bar and bold
  const line = page.locator('.cm-line').filter({ hasText: '粘贴 Markdown' }).last();
  await line.click(); await page.keyboard.press('Home'); await page.keyboard.press('Shift+End'); await page.waitForTimeout(140);
  const barVisible = await page.locator('#selection-bar').isVisible();
  await page.locator('#selection-bar .sel-btn').filter({ hasText: 'B' }).click(); await page.waitForTimeout(120);
  record('selection_toolbar_formats_selection', barVisible && (await docOf(page)).includes('** 粘贴 Markdown**') || (await docOf(page)).includes('**粘贴 Markdown'), { barVisible });
  // mode switch preserves selection and single editor
  await page.evaluate(() => { window.__editorNode = document.querySelector('.cm-editor'); });
  await page.locator('.cm-content').click();
  await page.keyboard.press('Meta+End');
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('Home');
  await page.keyboard.press('Shift+ArrowRight'); await page.keyboard.press('Shift+ArrowRight');
  await page.waitForTimeout(120);
  const selB = await page.evaluate(() => window.__MS_PROTO__.getEditorSelection());
  await page.click('.mode-switch button[data-mode="source"]'); await page.waitForTimeout(200);
  await page.click('.mode-switch button[data-mode="read"]'); await page.waitForTimeout(200);
  await page.click('.mode-switch button[data-mode="edit"]'); await page.waitForTimeout(250);
  const selA = await page.evaluate(() => window.__MS_PROTO__.getEditorSelection());
  record('mode_switch_preserves_selection_and_editor', selB && selA && selB.anchor === selA.anchor && selB.head === selA.head && await page.evaluate(() => window.__editorNode === document.querySelector('.cm-editor')), { selB, selA });
  await ctx.ctx.close();
});

await group('tabs_scroll_and_conflict', async () => {
  const { page, ctx } = await fresh('light', 1280, 800, ['clipboard-read', 'clipboard-write']);
  await page.locator('.cm-content').click(); await page.keyboard.press('Meta+End'); await page.keyboard.type('\nTAB_A_DRAFT');
  await page.waitForTimeout(100);
  const docA = await docOf(page);
  await page.locator('.tab').filter({ hasText: '产品架构' }).click(); await page.waitForTimeout(250);
  await page.locator('.cm-content').click(); await page.keyboard.type('\nTAB_B_DRAFT'); await page.waitForTimeout(100);
  await page.locator('.tab').filter({ hasText: '复杂 Markdown' }).click(); await page.waitForTimeout(250);
  record('multi_tab_draft_isolation_a', (await docOf(page)) === docA && (await docOf(page)).includes('TAB_A_DRAFT') && !(await docOf(page)).includes('TAB_B_DRAFT'), null);
  await page.locator('.tab').filter({ hasText: '产品架构' }).click(); await page.waitForTimeout(250);
  record('multi_tab_draft_isolation_b', (await docOf(page)).includes('TAB_B_DRAFT') && !(await docOf(page)).includes('TAB_A_DRAFT'), null);
  await page.locator('.tab').filter({ hasText: '复杂 Markdown' }).click(); await page.waitForTimeout(250);
  await page.click('.mode-switch button[data-mode="read"]'); await page.waitForTimeout(250);
  await page.evaluate(() => { document.querySelector('#content').scrollTop = 1200; }); await page.waitForTimeout(100);
  await page.click('.mode-switch button[data-mode="edit"]'); await page.waitForTimeout(200);
  await page.click('.mode-switch button[data-mode="read"]'); await page.waitForTimeout(300);
  const restored = await page.evaluate(() => document.querySelector('#content').scrollTop);
  record('reading_scroll_position_restored', Math.abs(restored - 1200) <= 2, restored);
  await page.click('.mode-switch button[data-mode="edit"]'); await page.waitForTimeout(250);
  // conflict flow
  await page.click('#more-btn'); await page.waitForTimeout(100);
  await page.locator('.popover-item').filter({ hasText: '模拟保存冲突' }).click();
  await page.locator('.cm-content').click(); await page.keyboard.press('Meta+End'); await page.keyboard.type('\nCONFLICT_DRAFT');
  await page.waitForFunction(() => window.__MS_PROTO__.getSnapshot().conflict === true, null, { timeout: 6000 });
  const conflictState = await page.evaluate(() => ({ status: document.querySelector('.save-status').innerText, banner: document.querySelector('.conflict-banner').innerText, hasDraft: window.__MS_PROTO__.getSnapshot().doc.includes('CONFLICT_DRAFT') }));
  record('cas_conflict_preserves_draft_and_pauses', conflictState.status.includes('冲突') && conflictState.banner.includes('未覆盖任何一方') && conflictState.hasDraft, conflictState);
  await page.locator('.conflict-banner .button').click(); await page.waitForTimeout(250);
  const diffInfo = await page.evaluate(() => ({ rows: document.querySelectorAll('.diff-line').length, cols: document.querySelectorAll('.conflict-col').length, hasDraft: [...document.querySelectorAll('.diff-text')].some(n => n.textContent.includes('CONFLICT_DRAFT')), hasServer: document.querySelector('.conflict-col:nth-child(2) h3')?.textContent }));
  await page.locator('.conflict-actions .button').filter({ hasText: '复制本地草稿' }).click(); await page.waitForTimeout(150);
  const clip = await page.evaluate(() => navigator.clipboard.readText());
  record('conflict_compare_shows_local_and_server', diffInfo.cols === 2 && diffInfo.rows < 80 && diffInfo.hasDraft && clip.includes('CONFLICT_DRAFT'), diffInfo);
  await page.locator('.conflict-actions .button').filter({ hasText: '保留草稿' }).click(); await page.waitForTimeout(700);
  record('conflict_keep_draft_resolves_and_saves', (await snap(page)).conflict === false && (await snap(page)).dirty === false && (await docOf(page)).includes('CONFLICT_DRAFT'), null);
  // second conflict: reload server discards draft
  await page.click('#more-btn'); await page.waitForTimeout(100);
  await page.locator('.popover-item').filter({ hasText: '模拟保存冲突' }).click();
  await page.locator('.cm-content').click(); await page.keyboard.type('\nSECOND_CONFLICT_DRAFT');
  await page.waitForFunction(() => window.__MS_PROTO__.getSnapshot().conflict === true, null, { timeout: 6000 });
  await page.locator('.conflict-banner .button').click(); await page.waitForTimeout(200);
  await page.locator('.conflict-actions .button').filter({ hasText: '重新加载服务器版本' }).click();
  await page.locator('.conflict-actions .button.danger-text').click();
  await page.waitForTimeout(500);
  record('conflict_reload_server_requires_confirm_and_discards_draft', (await snap(page)).conflict === false && (await snap(page)).dirty === false && !(await docOf(page)).includes('SECOND_CONFLICT_DRAFT') && (await docOf(page)).includes('CONFLICT_DRAFT'), null);
  // close tab with dirty prompts
  await page.locator('.cm-content').click(); await page.keyboard.type('\nUNSAVED_FOR_CLOSE');
  await page.locator('.tab.active .tab-close').click(); await page.waitForTimeout(200);
  const closeModal = await page.locator('.modal').innerText();
  await page.locator('.modal .button.ghost').filter({ hasText: '取消' }).click();
  record('closing_dirty_tab_prompts', closeModal.includes('未保存') && (await page.locator('.tab').filter({ hasText: '复杂 Markdown' }).count()) === 1, closeModal.slice(0, 80));
  await ctx.close();
});

await group('file_tree_context_operations', async () => {
  const { page, ctx } = await fresh('light', 1280, 800, ['clipboard-read', 'clipboard-write']);
  const markdownFolder = page.locator('.tree-row.tree-folder').filter({ hasText: 'Markdown' }).first();
  await markdownFolder.click({ button: 'right' }); await page.waitForTimeout(150);
  const folderMenu = await page.locator('.context-item').allInnerTexts();
  record('folder_context_menu_items', JSON.stringify(folderMenu) === JSON.stringify(['新建笔记','新建文件夹','重命名','移动到…','复制路径','删除']), folderMenu);
  await page.locator('.context-item').filter({ hasText: '新建笔记' }).click(); await page.waitForTimeout(250);
  const selectedFolder = await page.locator('.folder-option.active').innerText();
  record('folder_new_note_defaults_target_folder', selectedFolder === '03-Knowledge/Markdown', selectedFolder);
  await page.locator('.modal .input:not(.small)').fill('bad/name');
  await page.locator('.modal button[type="submit"]').click();
  const illegal = await page.locator('.modal .form-error').first().innerText();
  await page.locator('.modal .input:not(.small)').fill('复杂 Markdown 与知识工作流');
  await page.locator('.modal button[type="submit"]').click();
  const conflict = await page.locator('.modal .form-error').first().innerText();
  record('file_name_illegal_and_conflict_states', illegal.includes('非法字符') && conflict.includes('文件冲突'), { illegal, conflict });
  await page.locator('.modal .input:not(.small)').fill('新笔记验证');
  await page.locator('.modal button[type="submit"]').click(); await page.waitForTimeout(350);
  let s = await snap(page);
  record('folder_context_new_note_created_editable', s.title === '新笔记验证' && s.path === '03-Knowledge/Markdown/新笔记验证.md' && s.mode === 'edit', { title: s.title, path: s.path });
  // top new note -> create subfolder -> save
  await page.click('#new-note-btn'); await page.waitForTimeout(200);
  await page.locator('.folder-create-row .input').fill('SubFolder');
  await page.locator('.folder-create-row button').click(); await page.waitForTimeout(150);
  const activeSub = await page.locator('.folder-option.active').innerText();
  await page.locator('.modal .input:not(.small)').fill('子目录笔记');
  await page.locator('.modal button[type="submit"]').click(); await page.waitForTimeout(350);
  s = await snap(page);
  record('global_new_note_can_create_and_choose_subfolder', activeSub.endsWith('/SubFolder') && s.path === '03-Knowledge/Markdown/SubFolder/子目录笔记.md', { activeSub, path: s.path });
  // new folder top button
  await page.click('#new-folder-btn'); await page.waitForTimeout(200);
  await page.locator('.modal .input:not(.small)').fill('Experiments');
  await page.locator('.modal button[type="submit"]').click(); await page.waitForTimeout(250);
  record('new_folder_created', (await page.locator('.tree-row.tree-folder').filter({ hasText: 'Experiments' }).count()) > 0, null);
  // note file context menu items
  const noteRow = page.locator('.tree-row.tree-note').filter({ hasText: '子目录笔记' }).first();
  await noteRow.click({ button: 'right' }); await page.waitForTimeout(150);
  const fileMenu = await page.locator('.context-item').allInnerTexts();
  record('file_context_menu_items', JSON.stringify(fileMenu) === JSON.stringify(['打开','重命名','移动到…','复制路径','删除']), fileMenu);
  // rename
  await page.locator('.context-item').filter({ hasText: '重命名' }).click(); await page.waitForTimeout(150);
  await page.locator('.modal .input').fill('子目录笔记改名');
  await page.locator('.modal button[type="submit"]').click(); await page.waitForTimeout(350);
  s = await snap(page);
  record('file_rename_updates_path_and_title', s.title === '子目录笔记改名' && s.path === '03-Knowledge/Markdown/SubFolder/子目录笔记改名.md', { title: s.title, path: s.path });
  // copy path
  await page.locator('.tree-row.tree-note').filter({ hasText: '子目录笔记改名' }).first().click({ button: 'right' });
  await page.locator('.context-item').filter({ hasText: '复制路径' }).click(); await page.waitForTimeout(200);
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  record('copy_path_uses_clipboard', copied === '03-Knowledge/Markdown/SubFolder/子目录笔记改名.md', copied);
  // permission denied
  const locked = page.locator('.tree-row.tree-folder').filter({ hasText: '05-Navigation' }).first();
  await locked.click({ button: 'right' });
  await page.locator('.context-item').filter({ hasText: '重命名' }).click(); await page.waitForTimeout(200);
  const perm = await page.locator('.error-dialog').innerText();
  await page.locator('.error-dialog .button').click();
  record('permission_denied_for_protected_folder', perm.includes('无权限') && perm.includes('05-Navigation'), perm.slice(0, 120));
  // move failure into own child
  const knowledge = page.locator('.tree-row.tree-folder').filter({ hasText: '03-Knowledge' }).first();
  await knowledge.click({ button: 'right' });
  await page.locator('.context-item').filter({ hasText: '移动到' }).click(); await page.waitForTimeout(200);
  await page.locator('.folder-option').filter({ hasText: '03-Knowledge/Markdown' }).first().click();
  await page.locator('.modal button[type="submit"]').click();
  const moveErr = await page.locator('.modal .form-error').filter({ hasText: '移动失败' }).innerText();
  await page.locator('.modal .button.ghost').filter({ hasText: '取消' }).click();
  record('move_folder_into_descendant_fails_with_state', moveErr.includes('自身或子目录'), moveErr);
  // keyboard context menu
  await page.locator('.tree-row.tree-folder').filter({ hasText: '03-Knowledge' }).first().focus();
  await page.keyboard.press('Shift+F10'); await page.waitForTimeout(150);
  const keyMenu = await page.locator('.context-menu').isVisible() && await page.locator('.context-item').first().innerText() === '新建笔记';
  await page.keyboard.press('Escape');
  record('keyboard_context_menu', keyMenu, null);
  // delete created note
  await page.locator('.tree-row.tree-note').filter({ hasText: '新笔记验证' }).first().click({ button: 'right' });
  await page.locator('.context-item').filter({ hasText: '删除' }).click(); await page.waitForTimeout(150);
  await page.locator('.modal .button.danger').click(); await page.waitForTimeout(300);
  record('delete_removes_file_from_tree', (await page.locator('.tree-row.tree-note').filter({ hasText: '新笔记验证' }).count()) === 0, null);
  await ctx.close();
});

await group('force_graph', async () => {
  const { page, ctx } = await fresh('light', 1280, 800);
  await page.click('#rail-graph');
  await page.waitForFunction(() => document.querySelector('.graph-view')?.dataset.settled === 'true', null, { timeout: 8000 });
  const base = await page.evaluate(() => ({ nodes: document.querySelectorAll('.graph-node').length, edges: document.querySelectorAll('.graph-edge-group').length, visibleLabels: [...document.querySelectorAll('.graph-label')].filter(l => getComputedStyle(l).opacity === '1').length, camera: document.querySelector('.graph-camera').getAttribute('transform') }));
  record('graph_force_layout_nodes_edges_settled', base.nodes === 23 && base.edges === 89 && base.visibleLabels === 0, base);
  // hover
  const target = page.locator('.graph-node[data-node-id="nd_demo_complex"]');
  await target.hover(); await page.waitForTimeout(180);
  const hover = await page.evaluate(() => ({
    hovered: document.querySelectorAll('.graph-node.is-hovered').length,
    labeled: [...document.querySelectorAll('.graph-node.is-labeled')].map(n => n.dataset.nodeId),
    neighbors: document.querySelectorAll('.graph-node.is-neighbor').length,
    dim: document.querySelectorAll('.graph-node.is-dim').length,
    activeEdges: document.querySelectorAll('.graph-edge-group.is-active').length,
    tooltip: document.querySelector('.graph-tooltip')?.innerText || '',
  }));
  record('graph_hover_highlights_neighbors_and_dims_others', hover.hovered === 1 && JSON.stringify(hover.labeled) === JSON.stringify(['nd_demo_complex']) && hover.neighbors >= 5 && hover.dim >= 10 && hover.activeEdges >= 5 && hover.tooltip.includes('复杂 Markdown'), hover);
  // wheel zoom
  const stage = await page.locator('.graph-stage').boundingBox();
  const cam0 = await page.locator('.graph-camera').getAttribute('transform');
  await page.mouse.move(stage.x + stage.width / 2, stage.y + stage.height / 2);
  await page.mouse.wheel(0, -300); await page.waitForTimeout(150);
  const cam1 = await page.locator('.graph-camera').getAttribute('transform');
  record('graph_wheel_zoom', cam0 !== cam1 && /scale\([0-9]+\.[0-9]+/.test(cam1), { cam0, cam1 });
  // pan
  await page.mouse.move(stage.x + 50, stage.y + stage.height - 60);
  await page.mouse.down(); await page.mouse.move(stage.x + 110, stage.y + stage.height - 100, { steps: 4 }); await page.mouse.up();
  await page.waitForTimeout(120);
  const cam2 = await page.locator('.graph-camera').getAttribute('transform');
  record('graph_canvas_pan', cam2 !== cam1, { cam1, cam2 });
  // click select & inspector
  await target.click(); await page.waitForTimeout(150);
  const sel = await page.evaluate(() => ({ id: window.__MS_PROTO__.getSnapshot().graph.selectedId, inspector: document.querySelector('.inspector-scroll')?.innerText || '' }));
  record('graph_select_updates_inspector', sel.id === 'nd_demo_complex' && sel.inspector.includes('复杂 Markdown 与知识工作流') && sel.inspector.includes('一阶连接'), sel);
  // keyboard arrows + enter/escape
  await target.focus(); await page.keyboard.press('Escape'); await page.waitForTimeout(80);
  const cleared = await snap(page);
  await target.focus(); await page.keyboard.press('Enter'); await page.waitForTimeout(80);
  await page.keyboard.press('ArrowRight'); await page.waitForTimeout(80);
  const kb = await page.evaluate(() => ({ focused: document.activeElement?.dataset?.nodeId || null, selected: window.__MS_PROTO__.getSnapshot().graph.selectedId }));
  record('graph_keyboard_selection_and_navigation', cleared.graph.selectedId === null && kb.selected === 'nd_demo_complex' && kb.focused && kb.focused !== 'nd_demo_complex', { cleared: cleared.graph.selectedId, kb });
  // search
  await page.locator('.graph-search input').fill('Memory'); await page.waitForTimeout(150);
  const search = await page.evaluate(() => ({ matches: document.querySelectorAll('.graph-node.is-match').length, labels: [...document.querySelectorAll('.graph-node.is-labeled')].map(n => n.dataset.nodeId) }));
  await page.locator('.graph-search input').press('Enter'); await page.waitForTimeout(100);
  const searchSel = await snap(page);
  record('graph_search_highlights_and_selects', search.matches === 1 && search.labels.includes('nd_demo_memory') && searchSel.graph.selectedId === 'nd_demo_memory', { search, selected: searchSel.graph.selectedId });
  await page.locator('.graph-search input').fill('');
  // settings & filters & colors & reduced motion
  await page.click('.graph-toolbar .graph-icon-btn'); await page.waitForTimeout(120);
  await page.locator('.graph-settings input[data-setting="colorByFolder"]').check(); await page.waitForTimeout(150);
  const colors = await page.evaluate(() => ({ colored: document.querySelectorAll('.graph-node.is-colored').length, legend: document.querySelectorAll('.graph-legend-item').length }));
  await page.locator('.graph-settings input[data-node-type="asset"]').uncheck();
  await page.waitForFunction(() => document.querySelector('.graph-view')?.dataset.settled === 'true', null, { timeout: 8000 }).catch(() => {});
  await page.waitForTimeout(300);
  const filtered = await page.evaluate(() => ({ nodes: document.querySelectorAll('.graph-node').length, edges: document.querySelectorAll('.graph-edge-group').length }));
  await page.locator('.graph-settings input[data-node-type="asset"]').check();
  await page.locator('.graph-settings input[data-type="wikilink"]').uncheck();
  await page.waitForTimeout(300);
  const filtered2 = await page.evaluate(() => ({ nodes: document.querySelectorAll('.graph-node').length, edges: document.querySelectorAll('.graph-edge-group').length }));
  await page.locator('.graph-settings input[data-type="wikilink"]').check();
  await page.locator('.graph-settings input[data-setting="reduceMotion"]').check(); await page.waitForTimeout(300);
  const reduced = await page.evaluate(() => ({ setting: window.__MS_PROTO__.getSnapshot().graph.settings.reduceMotion, settled: document.querySelector('.graph-view')?.dataset.settled }));
  record('graph_settings_color_groups_and_filters', colors.colored === 23 && colors.legend === 7 && filtered.nodes === 20 && filtered.edges < 89 && filtered2.edges < 40, { colors, filtered, filtered2 });
  record('graph_reduced_motion_settles_immediately', reduced.setting === true && reduced.settled === 'true', reduced);
  await page.locator('.graph-settings [data-close]').click();
  // fit
  await page.locator('.graph-controls button[title="放大"]').click(); await page.waitForTimeout(80);
  const zoomed = await page.locator('.graph-camera').getAttribute('transform');
  await page.locator('.graph-controls button[title="适合画布"]').click(); await page.waitForTimeout(80);
  const fitted = await page.locator('.graph-camera').getAttribute('transform');
  record('graph_fit_view_control', zoomed !== fitted, { zoomed, fitted });
  // local
  await page.locator('.graph-scope-switch button[data-scope="local"]').click();
  await page.waitForTimeout(500);
  const local = await page.evaluate(() => ({ scope: window.__MS_PROTO__.getSnapshot().graph.scope, nodes: document.querySelectorAll('.graph-node').length, focus: document.querySelector('.graph-node.is-focus')?.dataset.nodeId || null, focusLabelVisible: document.querySelector('.graph-node.is-focus .graph-label') ? getComputedStyle(document.querySelector('.graph-node.is-focus .graph-label')).opacity === '1' : false, stats: document.querySelector('.graph-stats')?.textContent }));
  record('graph_local_scope_focus_ring', local.scope === 'local' && local.nodes === 9 && local.focus === 'nd_demo_complex' && local.focusLabelVisible, local);
  // double click open note
  const neighbor = page.locator('.graph-node[data-node-id="nd_demo_design"]');
  await neighbor.click(); await page.waitForTimeout(70);
  await neighbor.click(); await page.waitForTimeout(300);
  const opened = await snap(page);
  record('graph_double_click_opens_note', opened.activeKey === 'note:nd_demo_design' && opened.mode === 'edit', { active: opened.activeKey, mode: opened.mode });
  await ctx.close();
});

await group('assets_inspector_review', async () => {
  const { page, ctx } = await fresh('light', 1280, 800);
  // source tab opens PDF page 12
  await page.locator('.inspector-tab').filter({ hasText: '来源' }).click(); await page.waitForTimeout(150);
  const sourceText = await page.locator('.inspector-scroll').innerText();
  await page.locator('.inspector-item').first().click(); await page.waitForTimeout(300);
  const pdf = await page.evaluate(() => ({ active: window.__MS_PROTO__.getSnapshot().activeKey, page: document.querySelector('.page-count')?.textContent, h2: document.querySelector('.paper-page h2')?.textContent }));
  const nextDisabled = await page.locator('.asset-controls button[title="下一页"]').isDisabled();
  await page.locator('.asset-controls button[title="上一页"]').click(); await page.waitForTimeout(150);
  const pageAfter = await page.locator('.page-count').first().innerText();
  record('source_tab_opens_pdf_reader_at_page', sourceText.includes('第 12 页') && pdf.active === 'asset:asset_pdf' && pdf.page === '12 / 12' && pdf.h2 === 'Knowledge & Runtime' && nextDisabled && pageAfter === '11 / 12', { sourceText, pdf, pageAfter, nextDisabled });
  // asset image view + lightbox
  await page.evaluate(() => window.__MS_PROTO__.openAsset('asset_img')); await page.waitForTimeout(250);
  const img = await page.locator('.asset-image').getAttribute('src');
  await page.locator('.asset-image').click(); await page.waitForTimeout(150);
  const lightbox = await page.locator('.lightbox').isVisible();
  await page.keyboard.press('Escape');
  record('image_asset_preview_and_lightbox', img === 'assets/knowledge-flow.png' && lightbox, { img, lightbox });
  // txt asset
  await page.evaluate(() => window.__MS_PROTO__.openAsset('asset_txt')); await page.waitForTimeout(200);
  const txt = await page.locator('.txt-view').innerText();
  record('txt_asset_preview', txt.includes('MindSpace 资料附录') && txt.includes('CommonMark'), null);
  // history tab
  await page.locator('.tab').filter({ hasText: '复杂 Markdown' }).click(); await page.waitForTimeout(250);
  await page.locator('.inspector-tab').filter({ hasText: '历史' }).click(); await page.waitForTimeout(120);
  const history = await page.locator('.inspector-scroll').innerText();
  record('inspector_history_tab', history.includes('修订历史') && history.includes('当前版本'), history.slice(0, 80));
  // review flow
  await page.locator('#rail-review').click(); await page.waitForTimeout(250);
  await page.locator('.review-actions .button').filter({ hasText: '批准' }).click(); await page.waitForTimeout(100);
  await page.locator('.review-actions .button').filter({ hasText: '应用到笔记' }).click(); await page.waitForTimeout(300);
  await page.locator('.review-actions .button').filter({ hasText: '打开笔记' }).click(); await page.waitForTimeout(300);
  const applied = (await docOf(page)).includes('证据补充：表格仅在自身容器滚动');
  record('review_approve_apply_updates_same_note', applied, null);
  await page.locator('#rail-review').click(); await page.waitForTimeout(200);
  await page.locator('.review-row').filter({ hasText: 'Runtime 生命周期' }).click(); await page.waitForTimeout(100);
  await page.locator('.review-actions .button').filter({ hasText: '拒绝' }).click(); await page.waitForTimeout(120);
  const proposals = (await snap(page)).proposals;
  record('review_reject_status', proposals.find(p => p.id === 'prop_2')?.status === 'rejected', proposals);
  await ctx.close();
});

await group('responsive_theme_and_ux_simplification', async () => {
  const matrix = [];
  for (const theme of ['light', 'dark']) {
    for (const [w, h] of [[1600, 1000], [1280, 800], [960, 600]]) {
      const { page, ctx } = await fresh(theme, w, h);
      const edit = await page.evaluate(() => ({ theme: document.documentElement.dataset.theme, body: document.body.scrollWidth - innerWidth, toolbar: document.querySelector('#toolbar').scrollWidth - document.querySelector('#toolbar').clientWidth, content: document.querySelector('#content').scrollWidth - document.querySelector('#content').clientWidth, isNarrow: document.querySelector('#app').classList.contains('is-narrow') }));
      await page.click('.mode-switch button[data-mode="read"]'); await page.waitForTimeout(260);
      const read = await page.evaluate(() => ({ body: document.body.scrollWidth - innerWidth, content: document.querySelector('#content').scrollWidth - document.querySelector('#content').clientWidth, tables: [...document.querySelectorAll('.md-table-scroll')].map(t => t.scrollWidth > t.clientWidth), noteWidth: Math.round(document.querySelector('.note-view').getBoundingClientRect().width) }));
      matrix.push({ theme, width: w, height: h, edit, read });
      if (w === 960) {
        const overlayBefore = await page.evaluate(() => getComputedStyle(document.querySelector('#explorer')).display === 'none' && getComputedStyle(document.querySelector('#inspector')).display === 'none');
        await page.click('#tool-panel'); await page.waitForTimeout(150);
        const explorerOpen = await page.evaluate(() => document.querySelector('#explorer').getBoundingClientRect().width > 200 && !document.querySelector('#panel-scrim').hidden);
        await page.locator('.tree-row.tree-note').filter({ hasText: '复杂 Markdown' }).click(); await page.waitForTimeout(250);
        const closedAfterNav = await page.evaluate(() => getComputedStyle(document.querySelector('#explorer')).display === 'none' && document.querySelector('#panel-scrim').hidden);
        await page.click('#tool-inspector'); await page.waitForTimeout(180);
        const inspectorOpen = await page.evaluate(() => document.querySelector('#inspector').getBoundingClientRect().width > 200 && !document.querySelector('#panel-scrim').hidden);
        await page.locator('#panel-scrim').click({ position: { x: 500, y: 300 } }); await page.waitForTimeout(150);
        const closedByScrim = await page.evaluate(() => getComputedStyle(document.querySelector('#inspector')).display === 'none');
        record(`narrow_960_overlays_${theme}`, overlayBefore && explorerOpen && closedAfterNav && inspectorOpen && closedByScrim, { overlayBefore, explorerOpen, closedAfterNav, inspectorOpen, closedByScrim });
      }
      await ctx.close();
    }
  }
  record('responsive_1600_1280_960_light_dark_no_overflow', matrix.every(m => m.edit.body === 0 && m.edit.toolbar === 0 && m.edit.content === 0 && m.read.body === 0 && m.read.content === 0 && m.read.tables[0] === false && m.read.tables[1] === true), matrix);
  // simplified action inventory in edit mode
  const { page, ctx } = await fresh('light', 1280, 800);
  const action = await page.evaluate(() => ({
    saveButtons: [...document.querySelectorAll('#toolbar button')].filter(b => /保存修改|保存$/.test(b.innerText.trim())).length,
    duplicateTitleButtons: [...document.querySelectorAll('#note-view button')].filter(b => /编辑笔记|对照原始资料|局部图谱/.test(b.innerText)).length,
    searchInputsInToolbar: document.querySelectorAll('#toolbar input[type="search"], #toolbar [aria-label*="搜索"]').length,
    newNoteButtonsTop: document.querySelectorAll('#new-note-btn').length,
    modeSwitches: document.querySelectorAll('.mode-switch').length,
    saveStatus: document.querySelector('.save-status')?.innerText,
    formatButtons: [...document.querySelectorAll('#toolbar button')].filter(b => b.textContent.trim() === 'Aa').length,
  }));
  record('action_simplification_no_duplicate_primary_controls', action.saveButtons === 0 && action.duplicateTitleButtons === 0 && action.searchInputsInToolbar === 0 && action.newNoteButtonsTop === 1 && action.modeSwitches === 1 && action.formatButtons === 1, action);
  await ctx.close();
});

result.errors = errors;
result.passed = errors.length === 0 && result.checks.every(c => c.passed);
await writeFile(path.join(OUT, 'acceptance.json'), JSON.stringify(result, null, 2));
console.log(JSON.stringify({ passed: result.passed, checks: result.checks.length, failed: result.checks.filter(c => !c.passed).map(c => c.name), errors: errors.length }, null, 2));
await browser.close();
process.exit(result.passed ? 0 : 1);
