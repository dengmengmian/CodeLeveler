import assert from 'node:assert/strict';

// Run before the DOM fallback suite. Exercise the default renderer and the
// ordinary composer, without relying on a renderer-specific text layer.
export async function verifyTerminalFeatures(page) {
  const input = page.locator('.xterm-helper-textarea');
  const screen = page.locator('.terminal-screen');
  const renderer = await screen.getAttribute('data-renderer');
  assert.ok(['dom','webgl'].includes(renderer));
  if (renderer === 'webgl') assert.ok(await screen.locator('canvas').count() > 0);
  const find = page.locator('.terminal-find input');
  const message = page.locator('#message');
  await message.fill('保留已有草稿');
  await input.focus();
  const command = async text => {
    await input.focus();
    await page.keyboard.insertText(text);
    await page.keyboard.press('Enter');
  };
  const shell = await page.locator('.terminal-status-detail').innerText();
  const integrated = /^(zsh|bash) ·/.test(shell);
  if (integrated) {
    await page.getByRole('button', {name:'终端操作'}).click();
    await page.getByRole('menuitem', {name:'启用命令识别'}).click();
    await page.getByRole('button', {name:'填入终端'}).click();
    await page.keyboard.press('Enter');
  }
  await command("printf '\\033[36m中文_%s\\033[0m\\n' 42; false");
  if (integrated) {
    await page.waitForFunction(() => document.querySelector('.terminal-result')?.textContent === '退出码 1');
    await page.getByRole('button', {name:'引用或分析终端输出'}).click();
    const editor = page.locator('.terminal-review textarea');
    assert.equal(await editor.inputValue(), '中文_42');
    await editor.fill('中文_42，已检查');
    await page.getByRole('button', {name:'请 AI 分析'}).click();
    await page.locator('.terminal-review').waitFor({state:'hidden'});
    await page.waitForFunction(() => document.activeElement === document.getElementById('message'));
    assert.match(await message.inputValue(), /^保留已有草稿\n\n请分析[\s\S]*退出码 1[\s\S]*> 中文_42，已检查$/);
    await message.fill('');
  }
  await input.focus();
  await page.keyboard.press(process.platform === 'darwin' ? 'Meta+f' : 'Control+f');
  await find.waitFor();
  await find.fill('中文_42');
  await page.waitForFunction(() => document.querySelector('.terminal-find .find-count')?.textContent.includes('1 / 1'));
  await page.getByRole('button', {name:'使用正则表达式'}).click();
  await find.fill('中文_\\d+');
  await page.waitForFunction(() => document.querySelector('.terminal-find .find-count')?.textContent.includes('1 / 1'));
  await page.getByRole('button', {name:'引用或分析终端输出'}).click();
  assert.equal(await page.locator('.terminal-review textarea').inputValue(), '中文_42');
  await page.locator('.terminal-review').getByRole('button', {name:'关闭'}).click();
  await find.press('Escape');
  assert.ok(await input.evaluate(node => document.activeElement === node));
  assert.ok(await page.locator('#find-bar').isHidden());
  await message.fill('');
  await input.focus();
  console.log('Terminal features passed', { renderer, integrated });
}
