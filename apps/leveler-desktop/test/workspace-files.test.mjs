import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, symlink, rm, realpath } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const { WorkspaceFiles, MAX_READ_BYTES } = require('../src/workspace-files.cjs');

// A directory link is the vector Windows actually exposes to a standard user:
// junctions need no SeCreateSymbolicLinkPrivilege. On POSIX the equivalent is
// a directory symlink. Both must resolve outside the workspace and be refused.
async function linkDirectory(target, link) {
  await symlink(target, link, process.platform === 'win32' ? 'junction' : 'dir');
}

async function fixture() {
  const temporary = await mkdtemp(path.join(os.tmpdir(), 'leveler-files-'));
  const root = path.join(temporary, 'workspace');
  await mkdir(root);
  await mkdir(path.join(root, 'src', 'nested'), { recursive: true });
  await mkdir(path.join(root, 'empty'));
  await writeFile(path.join(root, 'README.md'), '# 标题\n\n真实内容\n');
  await writeFile(path.join(root, 'src', 'main.js'), 'export const value = 1;\n');
  await writeFile(path.join(root, 'src', 'nested', '中文 文件名.txt'), '含空格和中文\n');
  await writeFile(path.join(root, 'binary.bin'), Buffer.from([0, 1, 2, 3]));
  await writeFile(path.join(root, 'large.txt'), 'x'.repeat(MAX_READ_BYTES + 32));
  const outside = path.join(temporary, 'outside');
  await mkdir(outside);
  await writeFile(path.join(outside, 'outside.txt'), 'outside\n');
  await linkDirectory(outside, path.join(root, 'escape-link'));
  await linkDirectory(path.join(root, 'src'), path.join(root, 'inside-link'));
  return { temporary, root: await realpath(root), outside };
}

test('workspace files list directories first and read real UTF-8 content', async () => {
  const { temporary, root } = await fixture();
  try {
    const files = new WorkspaceFiles({ root });
    const listing = await files.list('');
    const names = listing.entries.map(entry => entry.name);
    assert.ok(names.includes('README.md'));
        assert.equal(listing.entries[0].kind, 'directory');
    assert.equal(listing.entries.find(entry => entry.name === 'README.md').kind, 'file');
    assert.equal(listing.entries.find(entry => entry.name === 'README.md').path, 'README.md');
    assert.equal(listing.entries.find(entry => entry.name === 'empty').kind, 'directory');
    const nested = await files.list('src');
    assert.deepEqual(nested.entries.map(entry => entry.name), ['nested', 'main.js']);
    assert.equal(nested.entries.find(entry => entry.name === 'main.js').path, 'src/main.js');
    const read = await files.read('src/nested/中文 文件名.txt');
    assert.equal(read.text, '含空格和中文\n');
    assert.equal(read.truncated, false);
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
});

test('workspace files reject traversal, absolute escapes and external symlinks', async () => {
  const { temporary, root, outside } = await fixture();
  try {
    const files = new WorkspaceFiles({ root });
    await assert.rejects(() => files.list('../'), /路径超出工作区/);
    await assert.rejects(() => files.read('../../etc/passwd'), /路径超出工作区/);
    await assert.rejects(() => files.read(path.join(outside, 'outside.txt')), /路径超出工作区/);
    await assert.rejects(() => files.read('escape-link'), /路径超出工作区/);
    await assert.rejects(() => files.read('escape-link/outside.txt'), /路径超出工作区/);
    const listing = await files.list('');
    const escape = listing.entries.find(entry => entry.name === 'escape-link');
    // An external link is never followed for its kind; it is reported as a
    // link entry that Main refuses to traverse.
    assert.equal(escape.kind, 'file');
    assert.equal(escape.external, true);
    const inside = listing.entries.find(entry => entry.name === 'inside-link');
    assert.equal(inside.external, false);
    const viaLink = await files.list('inside-link');
    assert.ok(viaLink.entries.some(entry => entry.name === 'main.js'));
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
});

test('workspace files cap large reads and refuse binary content', async () => {
  const { temporary, root } = await fixture();
  try {
    const files = new WorkspaceFiles({ root });
    const large = await files.read('large.txt');
    assert.equal(large.truncated, true);
    assert.equal(large.size, MAX_READ_BYTES + 32);
    assert.equal(large.text.length, MAX_READ_BYTES);
    await assert.rejects(() => files.read('binary.bin'), /二进制文件/);
    await assert.rejects(() => files.list('README.md'), /不是目录/);
    await assert.rejects(() => files.read('empty'), /不是普通文件/);
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
});

test('workspace files read real images as data URLs and reject non-images', async () => {
  const { temporary, root } = await fixture();
  try {
    const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', 'base64');
    await writeFile(path.join(root, 'pixel.png'), png);
    const files = new WorkspaceFiles({ root });
    const image = await files.readImage('pixel.png');
    assert.equal(image.mime, 'image/png');
    assert.equal(image.size, png.length);
    assert.ok(image.dataUrl.startsWith('data:image/png;base64,'));
    await assert.rejects(() => files.readImage('README.md'), /不支持的图片格式/);
    await assert.rejects(() => files.readImage('../outside.png'), /路径超出工作区/);
  } finally {
    await rm(temporary, { recursive: true, force: true });
  }
});
