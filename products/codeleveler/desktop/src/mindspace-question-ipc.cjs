const { randomUUID } = require('node:crypto');

// The main window can be gone, or still restoring its last conversation.
// Keep a single in-memory request and deliver it once to that exact window.
function createQuestionHandoff(openMainWindow) {
  let readyWindow = null;
  let pending = null;
  function deliver() {
    if (!pending?.target || pending.sent || pending.target !== readyWindow) return;
    pending.sent = true;
    try {
      readyWindow.webContents.send('desktop:mindspace-question', { id: pending.id, request: pending.request });
    } catch {
      pending.finish(false);
    }
  }
  return {
    async ask(request) {
      const { validateQuestion } = await import('./mindspace/question.mjs');
      validateQuestion(request);
      if (pending) throw new Error('请等待上一次提问准备完毕。');
      return new Promise((resolve, reject) => {
        const id = randomUUID();
        const finish = ok => {
          if (pending?.id !== id) return;
          clearTimeout(timer);
          pending = null;
          if (ok) resolve({ ok: true });
          else reject(new Error('未确认提问已填入，请先检查主窗口的草稿。'));
        };
        const timer = setTimeout(() => finish(false), 15000);
        pending = { id, request, finish };
        openMainWindow().then(target => {
          if (pending?.id !== id) return;
          if (!target || target.isDestroyed()) return finish(false);
          pending.target = target;
          deliver();
        }, () => finish(false));
      });
    },
    ready(target) {
      readyWindow = target;
      deliver();
    },
    close(target) {
      if (readyWindow === target) readyWindow = null;
      if (pending?.target === target) pending.finish(false);
    },
    acknowledge(target, id, ok) {
      if (pending?.sent && pending.target === target && pending.id === id) pending.finish(ok === true);
    },
  };
}
module.exports = { createQuestionHandoff };
