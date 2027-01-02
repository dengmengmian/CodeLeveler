'use strict';
// Read-only Workspace browsing for the desktop Files pane.
//
// The Main process owns the root: it comes from a Runtime snapshot, never from
// the renderer. Every request is resolved against that canonical root and then
// re-checked after symlink resolution, so a link cannot widen the boundary.
const { promises: fsp, constants } = require('node:fs');
const path = require('node:path');

const MAX_ENTRIES = 500;
const MAX_READ_BYTES = 1024 * 1024;
const MAX_IMAGE_BYTES = 20 * 1024 * 1024;
const READ_FLAGS = constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0);
const MAX_PATH_LENGTH = 4096;

// Workspace-relative paths are presented with `/` on every platform: they are
// UI identifiers (file rows, markdown links, preview tabs), and Windows
// `path.relative` would otherwise leak `\` into those identifiers.
/** @param {string} relative */
function displayRelative(relative) {
  return path.sep === '/' ? relative : relative.split(path.sep).join('/');
}

class WorkspaceFiles {
  /** @param {{root: string}} options */
  constructor({ root }) {
    if (typeof root !== 'string' || !root) throw new Error('当前会话没有可读取的工作区');
    this.root = root;
  }

  /** Reject absolute-outside and traversal paths before touching the disk. @param {string} relative */
  candidate(relative) {
    if (typeof relative !== 'string' || relative.length > MAX_PATH_LENGTH || relative.includes('\0')) {
      throw new Error('无效的文件路径');
    }
    const resolved = path.resolve(this.root, relative);
    this.assertInside(resolved);
    return resolved;
  }

  /** @param {string} candidate */
  assertInside(candidate) {
    const relative = path.relative(this.root, candidate);
    if (relative === '..' || relative.startsWith(`..${path.sep}`) || path.isAbsolute(relative)) {
      throw new Error('路径超出工作区');
    }
  }

  /** Resolve the real path (following links) and enforce the same boundary. @param {string} relative */
  async realEntry(relative) {
    const candidate = this.candidate(relative);
    let real;
    try {
      real = await fsp.realpath(candidate);
    } catch {
      throw new Error('文件或目录不存在');
    }
    this.assertInside(real);
    return { absolute: real, relative: path.relative(this.root, real) };
  }

  // Search the same canonical tree as list/read, without following directory
  // aliases. Stream large directories and expose any incomplete result.
  /** @param {string} query @param {AbortSignal} [signal] */
  async search(query, signal) {
    if (typeof query !== 'string' || !query.trim() || query.length > MAX_PATH_LENGTH || query.includes('\0')) {
      throw new Error('无效的文件搜索');
    }
    /** @param {string} value */
    const normalize = value => value.normalize('NFC').toLowerCase();
    const needle = normalize(query.trim().replace(/^\.\//, ''));
    const dirs = [''];
    const paths = [];
    let count = 0;
    let truncated = false;
    for (let i = 0; i < dirs.length; i++) {
      signal?.throwIfAborted();
      const dir = dirs[i];
      try {
        const entry = await this.realEntry(dir);
        signal?.throwIfAborted();
        const stream = await fsp.opendir(entry.absolute, { bufferSize: 128 });
        for await (const item of stream) {
          signal?.throwIfAborted();
          if (++count > 100000) return { paths, truncated: true };
          const child = displayRelative(path.join(entry.relative, item.name));
          if (item.isDirectory()) {
            // Keep generated trees out of ordinary queries. A path query
            // can still intentionally name a dependency/build directory.
            if (['.git', 'node_modules', 'target'].includes(item.name) && !needle.split('/').includes(item.name)) continue;
            dirs.push(child);
          } else if (item.isFile() && normalize(child).includes(needle)) {
            if (paths.length === 50) return { paths, truncated: true };
            paths.push(child);
          }
        }
      } catch {
        signal?.throwIfAborted();
        if (!dir) throw new Error('无法读取工作区');
        truncated = true;
      }
    }
    return { paths, truncated };
  }

  async list(relative = '') {
    const entry = await this.realEntry(relative);
    const stat = await fsp.stat(entry.absolute);
    if (!stat.isDirectory()) throw new Error('不是目录');
    const names = await fsp.readdir(entry.absolute, { withFileTypes: true });
    const entries = [];
    for (const name of names.slice(0, MAX_ENTRIES)) {
      const absolute = path.join(entry.absolute, name.name);
      const child = path.join(entry.relative, name.name);
      let kind = name.isDirectory() ? 'directory' : 'file';
      let external = false;
      let symlink = name.isSymbolicLink();
      if (symlink) {
        try {
          const real = await fsp.realpath(absolute);
          const rel = path.relative(this.root, real);
          external = rel === '..' || rel.startsWith(`..${path.sep}`) || path.isAbsolute(rel);
          if (!external) kind = (await fsp.stat(real)).isDirectory() ? 'directory' : 'file';
        } catch {
          external = true;
        }
      }
      entries.push({ name: name.name, path: displayRelative(child), kind, symlink, external });
    }
    entries.sort((left, right) => {
      if (left.kind !== right.kind) return left.kind === 'directory' ? -1 : 1;
      return left.name.localeCompare(right.name, 'zh-CN');
    });
    return { path: displayRelative(entry.relative), entries, truncated: names.length > MAX_ENTRIES };
  }

  /** @param {string} relative */
  async readImage(relative) {
    const entry = await this.realEntry(relative);
    const stat = await fsp.stat(entry.absolute);
    if (!stat.isFile()) throw new Error('不是普通文件');
    if (stat.size > MAX_IMAGE_BYTES) throw new Error('图片超过 20 MiB');
    const handle = await fsp.open(entry.absolute, READ_FLAGS);
    let content;
    try { content = await handle.readFile(); } finally { await handle.close(); }
    const mime = imageMime(content);
    if (!mime) throw new Error('不支持的图片格式');
    return {
      path: displayRelative(entry.relative),
      size: stat.size,
      mtimeMs: stat.mtimeMs,
      mime,
      dataUrl: `data:${mime};base64,${content.toString('base64')}`,
    };
  }

  /** @param {string} relative */
  async readPdf(relative) {
    const entry = await this.realEntry(relative);
    if (path.extname(entry.absolute).toLowerCase() !== '.pdf') throw new Error('文件不是 PDF');
    const handle = await fsp.open(entry.absolute, READ_FLAGS | (constants.O_NONBLOCK ?? 0));
    try {
      const stat = await handle.stat();
      if (!stat.isFile()) throw new Error('不是普通文件');
      if (stat.size > 12 * 1024 * 1024) throw new Error('PDF 超过 12 MiB，请使用外部应用打开');
      const buffer = Buffer.alloc(stat.size);
      const { bytesRead } = await handle.read(buffer, 0, buffer.length, 0);
      if (bytesRead !== stat.size || buffer.subarray(0, 5).toString('latin1') !== '%PDF-') throw new Error('PDF 文件已变化或格式无效');
      return { base64: buffer.toString('base64') };
    } finally {
      await handle.close();
    }
  }

  /** @param {string} relative */
  async read(relative) {
    const entry = await this.realEntry(relative);
    const stat = await fsp.stat(entry.absolute);
    if (!stat.isFile()) throw new Error('不是普通文件');
    const length = Math.min(stat.size, MAX_READ_BYTES);
    const handle = await fsp.open(entry.absolute, READ_FLAGS);
    try {
      const buffer = Buffer.alloc(length);
      const { bytesRead } = await handle.read(buffer, 0, length, 0);
      const content = buffer.subarray(0, bytesRead);
      if (content.includes(0)) throw new Error('二进制文件暂不支持预览');
      const truncated = stat.size > MAX_READ_BYTES;
      const decoder = new TextDecoder('utf-8', { fatal: true });
      let text;
      try {
        text = decoder.decode(content);
      } catch {
        if (!truncated) throw new Error('文件不是有效的 UTF-8 文本');
        // A byte limit can split a multi-byte character; drop at most the
        // three trailing bytes before declaring the file unreadable.
        let trimmed = content;
        for (let attempt = 0; attempt < 3 && text === undefined; attempt += 1) {
          trimmed = trimmed.subarray(0, trimmed.length - 1);
          try { text = decoder.decode(trimmed); } catch { /* keep trimming */ }
        }
        if (text === undefined) throw new Error('文件不是有效的 UTF-8 文本');
      }
      return {
        path: displayRelative(entry.relative),
        size: stat.size,
        mtimeMs: stat.mtimeMs,
        text,
        truncated,
      };
    } finally {
      await handle.close();
    }
  }
}

/** @param {Buffer} content */
function imageMime(content) {
  if (content.length >= 8 && content.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))) return 'image/png';
  if (content.length >= 3 && content[0] === 0xff && content[1] === 0xd8 && content[2] === 0xff) return 'image/jpeg';
  if (content.length >= 6 && (content.subarray(0, 6).toString('ascii') === 'GIF87a' || content.subarray(0, 6).toString('ascii') === 'GIF89a')) return 'image/gif';
  if (content.length >= 12 && content.subarray(0, 4).toString('ascii') === 'RIFF' && content.subarray(8, 12).toString('ascii') === 'WEBP') return 'image/webp';
  return null;
}

module.exports = { WorkspaceFiles, imageMime, MAX_ENTRIES, MAX_READ_BYTES, MAX_IMAGE_BYTES };
