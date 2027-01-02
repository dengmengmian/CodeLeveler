// @generated-by docs/dev/desktop-s1-s4/split.mjs
// Sections: attachments.
// Factory with explicit live-binding accessors passed through `deps`.
import { attachmentErrorPresentation } from './presentation.mjs';
import { uploadDraft, reconcileUploadReply } from './state.mjs';
import { fileIcon } from './icons.mjs';
import { el, iconNode } from './ui.mjs';
export function createAttachmentsModule(deps) {
/* ------------------------------------------------------------- attachments */

function renderAttachments() {
  const list = deps.$('attachment-chips');
  const items = deps.attachments();
  list.hidden = !items.length;
  list.replaceChildren();
  for (const item of items) {
    const chip = el('div', 'attachment-chip');
    chip.dataset.attachmentStatus = item.status;
    const status = {
      uploading: '选择 / 上传中…', queued: '正在处理…', unknown: '上传结果未知', failed: '上传失败',
      ready: item.attachment?.kind === 'image' ? '已上传' : '已上传 · 当前不能发送给模型',
    }[item.status];
    // An unknown outcome may still have uploaded successfully. Showing the
    // definite failure wording here would claim a result nobody observed.
    const problem = item.status === 'unknown' ? null : item.error?.message ? attachmentErrorPresentation(item.error) : null;
    const name = item.attachment?.name ?? '附件';
    const icon = el('span', 'attachment-icon');
    icon.append(fileIcon(name));
    const body = el('span', 'attachment-body');
    body.append(el('span', 'attachment-name', name), el('small', undefined, problem?.label ?? status));
    const actions = el('span', 'attachment-actions');
    chip.append(icon, body, actions);
    if (item.status === 'unknown' && item.import_id) {
      const discard = el('button', 'attachment-action', '放弃等待');
      discard.type = 'button';
      discard.title = '只放弃本地等待，不会取消 Runtime 上传';
      discard.addEventListener('click', () => deps.action(async () => {
        const id = deps.current.session.id;
        const ownerKey = deps.draftKey();
        const result = await deps.api.discardUpload(id, item.import_id);
        if (!result?.ok) throw new Error('未能放弃本地等待');
        deps.attachmentDrafts.set(ownerKey, uploadDraft(deps.attachmentDrafts.get(ownerKey) ?? [], { remove: item.key }));
        renderAttachments();
      }));
      actions.append(discard);
    }
    if (['unknown', 'failed'].includes(item.status)) {
      const retry = el('button', 'attachment-action', item.status === 'unknown' ? '重试原上传' : '重新选择');
      retry.type = 'button';
      retry.addEventListener('click', () => uploadAttachment(item));
      actions.append(retry);
    }
    if (!['queued', 'unknown', 'uploading'].includes(item.status)) {
      const remove = el('button', 'attachment-remove');
      remove.type = 'button';
      remove.setAttribute('aria-label', '移除附件草稿');
      remove.append(iconNode('close', { size: 12 }));
      remove.addEventListener('click', () => {
        deps.attachmentDrafts.set(deps.draftKey(), uploadDraft(deps.attachments(), { remove: item.attachment?.id ?? item.key }));
        renderAttachments();
      });
      actions.append(remove);
    }
    list.append(chip);
  }
  deps.controls();
  deps.renderSummary();
}

async function uploadAttachment(previous = null, pasted = null) {
  if (deps.agentDrilldown) { deps.composerError('子 Agent 续聊暂不支持附件'); return; }
  deps.composerError('');
  await deps.action(async () => {
    if (!deps.current) await deps.createTask();
    deps.uploadingKey = previous?.key ?? crypto.randomUUID();
    const key = deps.uploadingKey;
    const sessionId = deps.current.session.id;
    const ownerKey = deps.draftKey();
    const receiving = { sessionId, key, events: [] };
    deps.attachmentEarly = receiving;
    deps.attachmentDrafts.set(ownerKey, uploadDraft(deps.attachmentDrafts.get(ownerKey) ?? [], {
      status: 'uploading', key, import_id: previous?.status === 'unknown' ? previous.import_id : undefined,
    }));
    renderAttachments();
    try {
      const rawResult = pasted
        ? await deps.api.pasteAttachment({ sessionId, name: pasted.name, data_base64: pasted.data_base64 })
        : await deps.api.chooseAttachment(sessionId);
      if (rawResult && typeof rawResult === 'object' && Object.hasOwn(rawResult, '__levelerIpcError')) {
        const info = rawResult.__levelerIpcError ?? {};
        const structured = new Error(String(info.message ?? '无法读取或上传附件'));
        for (const field of ['kind', 'code', 'state', 'nextStep']) {
          if (info[field] !== undefined && info[field] !== null) structured[field] = info[field];
        }
        throw structured;
      }
      const result = rawResult;
      const draft = deps.attachmentDrafts.get(ownerKey) ?? [];
      const next = result.status === 'cancelled' ? uploadDraft(draft, { remove: key }) : reconcileUploadReply(draft, { ...result, key }, receiving.events);
      deps.attachmentDrafts.set(ownerKey, next);
      renderAttachments();
    } catch (error) {
      deps.attachmentDrafts.set(ownerKey, uploadDraft(deps.attachmentDrafts.get(ownerKey) ?? [], { status: 'failed', key, error: { message: error.message, ...(error?.code ? { code: error.code } : {}) } }));
      renderAttachments();
    } finally {
      if (deps.attachmentEarly === receiving) deps.attachmentEarly = null;
      deps.uploadingKey = null;
    }
  }, { onError: deps.composerError, clearGlobal: false });
}

function fileBase64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result ?? '');
      const comma = result.indexOf(',');
      if (comma < 0) { reject(new Error('无法读取粘贴的图片')); return; }
      resolve(result.slice(comma + 1));
    };
    reader.onerror = () => reject(new Error('无法读取粘贴的图片'));
    reader.readAsDataURL(file);
  });
}

/** The paste path accepts image bytes only; Main decodes and re-checks them. */
function installPasteImages() {
  deps.$('message').addEventListener('paste', event => {
    const files = [...(event.clipboardData?.items ?? [])]
      .filter(item => item.kind === 'file' && String(item.type).startsWith('image/'))
      .map(item => item.getAsFile())
      .filter(Boolean);
    if (!files.length) {
      // Windows hands an image clipboard to the renderer as an empty
      // clipboardData. Main is the clipboard authority, so fetch the image
      // bytes there; a text/HTML paste keeps its normal path.
      if ([...(event.clipboardData?.types ?? [])].length) return;
      event.preventDefault();
      if (deps.loading || deps.uncertain || deps.uploadPending()) { deps.composerError('请先处理当前未完成操作'); return; }
      void (async () => {
        try {
          const image = await deps.api.clipboardImage();
          if (image) await uploadAttachment(null, image);
        } catch (error) {
          deps.composerError(`粘贴图片失败：${error.message}`);
        }
      })();
      return;
    }
    event.preventDefault();
    if (deps.loading || deps.uncertain || deps.uploadPending()) { deps.composerError('请先处理当前未完成操作'); return; }
    if (files.length > 16) { deps.composerError('一次最多添加 16 张图片'); return; }
    void (async () => {
      for (const [index, file] of files.entries()) {
        try {
          const data = await fileBase64(file);
          const extension = String(file.type).split('/')[1]?.replace('jpeg', 'jpg') ?? 'png';
          await uploadAttachment(null, { name: file.name || `粘贴图片-${index + 1}.${extension}`, data_base64: data });
        } catch (error) {
          deps.composerError(`粘贴图片失败：${error.message}`);
        }
      }
    })();
  });
}

/** A real file drag from Finder lands here as bytes, exactly like a paste.
 *  The page can read the File it was given; it never learns a filesystem path
 *  and Main re-validates the image before the Runtime sees it. */
function installDropImages() {
  const card = deps.$('composer-card');
  let depth = 0;
  const hasFiles = event => [...(event.dataTransfer?.types ?? [])].includes('Files');
  const clear = () => {
    depth = 0;
    card.classList.remove('drop-target');
    deps.$('drop-hint').setAttribute('aria-hidden', 'true');
  };
  const show = () => {
    card.classList.add('drop-target');
    deps.$('drop-hint').setAttribute('aria-hidden', 'false');
  };
  card.addEventListener('dragenter', event => {
    if (!hasFiles(event)) return;
    event.preventDefault();
    depth += 1;
    show();
  });
  card.addEventListener('dragover', event => {
    if (!hasFiles(event)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = 'copy';
    show();
  });
  card.addEventListener('dragleave', event => {
    if (!hasFiles(event)) return;
    event.preventDefault();
    depth = Math.max(0, depth - 1);
    if (depth === 0) clear();
  });
  card.addEventListener('drop', event => {
    if (!hasFiles(event)) return;
    event.preventDefault();
    clear();
    const files = [...(event.dataTransfer?.files ?? [])];
    // A directory arrives with no usable File list (or an empty placeholder);
    // silently doing nothing looks like a broken drop. Name the refusal.
    const entries = [...(event.dataTransfer?.items ?? [])]
      .map(item => { try { return item.webkitGetAsEntry?.() ?? null; } catch { return null; } })
      .filter(Boolean);
    const directories = entries.filter(entry => entry.isDirectory).length;
    if (directories && !files.some(file => String(file.type).startsWith('image/'))) {
      deps.composerError('不支持拖入文件夹；请拖入图片文件');
      return;
    }
    if (!files.length) {
      deps.composerError('仅支持拖入 PNG、JPEG、GIF 或 WebP 图片；普通文件请从工作区文件中引用');
      return;
    }
    if (deps.loading || deps.uncertain || deps.uploadPending()) { deps.composerError('请先处理当前未完成操作'); return; }
    if (files.length > 16) { deps.composerError('一次最多添加 16 张图片'); return; }
    const images = files.filter(file => String(file.type).startsWith('image/'));
    const empties = files.filter(file => !file.type && file.size === 0);
    if (empties.length && !images.length) { deps.composerError('不支持拖入文件夹；请拖入图片文件'); return; }
    if (images.length !== files.length) {
      deps.composerError(images.length
        ? `已添加 ${images.length} 张图片；其他文件请从工作区文件中引用`
        : '仅支持拖入 PNG、JPEG、GIF 或 WebP 图片；普通文件请从工作区文件中引用');
    }
    if (!images.length) return;
    void (async () => {
      for (const [index, file] of images.entries()) {
        try {
          const data = await fileBase64(file);
          const extension = String(file.type).split('/')[1]?.replace('jpeg', 'jpg') ?? 'png';
          await uploadAttachment(null, { name: file.name || `拖入图片-${index + 1}.${extension}`, data_base64: data });
        } catch (error) {
          deps.composerError(`拖入图片失败：${error.message}`);
        }
      }
    })();
  });
  // A drop outside the composer must not navigate the window to the file.
  document.addEventListener('dragover', event => {
    if (hasFiles(event)) event.preventDefault();
  });
  document.addEventListener('drop', event => {
    if (hasFiles(event)) event.preventDefault();
  });
}
  return {
    renderAttachments,
    uploadAttachment,
    fileBase64,
    installPasteImages,
    installDropImages,
  };
}