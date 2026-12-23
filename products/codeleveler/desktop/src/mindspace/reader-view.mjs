// Built-in asset reader: real PDF pages (PDF.js), images, DOCX extracted
// structure and TXT with line numbers/search. OCR / vision output is always
// labelled as model_derived; original bytes and source locators remain the
// evidence spine.
import { el, iconNode } from '../ui.mjs';
import { createPdfDocumentController } from './pdf-reader.mjs';
import {
  assetLocationLabel, formatBytes, formatTime, shortId, toneForStatus,
  visualKindLabel, visualPageLabel, visualStatusLabel,
} from './store.mjs';

function dataUrl(mime, base64) {
  return `data:${mime || 'application/octet-stream'};base64,${base64}`;
}

function badge(text, tone = 'muted') {
  return el('span', `ms-chip ms-chip-${tone}`, text);
}

function readableError(error, fallback) {
  const text = String(error?.message ?? error ?? '').trim();
  return text || fallback;
}

export function renderAssetView(ws, host, assetId) {
  const state = ws.state.assets[assetId];
  if (!state) return { destroy() {}, applyFocus() {} };
  const root = el('div', 'ms-asset-view');
  host.append(root);
  let destroyed = false;
  let pdfController = null;
  let applyFocus = () => {};

  function paint() {
    if (destroyed) return;
    if (pdfController) { void pdfController.destroy(); pdfController = null; }
    applyFocus = () => {};
    root.replaceChildren();
    const asset = state.detail?.asset;
    const detail = state.detail;

    if (!detail && state.loading) {
      root.append(el('div', 'ms-state ms-loading', '正在读取资料原件与提取内容…'));
      return;
    }
    if (!detail && state.error) {
      const box = el('div', 'ms-state ms-error');
      box.append(el('strong', undefined, '资料不可用'), el('p', undefined, state.error));
      const retry = el('button', 'button secondary small', '重新读取');
      retry.type = 'button';
      retry.addEventListener('click', () => ws.reloadAsset(assetId));
      box.append(retry);
      root.append(box);
      return;
    }
    if (!asset || !detail) return;

    const kindLabel = asset.asset_kind === 'pdf' ? 'PDF' : asset.asset_kind === 'image' ? '图片'
      : asset.asset_kind === 'docx' ? 'DOCX' : asset.asset_kind === 'text' ? 'TXT' : asset.asset_kind;
    const head = el('div', 'ms-asset-head');
    const titleWrap = el('div', 'ms-asset-title-wrap');
    titleWrap.append(el('div', 'ms-eyebrow', `SOURCE / ${kindLabel}`));
    titleWrap.append(el('h1', 'ms-asset-title', asset.original_filename || asset.display_name || asset.asset_id));
    const metaRow = el('div', 'ms-meta-row');
    metaRow.append(
      badge(asset.parse_status, toneForStatus(asset.parse_status)),
      asset.available ? badge('原件可用', 'ok') : badge(`原件不可用 · ${asset.availability}`, 'error'),
      el('span', 'ms-muted', `${asset.mime_type} · ${formatBytes(asset.size_bytes)}`),
      el('span', 'ms-muted', asset.storage_kind === 'external' ? '外部引用' : '托管原件'),
      el('span', 'ms-mono', shortId(asset.content_hash)),
    );
    titleWrap.append(metaRow);
    const actions = el('div', 'ms-asset-actions');
    const busy = Boolean(ws.state.action);
    const addAction = (label, className, handler, titleText) => {
      const button = el('button', `button ${className} small`, label);
      button.type = 'button';
      if (titleText) button.title = titleText;
      button.disabled = busy;
      button.addEventListener('click', handler);
      actions.append(button);
    };
    addAction('重新解析', 'secondary', () => ws.retryAsset(assetId), '从已校验原件重新解析并索引');
    if (asset.storage_kind === 'external' && (asset.parse_status === 'pending' || !asset.available)) {
      addAction('授权提取内容', 'secondary', () => ws.extractAsset(assetId), '显式授权读取外部引用文件');
    }
    addAction('遗忘资料', 'ghost ms-danger-text', () => ws.forgetAsset(assetId), '遗忘派生数据并按选项移除托管原件');
    titleWrap.append(actions);
    head.append(titleWrap);
    root.append(head);

    if (state.error) root.append(el('div', 'ms-banner ms-banner-error', `读取资料详情失败：${state.error}（以下是上次成功读取的内容）`));
    if (asset.parse_error) root.append(el('div', 'ms-banner ms-banner-warning', `解析提示：${asset.parse_status} · ${asset.parse_error}`));
    if (!asset.available) {
      root.append(el('div', 'ms-banner ms-banner-error', `原件当前不可验证（${asset.availability}）。下方仅展示已保存的提取内容与来源信息，不会冒充有效原件。`));
    }
    if (detail.preview_mode === 'authorization_required') {
      root.append(el('div', 'ms-banner ms-banner-warning', '外部引用尚未授权提取内容：点击“授权提取内容”后才会读取并索引外部文件。'));
    }

    if (asset.asset_kind === 'pdf') {
      paintPdf(detail, asset, state, root);
    } else if (asset.asset_kind === 'image') {
      paintImage(detail, asset, state, root);
    } else if (asset.asset_kind === 'docx') {
      paintDocx(detail, asset, root);
    } else if (asset.asset_kind === 'text') {
      paintText(detail, asset, root);
    } else {
      paintExtractedFallback(detail, asset, root, '该资料类型没有内置原文阅读器，以下为已提取内容与来源。');
    }
    paintAssetFooter(state, asset, detail, root);
  }

  function renderVisionControls(detail, asset, container, currentPage) {
    const section = el('section', 'ms-ocr-actions');
    const models = detail.vision_models ?? [];
    const unavailable = detail.vision_unavailable_reason || '当前没有已验证支持图片输入的模型。';
    if (!models.length) {
      section.append(el('div', 'ms-panel-note', `OCR / 视觉理解不可用：${unavailable} 请先在模型设置中配置支持视觉输入的模型。`));
      return section;
    }
    const row = el('div', 'ms-ocr-action-row');
    const select = el('select', 'ms-select ms-select-small');
    select.setAttribute('aria-label', '选择视觉模型');
    const preferred = state.visualModel || detail.default_vision_model || models[0].model_ref;
    for (const model of models) {
      const option = el('option', undefined, `${model.provider} / ${model.model}${model.is_default ? ' · 默认' : ''}`);
      option.value = model.model_ref;
      if (model.model_ref === preferred) option.selected = true;
      select.append(option);
    }
    select.addEventListener('change', () => { state.visualModel = select.value; });
    row.append(select);
    const busy = Boolean(ws.state.action) || Boolean(state.pendingTask);
    const ocr = el('button', 'button secondary small', state.detail?.visual_analyses?.some(row => row.status === 'running' || row.status === 'queued' || row.status === 'waiting_consent') ? 'OCR 解析中…' : 'OCR 文字提取');
    ocr.type = 'button';
    ocr.disabled = busy;
    ocr.addEventListener('click', () => {
      ws.requestAssetVisual(asset.asset_id, 'ocr', {
        model: select.value,
        page: asset.asset_kind === 'pdf' ? currentPage : undefined,
      });
    });
    const understand = el('button', 'button secondary small', '视觉理解');
    understand.type = 'button';
    understand.disabled = busy;
    const question = el('input', 'ms-input ms-input-small');
    question.type = 'text';
    question.placeholder = '可选：向视觉模型提问';
    question.setAttribute('aria-label', '视觉理解问题');
    question.value = state.visualQuestion || '';
    question.addEventListener('input', () => { state.visualQuestion = question.value; });
    understand.addEventListener('click', () => {
      ws.requestAssetVisual(asset.asset_id, 'understand', {
        model: select.value,
        page: asset.asset_kind === 'pdf' ? currentPage : undefined,
        question: question.value.trim() || undefined,
      });
    });
    row.append(ocr, understand);
    section.append(row);
    if (asset.asset_kind === 'pdf') {
      const all = el('button', 'button ghost small', '识别全部页面…');
      all.type = 'button';
      all.disabled = busy;
      all.title = '对整份 PDF 的每一页请求 OCR（每页仍会单独确认发送）';
      all.addEventListener('click', () => {
        ws.requestAssetVisual(asset.asset_id, 'ocr', { model: select.value, allPages: true });
      });
      const questionRow = el('div', 'ms-ocr-action-row');
      questionRow.append(question, all);
      section.append(questionRow);
      section.append(el('div', 'ms-panel-note', '确认后才会把页面图片发送给所选外部模型；结果始终标记为 model_derived，不会改写原件或替代原始提取文本。'));
    } else {
      section.append(question);
      section.append(el('div', 'ms-panel-note', '确认后才会把图片发送给所选外部模型；结果始终标记为 model_derived，不会改写原件。'));
    }
    if (state.pendingTask) {
      const cancel = el('button', 'button ghost small', '取消当前视觉任务');
      cancel.type = 'button';
      cancel.disabled = Boolean(ws.state.action);
      cancel.addEventListener('click', () => ws.cancelVisual(asset.asset_id, state.pendingTask));
      section.append(cancel);
    }
    return section;
  }

  function renderVisualRow(asset, analysis) {
    const box = el('div', 'ms-visual-row');
    box.dataset.analysisId = analysis.analysis_id;
    box.dataset.status = analysis.status;
    const head = el('div', 'ms-visual-head');
    head.append(
      badge(visualKindLabel(analysis.kind), 'accent'),
      badge(visualStatusLabel(analysis.status), toneForStatus(analysis.status === 'completed' ? 'completed' : analysis.status === 'unknown_remote_result' ? 'unknown' : analysis.status)),
      badge('model_derived', 'warning'),
    );
    if (analysis.page_number != null || analysis.page_identity) {
      head.append(el('span', 'ms-muted', visualPageLabel(analysis.page_identity, analysis.page_number)));
    }
    head.append(el('span', 'ms-mono', `${analysis.provider}/${analysis.model}`));
    box.append(head);
    const meta = el('div', 'ms-meta-row');
    meta.append(
      el('span', 'ms-muted', `校验 ${analysis.validation_status}`),
      el('span', 'ms-muted', `run ${analysis.run_index} · attempt ${analysis.attempt}`),
      el('span', 'ms-muted', formatTime(analysis.updated_at)),
      analysis.question ? el('span', 'ms-muted', `问题：${analysis.question}`) : null,
    );
    box.append(meta);
    if (analysis.remote_result_unknown) {
      box.append(el('div', 'ms-banner ms-banner-warning', '此任务的远端结果未知：请求可能已发送但未收到可确认响应，未标记为成功。'));
    }
    if (analysis.error_code || analysis.error_message) {
      box.append(el('div', 'ms-error-line', `${analysis.error_code || 'error'} · ${analysis.error_message || '分析失败'}`));
    }
    const result = analysis.result;
    if (result) {
      const addText = (title, text) => {
        if (!text) return;
        const section = el('div', 'ms-visual-result-section');
        section.append(el('div', 'ms-panel-label', title));
        const pre = el('pre', 'ms-raw small');
        pre.textContent = text;
        section.append(pre);
        box.append(section);
      };
      const addList = (title, items) => {
        if (!items?.length) return;
        const section = el('div', 'ms-visual-result-section');
        section.append(el('div', 'ms-panel-label', title));
        const list = el('ul', 'ms-plain-list');
        for (const item of items) list.append(el('li', undefined, item));
        section.append(list);
        box.append(section);
      };
      addText('可见文字（模型派生）', result.visible_text);
      addText('视觉描述（模型派生）', result.visual_description);
      addList('文字区域', result.text_regions);
      addList('模型解读（需核验）', result.interpretations);
      addList('未确认信息', result.unknowns);
      addList('无法读取区域', result.unreadable_regions);
      if (result.elements?.length) {
        const section = el('div', 'ms-visual-result-section');
        section.append(el('div', 'ms-panel-label', '结构化元素（模型派生）'));
        for (const item of result.elements.slice(0, 24)) {
          section.append(el('div', 'ms-muted', `${item.kind || 'element'} · ${item.label || ''}${item.detail ? ` · ${item.detail}` : ''}`));
        }
        box.append(section);
      }
      addText('问题回答（模型派生）', result.answer);
    }
    const usage = analysis.usage;
    if (usage?.requests) {
      box.append(el('div', 'ms-muted ms-small', `用量：${usage.requests} 次 · 输入 ${usage.input_tokens} · 输出 ${usage.output_tokens} · ${usage.latency_ms} ms${usage.estimated_cost_usd_micros != null ? ` · 估算 ${usage.estimated_cost_usd_micros} micro-USD` : ' · 费用未知'}`));
    }
    const actions = el('div', 'ms-row');
    const busy = Boolean(ws.state.action);
    if (analysis.status === 'waiting_consent') {
      const grant = el('button', 'button secondary small', '确认授权并发送');
      grant.type = 'button';
      grant.disabled = busy;
      grant.addEventListener('click', () => ws.confirmVisualRequest(asset, analysis.task_id));
      const cancel = el('button', 'button ghost small', '取消');
      cancel.type = 'button';
      cancel.disabled = busy;
      cancel.addEventListener('click', () => ws.cancelVisual(asset.asset_id, analysis.task_id));
      actions.append(grant, cancel);
    } else if (['queued', 'running'].includes(analysis.status)) {
      const cancel = el('button', 'button ghost small', '取消任务');
      cancel.type = 'button';
      cancel.disabled = busy;
      cancel.addEventListener('click', () => ws.cancelVisual(asset.asset_id, analysis.task_id));
      actions.append(cancel);
    } else if (['failed', 'cancelled', 'interrupted', 'unknown_remote_result'].includes(analysis.status)) {
      const retry = el('button', 'button secondary small', analysis.status === 'unknown_remote_result' ? '重新请求（确认风险）' : '重试');
      retry.type = 'button';
      retry.disabled = busy;
      retry.addEventListener('click', () => ws.retryVisualAnalysis(asset, analysis));
      actions.append(retry);
    } else if (analysis.status === 'completed' && result) {
      const draft = el('button', 'button secondary small', '基于结果新建笔记…');
      draft.type = 'button';
      draft.disabled = busy;
      draft.addEventListener('click', () => ws.createNoteFromVisual(asset, analysis));
      actions.append(draft);
      const again = el('button', 'button ghost small', '重新分析…');
      again.type = 'button';
      again.disabled = busy;
      again.addEventListener('click', () => ws.retryVisualAnalysis(asset, analysis));
      actions.append(again);
    }
    if (actions.childElementCount) box.append(actions);
    return box;
  }

  function renderSourcePanel(detail, asset, page) {
    const panel = el('aside', 'ms-ocr-panel');
    panel.dataset.role = 'source-ocr-panel';
    panel.append(el('div', 'ms-eyebrow', 'SOURCE / OCR'));
    panel.append(el('h3', undefined, asset.asset_kind === 'pdf' ? `第 ${page} 页 · 原文与模型派生结果` : '原文与模型派生结果'));
    panel.append(el('p', 'ms-muted ms-small', '左侧是真实原件渲染；此处提取文本来自原件文本层/解析器，OCR 与视觉理解结果标记为 model_derived，二者不混同。'));
    panel.append(renderVisionControls(detail, asset, panel, page));
    const analyses = detail.visual_analyses ?? [];
    const pageAnalyses = asset.asset_kind === 'pdf'
      ? analyses.filter(row => row.page_number == null ? false : row.page_number === page)
      : analyses;
    if (pageAnalyses.length) {
      const head = el('div', 'ms-panel-label', `模型派生结果（${pageAnalyses.length}）`);
      panel.append(head);
      for (const analysis of pageAnalyses) panel.append(renderVisualRow(asset, analysis));
    } else {
      panel.append(el('div', 'ms-panel-note', asset.asset_kind === 'pdf' ? `第 ${page} 页尚无 OCR/视觉理解结果。` : '尚未执行 OCR 或视觉理解。'));
    }
    const chunks = asset.asset_kind === 'pdf'
      ? (detail.chunks ?? []).filter(chunk => chunk.page_number === page || chunk.locator?.page === page)
      : (detail.chunks ?? []);
    const chunkSection = el('div', 'ms-source-chunks');
    chunkSection.append(el('div', 'ms-panel-label', `提取文本（${chunks.length}${detail.chunks_truncated ? ' · 已截断' : ''}）`));
    if (!chunks.length) {
      chunkSection.append(el('div', 'ms-muted ms-small', asset.asset_kind === 'pdf' ? '当前页没有提取文本（可能为扫描页或超出解析片段上限）。' : '该资料没有文本提取片段。'));
    }
    for (const chunk of chunks) {
      const selected = state.focus?.chunk_id && state.focus.chunk_id === chunk.chunk_id;
      const box = el('div', `ms-chunk${selected ? ' ms-chunk-selected' : ''}`);
      box.dataset.chunkId = chunk.chunk_id;
      box.dataset.page = chunk.page_number ?? '';
      const row = el('div', 'ms-meta-row');
      row.append(
        badge(chunk.origin === 'extracted_text' ? '原文提取' : chunk.origin, chunk.origin === 'extracted_text' ? 'muted' : 'warning'),
        el('span', 'ms-muted ms-small', assetLocationLabel(chunk) || `片段 ${chunk.chunk_index}`),
        el('span', 'ms-mono', shortId(chunk.chunk_id)),
      );
      box.append(row);
      const pre = el('pre', 'ms-raw small');
      pre.textContent = chunk.text;
      box.append(pre);
      if (chunk.text_truncated) box.append(el('div', 'ms-muted ms-small', '片段文本显示已截断。'));
      chunkSection.append(box);
    }
    panel.append(chunkSection);
    const sources = (detail.sources ?? []).filter(source => {
      if (asset.asset_kind !== 'pdf') return true;
      const locatorPage = source.locator?.page;
      return locatorPage == null || locatorPage === page;
    });
    if (sources.length) {
      const sourceSection = el('div', 'ms-source-list');
      sourceSection.append(el('div', 'ms-panel-label', `来源定位（${sources.length}）`));
      for (const source of sources.slice(0, 24)) {
        const row = el('div', 'ms-source-row');
        row.append(
          badge(source.evidence_level, source.evidence_level === 'observed' ? 'ok' : 'warning'),
          el('span', 'ms-mono', shortId(source.source_id)),
          el('span', 'ms-muted ms-small', `${source.kind} · ${assetLocationLabel({ page_number: source.locator?.page, paragraph_index: source.locator?.paragraph, locator: source.locator }) || '原件'}`),
        );
        sourceSection.append(row);
      }
      panel.append(sourceSection);
    }
    return panel;
  }

  function paintPdf(detail, asset, state, root) {
    if (detail.preview_mode !== 'original' || !detail.original_base64) {
      const reason = detail.preview_mode === 'authorization_required'
        ? '外部引用尚未授权提取，无法读取真实现件。'
        : !asset.available
          ? `原件不可用（${asset.availability}），无法打开真实 PDF。`
          : 'Runtime 没有返回可预览的 PDF 原件字节。';
      paintExtractedFallback(detail, asset, root, reason);
      return;
    }
    if (detail.original_truncated) {
      paintExtractedFallback(detail, asset, root, 'PDF 原件超过 8 MB 预览上限，无法在应用内完整渲染。完整原件仍在 Vault 中，可查看提取文本与来源。');
      return;
    }
    const layout = el('div', 'ms-asset-split');
    const main = el('div', 'ms-pdf-main');
    const page = Math.max(1, Number(state.page) || 1);
    const zoom = Math.max(0.5, Math.min(2.5, Number(state.zoom) || 1));
    state.page = page;
    state.zoom = zoom;
    const bar = el('div', 'ms-pdf-bar');
    const prev = el('button', 'ms-tool-btn', '‹ 上一页');
    prev.type = 'button';
    prev.setAttribute('aria-label', '上一页');
    const next = el('button', 'ms-tool-btn', '下一页 ›');
    next.type = 'button';
    next.setAttribute('aria-label', '下一页');
    const pageInput = el('input', 'ms-page-input');
    pageInput.type = 'number';
    pageInput.min = '1';
    pageInput.setAttribute('aria-label', '跳到页码');
    pageInput.value = String(page);
    const totalLabel = el('span', 'ms-page-total', '/ ?');
    const zoomOut = el('button', 'ms-tool-btn', '−');
    zoomOut.type = 'button';
    zoomOut.setAttribute('aria-label', '缩小 PDF');
    const zoomLabel = el('span', 'ms-zoom-label', `${Math.round(zoom * 100)}%`);
    const zoomIn = el('button', 'ms-tool-btn', '+');
    zoomIn.type = 'button';
    zoomIn.setAttribute('aria-label', '放大 PDF');
    const fit = el('button', 'ms-tool-btn', '适应宽度');
    fit.type = 'button';
    bar.append(prev, next, el('span', 'ms-sep'), pageInput, totalLabel, el('span', 'ms-grow'), zoomOut, zoomLabel, zoomIn, fit);
    const stage = el('div', 'ms-pdf-stage');
    const canvas = el('canvas', 'ms-pdf-canvas');
    canvas.setAttribute('aria-label', `${asset.original_filename} PDF 页面`);
    stage.append(canvas);
    const overlay = el('div', 'ms-pdf-overlay', '正在加载 PDF…');
    stage.append(overlay);
    main.append(bar, stage);
    const sourceHost = el('div', 'ms-ocr-host');
    layout.append(main, sourceHost);
    root.append(layout);

    let pageCount = 0;
    let renderSeq = 0;
    const controller = createPdfDocumentController(detail.original_base64);
    pdfController = controller;

    function paintSource() {
      sourceHost.replaceChildren(renderSourcePanel(detail, asset, state.page));
    }
    function updatePager() {
      pageInput.max = String(pageCount || 1);
      pageInput.value = String(state.page);
      totalLabel.textContent = `/ ${pageCount || '?'}`;
      prev.disabled = state.page <= 1;
      next.disabled = !pageCount || state.page >= pageCount;
      zoomLabel.textContent = `${Math.round(state.zoom * 100)}%`;
    }
    async function renderCurrent() {
      const seq = ++renderSeq;
      overlay.hidden = false;
      overlay.textContent = '正在渲染 PDF 页面…';
      stage.classList.add('ms-loading');
      try {
        if (!pageCount) {
          pageCount = await controller.pageCount();
          state.page = Math.max(1, Math.min(pageCount, state.page));
        }
        const width = Math.max(240, stage.clientWidth - 48);
        const rendered = await controller.renderPageToCanvas(state.page, canvas, { width, zoom: state.zoom });
        if (seq !== renderSeq || destroyed) return;
        overlay.hidden = true;
        stage.classList.remove('ms-loading');
        updatePager();
        paintSource();
        void rendered;
      } catch (error) {
        if (seq !== renderSeq || destroyed) return;
        stage.classList.remove('ms-loading');
        overlay.hidden = false;
        overlay.textContent = `PDF 原件无法渲染：${readableError(error, '文件可能损坏或格式不受支持')}`;
        overlay.classList.add('ms-pdf-error');
        updatePager();
        paintSource();
      }
    }
    prev.addEventListener('click', () => {
      if (state.page <= 1) return;
      state.page -= 1;
      updatePager();
      void renderCurrent();
    });
    next.addEventListener('click', () => {
      if (pageCount && state.page >= pageCount) return;
      state.page += 1;
      pageInput.value = String(state.page);
      updatePager();
      void renderCurrent();
    });
    pageInput.addEventListener('change', () => {
      const target = Number.parseInt(pageInput.value, 10);
      if (!Number.isFinite(target)) { pageInput.value = String(state.page); return; }
      state.page = Math.max(1, Math.min(pageCount || 1, target));
      updatePager();
      void renderCurrent();
    });
    zoomOut.addEventListener('click', () => {
      state.zoom = Math.max(0.5, Math.round((state.zoom - 0.15) * 100) / 100);
      updatePager();
      void renderCurrent();
    });
    zoomIn.addEventListener('click', () => {
      state.zoom = Math.min(2.5, Math.round((state.zoom + 0.15) * 100) / 100);
      updatePager();
      void renderCurrent();
    });
    fit.addEventListener('click', () => {
      state.zoom = 1;
      updatePager();
      void renderCurrent();
    });

    updatePager();
    paintSource();
    void renderCurrent();
    applyFocus = focus => {
      if (!focus) return;
      const chunkPage = focus.page_number ?? (focus.chunk_id ? detail.chunks?.find(chunk => chunk.chunk_id === focus.chunk_id)?.page_number : null);
      if (chunkPage != null) state.page = Math.max(1, Math.min(pageCount || chunkPage, chunkPage));
      state.focus = focus;
      updatePager();
      void renderCurrent();
    };
    if (state.focus) {
      const chunkPage = state.focus.page_number ?? (state.focus.chunk_id ? detail.chunks?.find(chunk => chunk.chunk_id === state.focus.chunk_id)?.page_number : null);
      if (chunkPage != null) state.page = Math.max(1, chunkPage);
      updatePager();
      void renderCurrent();
    }
  }

  function paintImage(detail, asset, state, root) {
    if (detail.preview_mode !== 'original' || !detail.original_base64) {
      paintExtractedFallback(detail, asset, root, 'Runtime 没有返回可预览的图片原件字节。');
      return;
    }
    if (detail.original_truncated) {
      paintExtractedFallback(detail, asset, root, '图片原件超过 8 MB 预览上限，无法在应用内完整显示。');
      return;
    }
    const layout = el('div', 'ms-asset-split');
    const main = el('div', 'ms-image-main');
    const bar = el('div', 'ms-pdf-bar');
    const zoomOut = el('button', 'ms-tool-btn', '−');
    zoomOut.type = 'button';
    zoomOut.setAttribute('aria-label', '缩小图片');
    const zoomLabel = el('span', 'ms-zoom-label', `${Math.round(state.imageZoom * 100)}%`);
    const zoomIn = el('button', 'ms-tool-btn', '+');
    zoomIn.type = 'button';
    zoomIn.setAttribute('aria-label', '放大图片');
    const reset = el('button', 'ms-tool-btn', '适应窗口');
    reset.type = 'button';
    const dims = el('span', 'ms-muted ms-small');
    bar.append(el('span', 'ms-muted ms-small', '拖动查看 · 滚轮/按钮缩放'), el('span', 'ms-grow'), dims, zoomOut, zoomLabel, zoomIn, reset);
    const stage = el('div', 'ms-image-stage');
    const transform = el('div', 'ms-image-transform');
    const img = el('img', 'ms-image');
    img.src = dataUrl(detail.original_mime || asset.mime_type, detail.original_base64);
    img.alt = asset.original_filename || '图片原件';
    img.draggable = false;
    transform.append(img);
    stage.append(transform);
    main.append(bar, stage);
    const sourceHost = el('div', 'ms-ocr-host');
    layout.append(main, sourceHost);
    root.append(layout);
    sourceHost.replaceChildren(renderSourcePanel(detail, asset, null));

    const zoomValue = () => Math.max(0.25, Math.min(4, Number(state.imageZoom) || 1));
    const offsetValue = () => ({ x: Number(state.imageX) || 0, y: Number(state.imageY) || 0 });
    function applyTransform() {
      state.imageZoom = zoomValue();
      const offset = offsetValue();
      transform.style.transform = `translate(${offset.x}px, ${offset.y}px) scale(${state.imageZoom})`;
      zoomLabel.textContent = `${Math.round(state.imageZoom * 100)}%`;
    }
    img.addEventListener('load', () => {
      dims.textContent = `${img.naturalWidth} × ${img.naturalHeight}`;
    });
    img.addEventListener('error', () => {
      stage.replaceChildren(el('div', 'ms-state ms-error', '图片原件无法解码，可能已损坏或格式不受支持。'));
      stage.append(el('div', 'ms-muted ms-small', '仍可在右侧查看已保存的 OCR/视觉分析结果。'));
    });
    zoomIn.addEventListener('click', () => {
      state.imageZoom = Math.min(4, zoomValue() + 0.25);
      applyTransform();
    });
    zoomOut.addEventListener('click', () => {
      state.imageZoom = Math.max(0.25, zoomValue() - 0.25);
      applyTransform();
    });
    reset.addEventListener('click', () => {
      state.imageZoom = 1;
      state.imageX = 0;
      state.imageY = 0;
      applyTransform();
    });
    stage.addEventListener('wheel', event => {
      if (!event.ctrlKey && !event.metaKey) return;
      event.preventDefault();
      state.imageZoom = Math.max(0.25, Math.min(4, zoomValue() + (event.deltaY < 0 ? 0.15 : -0.15)));
      applyTransform();
    }, { passive: false });
    let drag = null;
    stage.addEventListener('pointerdown', event => {
      if (event.button !== 0) return;
      const offset = offsetValue();
      drag = { x: event.clientX, y: event.clientY, ox: offset.x, oy: offset.y };
      stage.setPointerCapture(event.pointerId);
      stage.classList.add('ms-dragging');
    });
    stage.addEventListener('pointermove', event => {
      if (!drag) return;
      state.imageX = drag.ox + event.clientX - drag.x;
      state.imageY = drag.oy + event.clientY - drag.y;
      applyTransform();
    });
    const endDrag = event => {
      if (!drag) return;
      drag = null;
      stage.classList.remove('ms-dragging');
      try { stage.releasePointerCapture(event.pointerId); } catch { /* pointer already released */ }
    };
    stage.addEventListener('pointerup', endDrag);
    stage.addEventListener('pointercancel', endDrag);
    applyTransform();
  }

  function paintDocx(detail, asset, root) {
    const wrap = el('div', 'ms-reader-doc');
    const eyebrow = el('div', 'ms-eyebrow', 'EXTRACTED CONTENT VIEW');
    const title = el('h1', 'ms-doc-title', asset.original_filename);
    const note = el('p', 'ms-muted ms-small', '提取内容视图：按 R4 提取顺序展示标题、段落与表格，不还原 Word 原始分页与版式。');
    wrap.append(eyebrow, title, note);
    const chunks = [...(detail.chunks ?? [])].sort((left, right) => (left.paragraph_index ?? left.chunk_index) - (right.paragraph_index ?? right.chunk_index));
    if (!chunks.length) {
      wrap.append(el('div', 'ms-state', asset.parse_status === 'metadata_only' ? 'DOCX 仅保存了元数据，没有可显示的提取文本。' : '没有可显示的 DOCX 提取文本。'));
    } else {
      const body = el('div', 'ms-docx-body');
      let table = null;
      let lastTableId = null;
      const flushTable = () => {
        if (table) { body.append(table); table = null; lastTableId = null; }
      };
      for (const chunk of chunks) {
        const locator = chunk.locator ?? {};
        const kind = locator.kind;
        const text = String(chunk.text ?? '');
        const selectedFocus = state.focus?.chunk_id && state.focus.chunk_id === chunk.chunk_id;
        if (kind === 'docx_heading') {
          flushTable();
          const style = String(locator.style ?? '').toLowerCase();
          const level = style.includes('1') || style === 'title' ? 2 : 3;
          const heading = el(`h${level}`, 'ms-docx-heading', text);
          heading.dataset.chunkId = chunk.chunk_id;
          if (selectedFocus) heading.classList.add('ms-chunk-selected');
          body.append(heading);
        } else if (kind === 'docx_table_row') {
          if (!table || lastTableId !== locator.table) {
            flushTable();
            table = el('table', 'ms-docx-table');
            lastTableId = locator.table;
          }
          const tr = el('tr');
          const cells = text.split(' | ');
          for (const cell of cells) {
            const td = el('td', undefined, cell);
            if ((locator.row ?? 0) === 0) td.classList.add('ms-docx-first-row');
            tr.append(td);
          }
          tr.dataset.chunkId = chunk.chunk_id;
          if (selectedFocus) tr.classList.add('ms-chunk-selected');
          table.append(tr);
        } else {
          flushTable();
          const p = el('p', 'ms-docx-paragraph', text);
          p.dataset.chunkId = chunk.chunk_id;
          if (selectedFocus) p.classList.add('ms-chunk-selected');
          body.append(p);
        }
      }
      flushTable();
      wrap.append(body);
    }
    if (detail.chunks_truncated) wrap.append(el('div', 'ms-banner ms-banner-warning', `仅显示前 ${chunks.length} / ${detail.chunks_total} 个提取片段。`));
    appendRelatedNodes(detail, root, wrap);
    root.append(wrap);
  }

  function paintText(detail, asset, root) {
    const wrap = el('div', 'ms-reader-doc ms-txt-doc');
    wrap.append(el('div', 'ms-eyebrow', 'PLAIN TEXT'));
    wrap.append(el('h1', 'ms-doc-title', asset.original_filename));
    const chunks = detail.chunks ?? [];
    const lineEntries = [];
    let lineNumber = 1;
    if (chunks.length) {
      for (const chunk of chunks) {
        const lines = String(chunk.text ?? '').split(/\r?\n/);
        for (const text of lines) {
          lineEntries.push({ line: lineNumber, text, chunkId: chunk.chunk_id });
          lineNumber += 1;
        }
      }
    } else if (detail.original_base64) {
      try {
        const raw = atob(detail.original_base64);
        const bytes = new Uint8Array(raw.length);
        for (let index = 0; index < raw.length; index += 1) bytes[index] = raw.charCodeAt(index);
        const decoded = new TextDecoder('utf-8', { fatal: false }).decode(bytes);
        for (const text of decoded.split(/\r?\n/)) {
          lineEntries.push({ line: lineNumber, text, chunkId: null });
          lineNumber += 1;
        }
      } catch { /* fall through to empty state */ }
    }
    const searchBar = el('div', 'ms-txt-search');
    const input = el('input', 'ms-input');
    input.type = 'search';
    input.placeholder = '在文本中查找…';
    input.setAttribute('aria-label', '在文本中查找');
    const count = el('span', 'ms-muted ms-small', `${lineEntries.length} 行`);
    searchBar.append(iconNode('search', { size: 14 }), input, count);
    wrap.append(searchBar);
    if (!lineEntries.length) {
      wrap.append(el('div', 'ms-state', '没有可显示的提取文本。'));
    } else {
      const viewer = el('div', 'ms-txt-lines');
      wrap.append(viewer);
      const renderLines = query => {
        viewer.replaceChildren();
        const needle = String(query ?? '').trim();
        const lower = needle.toLowerCase();
        let matches = 0;
        if (needle) count.textContent = `0 / ${lineEntries.length} 行`;
        else count.textContent = `${lineEntries.length} 行`;
        for (const entry of lineEntries) {
          const row = el('div', 'ms-txt-line');
          row.dataset.line = String(entry.line);
          const num = el('span', 'ms-txt-line-num', String(entry.line));
          const text = el('span', 'ms-txt-line-text');
          const content = entry.text;
          if (needle && content.toLowerCase().includes(lower)) {
            matches += 1;
            row.classList.add('ms-txt-line-hit');
            let cursor = 0;
            const contentLower = content.toLowerCase();
            while (cursor < content.length) {
              const found = contentLower.indexOf(lower, cursor);
              if (found < 0) {
                text.append(document.createTextNode(content.slice(cursor)));
                break;
              }
              if (found > cursor) text.append(document.createTextNode(content.slice(cursor, found)));
              const mark = el('mark', undefined, content.slice(found, found + needle.length));
              text.append(mark);
              cursor = found + needle.length;
            }
          } else {
            text.textContent = content;
          }
          row.append(num, text);
          viewer.append(row);
        }
        if (needle) count.textContent = `${matches} / ${lineEntries.length} 行匹配`;
        if (state.focus?.chunk_id) {
          const hit = viewer.querySelector(`[data-line]`);
          const targetChunk = lineEntries.find(entry => entry.chunkId === state.focus.chunk_id);
          if (targetChunk) viewer.querySelector(`[data-line="${targetChunk.line}"]`)?.scrollIntoView({ block: 'center' });
          else hit?.scrollIntoView({ block: 'nearest' });
        }
      };
      input.addEventListener('input', () => renderLines(input.value));
      renderLines('');
    }
    if (detail.chunks_truncated) wrap.append(el('div', 'ms-banner ms-banner-warning', '提取文本已按有界片段截断显示。'));
    appendRelatedNodes(detail, root, wrap);
    root.append(wrap);
  }

  function appendRelatedNodes(detail, root, container) {
    if (!detail.related_nodes?.length) return;
    const section = el('section', 'ms-related-section');
    section.append(el('div', 'ms-panel-label', `相关知识节点（${detail.related_nodes.length}）`));
    for (const item of detail.related_nodes) {
      const row = el('button', 'ms-panel-item');
      row.type = 'button';
      row.append(iconNode('fileText', { size: 15 }));
      const copy = el('div');
      copy.append(el('div', 'ms-item-title', item.title || item.path));
      copy.append(el('div', 'ms-item-desc', item.path));
      row.append(copy);
      row.addEventListener('click', () => ws.openNote(item.node_id));
      section.append(row);
    }
    container.append(section);
  }

  function paintExtractedFallback(detail, asset, root, reason) {
    const wrap = el('div', 'ms-asset-fallback');
    const box = el('div', 'ms-state ms-error');
    box.append(el('strong', undefined, '无法显示原件预览'), el('p', undefined, reason));
    wrap.append(box);
    const chunks = detail.chunks ?? [];
    if (chunks.length) {
      wrap.append(el('div', 'ms-panel-label', `提取内容视图（${detail.chunks_total ?? chunks.length} 个片段${detail.chunks_truncated ? '，已截断' : ''}）`));
      for (const chunk of chunks.slice(0, 200)) {
        const row = el('div', 'ms-chunk');
        row.dataset.chunkId = chunk.chunk_id;
        row.append(el('div', 'ms-meta-row', badge(chunk.origin, chunk.origin === 'extracted_text' ? 'muted' : 'warning'), el('span', 'ms-muted ms-small', assetLocationLabel(chunk))));
        const pre = el('pre', 'ms-raw small');
        pre.textContent = chunk.text;
        row.append(pre);
        wrap.append(row);
      }
    } else {
      wrap.append(el('div', 'ms-muted ms-small', '没有可显示的提取内容。'));
    }
    const analyses = detail.visual_analyses ?? [];
    if (analyses.length) {
      wrap.append(el('div', 'ms-panel-label', `模型派生结果（${analyses.length}）`));
      for (const analysis of analyses.slice(0, 24)) wrap.append(renderVisualRow(asset, analysis));
    }
    appendRelatedNodes(detail, root, wrap);
    root.append(wrap);
  }

  function paintAssetFooter(state, asset, detail, root) {
    const section = el('section', 'ms-asset-footer');
    const card = el('div', 'ms-asset-proposal');
    card.append(el('div', 'ms-panel-label', '根据资料生成知识提案'));
    const row = el('div', 'ms-row');
    const input = el('input', 'ms-input');
    input.type = 'text';
    input.placeholder = '可选：聚焦主题或关键词（只作为证据筛选，不改原件）';
    input.setAttribute('aria-label', '资料提案聚焦主题');
    input.value = state.proposalFocus || '';
    input.addEventListener('input', () => { state.proposalFocus = input.value; });
    const propose = el('button', 'button secondary small', state.proposalPending ? '正在生成提案…' : '生成知识提案');
    propose.type = 'button';
    propose.disabled = Boolean(ws.state.action) || Boolean(state.proposalPending) || !asset.chunk_count;
    propose.title = asset.chunk_count ? '只发送有界提取片段，生成的结果进入待审批提案，不会自动写入 Vault' : '只有包含提取片段的资料才能生成知识提案';
    propose.addEventListener('click', () => ws.proposeAsset(asset.asset_id, input.value.trim()));
    if (state.proposalPending) input.disabled = true;
    row.append(input, propose);
    card.append(row);
    card.append(el('p', 'ms-muted ms-small', '模型只能通过 Organizer 产生待审批提案；证据引用由宿主绑定到真实 Source/片段，提交仍由 Commit Authority 完成。'));
    if (detail.metadata && typeof detail.metadata === 'object') {
      const rows = [];
      if (detail.metadata.page_count != null) rows.push(`PDF 页数 ${detail.metadata.page_count}`);
      if (detail.metadata.width != null) rows.push(`图片 ${detail.metadata.width} × ${detail.metadata.height}（${detail.metadata.format ?? '-'}）`);
      if (detail.metadata.tables != null) rows.push(`DOCX 段落 ${detail.metadata.paragraphs ?? '-'} · 表格 ${detail.metadata.tables ?? '-'}`);
      if (detail.metadata.encoding) rows.push(`编码 ${detail.metadata.encoding}`);
      if (rows.length) card.append(el('p', 'ms-muted ms-small', rows.join(' · ')));
    }
    if (detail.sources?.length || detail.related_nodes?.length) {
      card.append(el('p', 'ms-muted ms-small', `来源 ${detail.sources?.length ?? 0} · 相关知识 ${detail.related_nodes?.length ?? 0} · 片段 ${detail.chunks_total ?? 0}`));
    }
    section.append(card);
    root.append(section);
  }

  paint();

  return {
    destroy() {
      destroyed = true;
      if (pdfController) { void pdfController.destroy(); pdfController = null; }
    },
    applyFocus(focus) {
      state.focus = focus;
      applyFocus?.(focus);
    },
    refresh() { paint(); },
  };
}