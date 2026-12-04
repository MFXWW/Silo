'use strict';

/**
 * 主进程共用逻辑：数据目录、单实例、日志、外链。
 *
 * Silo 只有一种部署形态（Windows 10/11 桌面窗口），不再有版本清单。
 */

const path = require('path');
const fs = require('fs');
const { app, dialog, shell } = require('electron');

/** 项目根目录：src/main → src → 根 */
const APP_ROOT = path.resolve(__dirname, '..', '..');

/**
 * 数据目录：
 * - 开发：项目根 data/
 * - 打包后：优先 exe 同级 data/（便携），不可写时回退 %APPDATA%\Silo\data
 */
function resolveDataDir() {
  if (process.env.SILO_DATA) {
    try {
      fs.mkdirSync(process.env.SILO_DATA, { recursive: true });
    } catch {}
    return process.env.SILO_DATA;
  }
  if (!app.isPackaged) return path.join(APP_ROOT, 'data');
  const candidates = [
    path.join(path.dirname(process.execPath), 'data'),
    path.join(app.getPath('userData'), 'data'),
  ];
  for (const dir of candidates) {
    try {
      fs.mkdirSync(dir, { recursive: true });
      fs.accessSync(dir, fs.constants.W_OK);
      return dir;
    } catch {}
  }
  return path.join(app.getPath('userData'), 'data');
}

/**
 * 初始化应用级路径（必须在 require config/store 之前调用）。
 * @returns {string} 数据目录
 */
function initApp() {
  app.setName('Silo');
  process.env.SILO_DATA = resolveDataDir();
  return process.env.SILO_DATA;
}

function iconPath() {
  const p = path.join(APP_ROOT, 'build', 'icon.ico');
  return fs.existsSync(p) ? p : undefined;
}

/**
 * 单实例 + 启动流程封装。
 * @param {{ onSecond?: Function, bootstrap: Function, fatalTitle?: string }} options
 * @returns {boolean} 是否拿到单实例锁（拿不到会直接退出）
 */
function runSingleInstance({ onSecond, bootstrap, fatalTitle = 'Silo 启动失败' }) {
  if (!app.requestSingleInstanceLock()) {
    app.quit();
    return false;
  }
  if (typeof onSecond === 'function') app.on('second-instance', onSecond);
  app.whenReady()
    .then(bootstrap)
    .catch((e) => {
      dialog.showErrorBox(fatalTitle, String((e && e.stack) || e));
      app.quit();
    });
  return true;
}

/** 写 data/app.log（打包后是 GUI 子系统，看不到 console 输出） */
function createLogger(dataDir) {
  let logReady = false;
  return function log(msg) {
    const line = `${new Date().toISOString()} ${msg}`;
    console.log(line);
    try {
      const file = path.join(dataDir, 'app.log');
      if (!logReady) {
        logReady = true;
        try {
          if (fs.statSync(file).size > 512 * 1024) fs.writeFileSync(file, '', 'utf8');
        } catch {}
      }
      fs.appendFileSync(file, line + '\n', 'utf8');
    } catch {}
  };
}

/** 外部链接一律交给系统浏览器 */
function openExternal(url) {
  if (/^https?:\/\//i.test(String(url || ''))) shell.openExternal(url).catch(() => {});
}

module.exports = {
  APP_ROOT,
  resolveDataDir,
  initApp,
  iconPath,
  runSingleInstance,
  createLogger,
  openExternal,
};
