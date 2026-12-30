// Electron application lifecycle policy, kept free of the electron module so
// Node's test runner can exercise it directly.
//
// Packaged builds are single-instance per user configuration directory:
// Electron's requestSingleInstanceLock() is scoped to the app's userData
// directory, so two profiles with different userData paths can still run side
// by side while a second launch against the same profile exits and asks the
// primary instance to restore its main window. Development and test runs
// (isPackaged === false) deliberately skip the lock so several instances can
// run at once.
function createElectronLifecycle({ app, isPackaged = app?.isPackaged === true, activate } = {}) {
  if (!app || typeof app.requestSingleInstanceLock !== 'function') {
    throw new Error('Electron lifecycle requires an app with requestSingleInstanceLock');
  }
  if (isPackaged !== true) {
    return Object.freeze({ acquired: true, packaged: false });
  }
  const acquired = app.requestSingleInstanceLock() === true;
  if (!acquired) {
    return Object.freeze({ acquired: false, packaged: true });
  }
  app.on('second-instance', () => {
    Promise.resolve(typeof app.whenReady === 'function' ? app.whenReady() : undefined).then(() => {
      if (typeof activate === 'function') activate();
    });
  });
  return Object.freeze({ acquired: true, packaged: true });
}

// Application menu shared by every platform. Packaged builds never expose
// Reload or DevTools items; edit, zoom, fullscreen and window roles stay.
// Source runs keep Electron's default View role for debugging.
function buildMenuTemplate({ isPackaged = false, platform, actions = {} } = {}) {
  const settings = actions.settings ?? (() => {});
  const openMindspace = actions.openMindspace ?? (() => {});
  const openMain = actions.openMain ?? (() => {});
  const settingsItem = { label: '设置…', accelerator: 'CommandOrControl+,', click() { settings(); } };
  const mindspaceMenu = {
    label: 'MindSpace',
    submenu: [
      { label: '打开 MindSpace 知识空间', accelerator: 'CommandOrControl+Shift+M', click() { openMindspace(); } },
      { label: '打开 CodeLeveler 主窗口', accelerator: 'CommandOrControl+Shift+O', click() { openMain(); } },
    ],
  };
  const openMainItem = { label: '打开 CodeLeveler 主窗口', click() { openMain(); } };
  const viewMenu = isPackaged === true
    ? {
      label: 'View',
      submenu: [
        { role: 'zoomIn' },
        { role: 'zoomOut' },
        { role: 'resetZoom' },
        { type: 'separator' },
        { role: 'togglefullscreen' },
      ],
    }
    : { role: 'viewMenu' };
  return [
    ...(platform === 'darwin'
      ? [{
        label: 'CodeLeveler',
        submenu: [
          { role: 'about' },
          { type: 'separator' },
          settingsItem,
          { type: 'separator' },
          { role: 'services' },
          { type: 'separator' },
          { role: 'hide' },
          { role: 'hideOthers' },
          { role: 'unhide' },
          { type: 'separator' },
          { role: 'quit' },
        ],
      }]
      : []),
    {
      label: 'File',
      submenu: [
        ...(platform === 'darwin' ? [] : [settingsItem, { type: 'separator' }]),
        openMainItem,
        { type: 'separator' },
        { role: 'close' },
      ],
    },
    mindspaceMenu,
    { role: 'editMenu' },
    viewMenu,
    { role: 'windowMenu' },
  ];
}

module.exports = { createElectronLifecycle, buildMenuTemplate };
