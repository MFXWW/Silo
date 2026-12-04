'use strict';

/**
 * Silo 主进程：无边框窗口 + 单实例 + 自定义图片协议 + IPC。
 *
 * 页面全部通过 file:// 加载，数据和模型调用都在主进程；
 * 没有本地 HTTP 服务，也没有对外监听端口。
 */

const path = require('path');
const fs = require('fs');
const { app, BrowserWindow, Menu, protocol, nativeTheme } = require('electron');

const shared = require('./shared');

const DATA_DIR = shared.initApp();
const log = shared.createLogger(DATA_DIR);

const ipc = require('./ipc');
const { imagePath, imageMime } = require('./store');

const RENDERER = path.join(__dirname, '..', 'renderer');
const BG = { light: '#f6f6f8', dark: '#141416' };

let mainWindow = null;

protocol.registerSchemesAsPrivileged([
  {
    scheme: 'silo-img',
    privileges: { standard: true, secure: true, supportFetchAPI: true, stream: true, bypassCSP: false },
  },
]);

shared.runSingleInstance({
  onSecond: () => {
    if (!mainWindow) return;
    if (mainWindow.isMinimized()) mainWindow.restore();
    mainWindow.show();
    mainWindow.focus();
  },
  bootstrap,
});

function readWindowState() {
  try {
    const j = JSON.parse(fs.readFileSync(path.join(DATA_DIR, 'window.json'), 'utf8'));
    if (j && Number.isFinite(j.width) && Number.isFinite(j.height)) return j;
  } catch {}
  return null;
}

function writeWindowState(win) {
  try {
    fs.mkdirSync(DATA_DIR, { recursive: true });
    fs.writeFileSync(path.join(DATA_DIR, 'window.json'), JSON.stringify(win.getNormalBounds()), 'utf8');
  } catch {}
}

function themeColors(theme) {
  return theme === 'light'
    ? { background: BG.light, symbol: '#16171a' }
    : { background: BG.dark, symbol: '#f2f2f4' };
}

/** 同步窗口底色和标题栏按钮颜色 */
function applyTheme(win, theme) {
  if (!win || win.isDestroyed()) return;
  const c = themeColors(theme);
  try {
    win.setBackgroundColor(c.background);
  } catch {}
  try {
    win.setTitleBarOverlay({ color: c.background, symbolColor: c.symbol, height: 40 });
  } catch {}
}

function registerImageProtocol() {
  protocol.handle('silo-img', async (request) => {
    let url;
    try {
      url = new URL(request.url);
    } catch {
      return new Response('Bad Request', { status: 400 });
    }
    const id = decodeURIComponent(url.pathname.replace(/^\//, ''));
    const file = imagePath(id);
    if (!file) return new Response('Not Found', { status: 404 });
    try {
      const stat = fs.statSync(file);
      if (!stat.isFile()) return new Response('Not Found', { status: 404 });
      const stream = fs.createReadStream(file);
      return new Response(stream, {
        status: 200,
        headers: {
          'Content-Type': imageMime(id),
          'Content-Length': String(stat.size),
          'Cache-Control': 'public, max-age=31536000, immutable',
        },
      });
    } catch {
      return new Response('Not Found', { status: 404 });
    }
  });
}

function createWindow(theme) {
  const saved = readWindowState() || {};
  const c = themeColors(theme);
  const win = new BrowserWindow({
    x: Number.isFinite(saved.x) ? saved.x : undefined,
    y: Number.isFinite(saved.y) ? saved.y : undefined,
    width: saved.width || 1180,
    height: saved.height || 800,
    minWidth: 760,
    minHeight: 480,
    show: false,
    title: 'Silo',
    icon: shared.iconPath(),
    autoHideMenuBar: true,
    backgroundColor: c.background,
    titleBarStyle: 'hidden',
    titleBarOverlay: { color: c.background, symbolColor: c.symbol, height: 40 },
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      spellcheck: false,
      backgroundThrottling: false,
      v8CacheOptions: 'bypassHeatCheck',
    },
  });

  win.once('ready-to-show', () => {
    win.show();
    win.focus();
  });

  // 外链走系统浏览器
  win.webContents.setWindowOpenHandler(({ url }) => {
    shared.openExternal(url);
    return { action: 'deny' };
  });
  win.webContents.on('will-navigate', (e, target) => {
    if (!target.startsWith('file://')) {
      e.preventDefault();
      shared.openExternal(target);
    }
  });

  // 快捷键：F12 / Ctrl+Shift+I 开发者工具，Ctrl+R 刷新
  win.webContents.on('before-input-event', (e, input) => {
    if (input.type !== 'keyDown') return;
    const k = (input.key || '').toLowerCase();
    if (k === 'f12' || (input.control && input.shift && k === 'i')) {
      win.webContents.toggleDevTools();
      e.preventDefault();
    } else if (input.control && !input.shift && k === 'r') {
      win.webContents.reload();
      e.preventDefault();
    }
  });

  win.on('close', () => writeWindowState(win));
  win.on('closed', () => {
    mainWindow = null;
  });

  win.loadFile(path.join(RENDERER, 'index.html'));

  // 开发/截图时把渲染进程日志写进 app.log，方便排查界面问题
  if (process.env.SILO_SHOT || process.env.SILO_LOG_RENDERER === '1') {
    win.webContents.on('console-message', (event) => {
      const { level, message, lineNumber, sourceId } = event || {};
      log(`[renderer:${level}] ${message}${sourceId ? ` (${sourceId}:${lineNumber})` : ''}`);
    });
    win.webContents.on('preload-error', (e, p, err) => log(`[preload] ${p} ${err?.stack || err}`));
    win.webContents.on('render-process-gone', (e, d) => log(`[renderer-gone] ${JSON.stringify(d)}`));
  }

  if (process.env.SILO_SHOT) scheduleShot(win);
  return win;
}

/** 开发辅助：SILO_SHOT=<png 路径> 时加载完成后截图并退出 */
function scheduleShot(win) {
  win.webContents.once('did-finish-load', async () => {
    try {
      const js = process.env.SILO_SHOT_JS;
      if (js) {
        const ret = await win.webContents.executeJavaScript(js).catch((e) => `ERR ${e?.message || e}`);
        if (ret !== undefined) log(`[Silo] js: ${typeof ret === 'string' ? ret : JSON.stringify(ret)}`);
      }
      await new Promise((r) => setTimeout(r, Number(process.env.SILO_SHOT_DELAY || 900)));
      win.showInactive();
      await new Promise((r) => setTimeout(r, 500));
      const img = await win.webContents.capturePage();
      fs.writeFileSync(process.env.SILO_SHOT, img.toPNG());
      log(`[Silo] 截图已保存：${process.env.SILO_SHOT}`);
    } catch (e) {
      log(`[Silo] 截图失败：${e?.stack || e}`);
    }
    app.quit();
  });
}

async function bootstrap() {
  Menu.setApplicationMenu(null);
  app.setAppUserModelId('com.silo.app');
  registerImageProtocol();

  const theme = nativeTheme.shouldUseDarkColors ? 'dark' : 'light';
  ipc.register({ log, getWindow: () => mainWindow, applyTheme: (t) => applyTheme(mainWindow, t) });

  mainWindow = createWindow(theme);
  log(`[Silo] 窗口已启动，数据目录：${DATA_DIR}`);
}

app.on('window-all-closed', () => app.quit());

app.on('activate', () => {
  if (!mainWindow) mainWindow = createWindow(nativeTheme.shouldUseDarkColors ? 'dark' : 'light');
});

process.on('uncaughtException', (e) => log(`[Silo] uncaught ${e?.stack || e}`));
process.on('unhandledRejection', (e) => log(`[Silo] unhandled ${e?.stack || e}`));
