const { app, BrowserWindow, dialog, shell } = require('electron');
const path = require('node:path');
const net = require('node:net');

let mainWindow = null;
let isQuitting = false;
let serverStopped = false;

function findFreePort(preferredPort = 3000) {
  return new Promise((resolve) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', () => {
      const fallback = net.createServer();
      fallback.unref();
      fallback.listen(0, '127.0.0.1', () => {
        const addr = fallback.address();
        fallback.close(() => resolve(addr.port));
      });
    });
    srv.listen(preferredPort, '127.0.0.1', () => {
      const addr = srv.address();
      srv.close(() => resolve(addr.port));
    });
  });
}

async function waitForServer(url, timeoutMs = 10000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`${url}/api/compiler/status`);
      if (res.ok) return;
    } catch {
      // retry until Express binds
    }
    await new Promise((r) => setTimeout(r, 150));
  }
}

function stopEmbeddedServer() {
  if (serverStopped) return Promise.resolve();
  serverStopped = true;
  const stopFn = globalThis.__TEXCELLENT_STOP_SERVER__;
  if (typeof stopFn === 'function') {
    return Promise.resolve()
      .then(() => stopFn())
      .catch(() => {});
  }
  const srv = globalThis.__TEXCELLENT_HTTP_SERVER__;
  if (srv) {
    return new Promise((resolve) => {
      try {
        if (typeof srv.closeAllConnections === 'function') {
          srv.closeAllConnections();
        }
        srv.close(() => resolve());
        setTimeout(resolve, 200).unref();
      } catch {
        resolve();
      }
    });
  }
  return Promise.resolve();
}

function shutdownAndExit() {
  if (isQuitting) return;
  isQuitting = true;

  for (const win of BrowserWindow.getAllWindows()) {
    try {
      if (!win.isDestroyed()) win.destroy();
    } catch {
      // ignore already-destroyed windows
    }
  }

  stopEmbeddedServer().finally(() => {
    app.exit(0);
  });

  // Safety net: never leave the Electron process hanging on keep-alive sockets or child processes
  setTimeout(() => {
    app.exit(0);
  }, 400).unref();
}

async function createWindow() {
  app.setName('TeXcellent');

  const port = await findFreePort(3000);
  process.env.PORT = String(port);
  const isPackaged = app.isPackaged;
  if (isPackaged) {
    process.env.NODE_ENV = 'production';
  }
  const distDir =
    isPackaged && process.resourcesPath
      ? path.join(process.resourcesPath, 'app.asar.unpacked', 'dist')
      : path.join(__dirname, '..', 'dist');

  process.env.TEXCELLENT_DIST_DIR = distDir;
  process.env.TEXMATCH_DIST_DIR = distDir;

  const serverPath =
    isPackaged && process.resourcesPath
      ? path.join(process.resourcesPath, 'app.asar.unpacked', 'dist-server', 'server.cjs')
      : path.join(__dirname, '..', 'dist-server', 'server.cjs');

  if (!globalThis.__TEXCELLENT_HTTP_SERVER__) {
    try {
      require(serverPath);
    } catch {
      require(path.join(__dirname, '..', 'dist-server', 'server.cjs'));
    }
  }

  const baseUrl = `http://127.0.0.1:${port}`;
  await waitForServer(baseUrl);

  const iconPath = path.join(__dirname, 'icon.png');
  const win = new BrowserWindow({
    width: 1440,
    height: 920,
    minWidth: 960,
    minHeight: 640,
    title: 'TeXcellent',
    icon: iconPath,
    autoHideMenuBar: true,
    webPreferences: {
      contextIsolation: true,
      nodeIntegration: false,
      plugins: true,
    },
  });
  mainWindow = win;

  if (process.platform === 'darwin' && app.dock && typeof app.dock.setIcon === 'function') {
    try {
      app.dock.setIcon(iconPath);
    } catch {
      // ignore if dock icon override is unavailable
    }
  }

  // Never let a web beforeunload handler silently freeze the window close button in Electron
  win.webContents.on('will-prevent-unload', (event) => {
    if (isQuitting) {
      event.preventDefault();
      return;
    }
    const choice = dialog.showMessageBoxSync(win, {
      type: 'question',
      buttons: ['Close TeXcellent', 'Cancel'],
      defaultId: 0,
      cancelId: 1,
      title: 'Close TeXcellent',
      message: 'Your workspace is automatically saved locally. Close TeXcellent now?',
    });
    if (choice === 0) {
      event.preventDefault();
    }
  });

  win.on('close', () => {
    if (isQuitting) return;
    // Close any detached external preview windows owned by the main studio
    for (const w of BrowserWindow.getAllWindows()) {
      if (w !== win && !w.isDestroyed()) {
        try {
          w.destroy();
        } catch {
          // ignore
        }
      }
    }
  });

  win.on('closed', () => {
    if (mainWindow === win) {
      mainWindow = null;
    }
  });

  win.webContents.setWindowOpenHandler(({ url }) => {
    if (url.startsWith(baseUrl)) {
      return { action: 'allow' };
    }
    shell.openExternal(url);
    return { action: 'deny' };
  });

  await win.loadURL(baseUrl);
}

app.on('before-quit', () => {
  if (isQuitting) return;
  shutdownAndExit();
});

app.on('window-all-closed', () => {
  if (process.platform !== 'darwin') {
    shutdownAndExit();
  }
});

app.whenReady().then(() => {
  createWindow().catch((err) => {
    console.error('Failed to initialize TeXcellent window:', err);
    shutdownAndExit();
  });

  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0 && !isQuitting) {
      createWindow().catch(() => {});
    }
  });
});
