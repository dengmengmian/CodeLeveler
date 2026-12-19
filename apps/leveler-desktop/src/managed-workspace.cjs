const { randomUUID } = require('node:crypto');
const { lstatSync, readFileSync, realpathSync, renameSync, rmSync, statSync, writeFileSync } = require('node:fs');
const path = require('node:path');

function readBase(file, fallback) {
  let saved;
  try {
    saved = readFileSync(file, 'utf8');
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
    return { path: fallback, custom: false };
  }
  const base = JSON.parse(saved)?.path;
  if (typeof base !== 'string' || !path.isAbsolute(base)) throw new Error('工作目录设置无效，请重置为系统默认位置');
  return { path: base, custom: true };
}

function canonicalDirectory(directory) {
  const resolved = realpathSync(directory);
  if (!statSync(resolved).isDirectory()) throw new Error('路径不是文件夹');
  return resolved;
}

function saveBase(file, directory) {
  const base = canonicalDirectory(directory);
  const temp = `${file}.${randomUUID()}.tmp`;
  try {
    writeFileSync(temp, JSON.stringify({ path: base }), { flag: 'wx', mode: 0o600 });
    renameSync(temp, file);
  } finally {
    rmSync(temp, { force: true });
  }
  return { path: base, custom: true };
}

function existingManagedDirectory(directory) {
  try {
    const resolved = canonicalDirectory(directory);
    // A persisted root is canonical. Compare namespaced forms so Rust's
    // Windows canonical path and Electron's ordinary drive path agree.
    if (!path.relative(path.toNamespacedPath(directory), path.toNamespacedPath(resolved))) return resolved;
  } catch {
    // Missing or inaccessible directories grant no file access.
  }
  throw new Error('会话工作目录无法访问');
}

function ownedRoot(directory, sessionId) {
  if (!/^[a-z0-9-]+$/i.test(sessionId) || path.basename(directory) !== `chat-${sessionId}`) {
    throw new Error('会话工作目录标识无效');
  }
  const root = existingManagedDirectory(directory);
  const marker = lstatSync(path.join(root, `.leveler-workspace-${sessionId}`), { throwIfNoEntry: false });
  if (!marker?.isFile()) throw new Error('会话工作目录无法访问');
  return root;
}

module.exports = { readBase, saveBase, existingManagedDirectory, ownedRoot };
