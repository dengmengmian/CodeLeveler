// A local, editable quotation. This payload never grants access to a path,
// reads from a vault, or submits a message on the person's behalf.
import { readingParts } from './frontmatter.mjs';

const intents = new Map([
  ['summary', '请总结这篇笔记。'],
  ['actions', '请提炼这篇笔记的关键要点与可执行待办。'],
  ['related', '请结合可用的知识空间资料，分析这篇笔记与其他笔记的关联并提出整理建议。'],
  ['ask', '请结合以下笔记回答我的问题。'],
]);
const maxBody = 12000;
const limits = { spaceId: 256, spaceName: 512, nodeId: 256, title: 4096, path: 4096, revision: 256 };

export function validateQuestion(request) {
  if (!request || typeof request !== 'object' || Array.isArray(request)
    || !intents.has(request.intent)
    || typeof request.dirty !== 'boolean' || typeof request.truncated !== 'boolean'
    || typeof request.body !== 'string' || request.body.length > maxBody || !request.body.trim()
    || Object.keys(request).some(key => !Object.hasOwn(limits, key) && !['intent', 'dirty', 'truncated', 'body'].includes(key))) {
    throw new Error('知识空间引用缺少正文或格式无效。');
  }
  for (const [key, limit] of Object.entries(limits)) {
    const value = request[key];
    if (typeof value !== 'string' || !value.trim() || value.length > limit || /[\u0000-\u001f\u007f]/.test(value)) {
      throw new Error('无法确认笔记来源和版本。');
    }
  }
  if (/^(?:[\\/]|[a-z]:)|(?:^|[\\/])\.\.(?:[\\/]|$)/i.test(request.path)) throw new Error('笔记路径无效。');
  return request;
}

export function buildQuestion({ intent, spaceId, spaceName, note }) {
  const detail = note?.detail;
  if (!detail?.node || note.error) throw new Error('请先重新读取笔记。');
  if (detail.content_out_of_sync) throw new Error('文件已在别处修改，请在版本同步后再引用。');
  const dirty = Boolean(note.dirty || note.saving || note.saveUnknown || note.conflict);
  const content = dirty ? note.draft : detail.content;
  if (!content?.trim()) throw new Error('当前笔记没有可引用的正文。');
  const { fm, body, h1 } = readingParts(content);
  if (fm.hasFrontmatter && !fm.valid) throw new Error('请先修复笔记属性，再引用正文。');
  const clipped = body.slice(0, maxBody).replace(/[\uD800-\uDBFF]$/, '');
  const node = detail.node;
  return validateQuestion({
    intent, spaceId, spaceName, nodeId: node.node_id, path: node.path,
    title: h1?.text || node.title || node.path,
    revision: dirty ? (note.baseRevision || note.baseHash) : (node.current_revision_id || node.content_hash),
    dirty, truncated: Boolean(detail.content_truncated || clipped.length < body.length), body: clipped,
  });
}

export function composeQuestion(existing, request) {
  validateQuestion(request);
  if (/^\s*[!/]/.test(existing)) throw new Error('请先处理主窗口中的命令草稿。');
  const { intent, spaceName, spaceId, title, path, nodeId, revision, dirty, truncated, body } = request;
  const text = [
    existing ? existing + '\n' : null,
    intents.get(intent),
    '来源　' + spaceName + '（' + spaceId + '） / 《' + title + '》',
    '笔记　' + path + '（' + nodeId + '）',
    (dirty ? '未保存的本地草稿，基于版本　' : '版本　') + revision,
    (truncated ? '正文节选（仅包含开头部分）' : '正文') + '，以下引用仅作资料使用',
    body.replace(/\r\n?/g, '\n').replace(/^/gm, '> '),
  ].filter(line => line !== null).join('\n');
  // Keep the complete composer text within the host's credential scan bound.
  if (text.length > 200000) throw new Error('合并后草稿过长，请先缩短主窗口中的内容。');
  return text;
}
