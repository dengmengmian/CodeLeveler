// Exercise the same diagnostic entry from live, replay and output paging tests.
export async function inspectTool(page, row, read) {
  await row.locator('.tool-inspect').click();
  const dialog = page.locator('dialog.tool-inspector');
  await dialog.waitFor();
  try {
    return await read(dialog);
  } finally {
    await dialog.getByRole('button', { name: '关闭详情' }).click();
    await dialog.waitFor({ state: 'hidden' });
  }
}
