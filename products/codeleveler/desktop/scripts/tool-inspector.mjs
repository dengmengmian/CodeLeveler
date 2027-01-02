// A settled turn mounts its intermediate tool rows only after disclosure.
export async function expandTurnProcess(page, toggle = page.locator('#conversation button.turn-process-toggle').last()) {
  await toggle.waitFor();
  if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click();
  await toggle.and(page.locator('[aria-expanded="true"]')).waitFor();
}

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
