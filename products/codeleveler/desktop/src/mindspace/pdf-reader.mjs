// Real PDF.js controller. It decodes the bounded original bytes delivered by
// ReadMindSpaceAsset or WorkspaceFiles and renders genuine PDF pages into a canvas; it never
// fabricates page content from extracted chunks.
import * as pdfjsLib from '../../node_modules/pdfjs-dist/build/pdf.mjs';

const base = new URL('../../node_modules/pdfjs-dist/', import.meta.url);
pdfjsLib.GlobalWorkerOptions.workerSrc = new URL('build/pdf.worker.mjs', base).href;
const CMAP_URL = new URL('cmaps/', base).href;
const STANDARD_FONTS_URL = new URL('standard_fonts/', base).href;
const WASM_URL = new URL('wasm/', base).href;
const ICC_URL = new URL('iccs/', base).href;

export const PDFJS_VERSION = pdfjsLib.version;

export function decodeBase64Bytes(base64) {
  const raw = atob(String(base64 ?? ''));
  const bytes = new Uint8Array(raw.length);
  for (let index = 0; index < raw.length; index += 1) bytes[index] = raw.charCodeAt(index);
  return bytes;
}

/**
 * Create one document controller for a PDF asset original. Loading, page
 * render cancellation and teardown stay inside this module.
 */
export function createPdfDocumentController(base64) {
  let loadingTask = null;
  let document = null;
  let renderTask = null;
  let destroyed = false;

  async function open() {
    if (document) return document;
    const bytes = decodeBase64Bytes(base64);
    loadingTask = pdfjsLib.getDocument({
      data: bytes,
      cMapUrl: CMAP_URL,
      cMapPacked: true,
      standardFontDataUrl: STANDARD_FONTS_URL,
      wasmUrl: WASM_URL,
      iccUrl: ICC_URL,
      useSystemFonts: true,
      isEvalSupported: false,
      disableAutoFetch: true,
      disableStream: true,
      verbosity: 0,
    });
    document = await loadingTask.promise;
    if (destroyed) {
      const task = loadingTask;
      loadingTask = null;
      document = null;
      if (task) await task.destroy().catch(() => {});
      throw new Error('PDF 预览已关闭');
    }
    return document;
  }

  return {
    async pageCount() {
      const pdf = await open();
      return pdf.numPages;
    },
    async renderPageToCanvas(pageNumber, canvas, { width = 0, zoom = 1, maxPixels = Infinity } = {}) {
      const pdf = await open();
      const pageIndex = Math.max(1, Math.min(pdf.numPages, Number(pageNumber) || 1));
      const page = await pdf.getPage(pageIndex);
      const baseViewport = page.getViewport({ scale: 1 });
      const available = Math.max(240, Number(width) || baseViewport.width);
      const fitScale = available / baseViewport.width;
      const ratio = Math.min(2, Math.max(1, window.devicePixelRatio || 1));
      const viewport = page.getViewport({ scale: fitScale * zoom * ratio });
      const pixels = viewport.width * viewport.height;
      if (!Number.isFinite(pixels) || pixels > maxPixels) throw new Error('PDF 页面尺寸过大');
      const cssWidth = Math.max(1, Math.floor(viewport.width / ratio));
      const cssHeight = Math.max(1, Math.floor(viewport.height / ratio));
      canvas.width = Math.max(1, Math.floor(viewport.width));
      canvas.height = Math.max(1, Math.floor(viewport.height));
      canvas.style.width = `${cssWidth}px`;
      canvas.style.height = `${cssHeight}px`;
      if (renderTask) {
        renderTask.cancel();
        renderTask = null;
        await new Promise(resolve => setTimeout(resolve, 0));
      }
      const context = canvas.getContext('2d', { alpha: false });
      renderTask = page.render({ canvas, canvasContext: context, viewport });
      try {
        await renderTask.promise;
        await page.cleanup();
        return { page: pageIndex, width: cssWidth, height: cssHeight };
      } catch (error) {
        if (error?.name === 'RenderingCancelledException' || error?.name === 'AbortException') return null;
        throw error;
      } finally {
        renderTask = null;
      }
    },
    async destroy() {
      destroyed = true;
      if (renderTask) {
        try { renderTask.cancel(); } catch { /* already settled */ }
        renderTask = null;
      }
      const pdf = document;
      document = null;
      if (pdf && typeof pdf.cleanup === 'function') {
        await pdf.cleanup().catch(() => {});
      }
      const task = loadingTask;
      loadingTask = null;
      if (task) await task.destroy().catch(() => {});
    },
  };
}