'use strict';

/**
 * IPC 路由：渲染进程唯一的数据入口。
 * 所有参数在这里校验，渲染进程拿不到 API Key、拿不到任意文件路径。
 */

const { ipcMain, shell, nativeTheme, app } = require('electron');
const crypto = require('crypto');

const { publicConfig, saveConfig } = require('./config');
const { DATA_DIR } = require('./config');
const {
  readSessions,
  writeSessions,
  saveImageDataUrl,
  readImageDataUrl,
  isImageId,
} = require('./store');
const engine = require('../agent/engine');
const { EVENT_TYPES } = require('../agent/events');

const runs = new Map();

function safeSend(sender, payload) {
  try {
    if (!sender.isDestroyed()) sender.send('silo:agent:event', payload);
  } catch {}
}

function register({ log, getWindow, applyTheme }) {
  ipcMain.handle('silo:config:get', () => ({ ...publicConfig(), mock: process.env.SILO_MOCK === '1' }));

  ipcMain.handle('silo:config:set', (e, payload) => {
    try {
      return { ok: true, config: saveConfig(payload) };
    } catch (err) {
      return { ok: false, error: err?.message || '保存失败' };
    }
  });

  ipcMain.handle('silo:sessions:list', () => ({ sessions: readSessions() }));

  ipcMain.handle('silo:sessions:save', (e, payload) => {
    const sessions = Array.isArray(payload?.sessions) ? payload.sessions : null;
    if (!sessions) return { error: '参数错误' };
    try {
      return { sessions: writeSessions(sessions) };
    } catch (err) {
      return { error: `保存失败：${err.message || err}` };
    }
  });

  ipcMain.handle('silo:images:upload', (e, payload) => {
    const id = saveImageDataUrl(payload?.dataUrl);
    return id ? { id } : { error: '图片格式无效或体积过大' };
  });

  ipcMain.handle('silo:images:data', (e, payload) => {
    const id = payload?.id;
    if (!isImageId(id)) return { error: '图片不存在' };
    const dataUrl = readImageDataUrl(id);
    return dataUrl ? { dataUrl } : { error: '图片不存在' };
  });

  ipcMain.handle('silo:agent:start', (e, payload) => {
    const runId = crypto.randomBytes(8).toString('hex');
    const controller = new AbortController();
    const sender = e.sender;
    runs.set(runId, controller);

    let finished = false;
    const emit = (event) => {
      if (event?.type === EVENT_TYPES.DONE) finished = true;
      safeSend(sender, { runId, event });
    };

    Promise.resolve()
      .then(() =>
        engine.run({
          history: payload?.messages,
          webSearch: !!payload?.webSearch,
          emit,
          signal: controller.signal,
        })
      )
      .catch((err) => {
        if (err?.name === 'AbortError' || controller.signal.aborted) {
          emit({ type: EVENT_TYPES.DONE, aborted: true });
        } else {
          log?.(`[agent] ${err?.stack || err}`);
          emit({ type: EVENT_TYPES.ERROR, message: engine.friendlyError(err) });
        }
      })
      .finally(() => {
        if (!finished) emit({ type: EVENT_TYPES.DONE });
        runs.delete(runId);
      });

    return { runId };
  });

  ipcMain.handle('silo:agent:cancel', (e, payload) => {
    const controller = runs.get(payload?.runId);
    if (!controller) return { ok: false };
    controller.abort();
    return { ok: true };
  });

  /** 审批通道：本轮没有控制类工具，接口先就位 */
  ipcMain.handle('silo:agent:approve', () => ({ ok: false, reason: '当前版本没有需要审批的操作' }));

  ipcMain.handle('silo:title:generate', (e, payload) => engine.generateTitle(payload?.messages));

  ipcMain.handle('silo:search:test', (e, payload) => engine.testSearch(payload?.query));

  ipcMain.handle('silo:app:info', () => ({
    version: app.isPackaged ? app.getVersion() : require('../../package.json').version,
    dataDir: DATA_DIR,
    platform: process.platform,
    mock: process.env.SILO_MOCK === '1',
  }));

  ipcMain.handle('silo:app:open-data-dir', async () => {
    const err = await shell.openPath(DATA_DIR);
    return err ? { error: err } : { ok: true };
  });

  ipcMain.handle('silo:theme:set', (e, payload) => {
    const theme = payload?.theme === 'light' ? 'light' : 'dark';
    try {
      nativeTheme.themeSource = payload?.source === 'system' ? 'system' : theme;
    } catch {}
    applyTheme?.(theme);
    return { ok: true };
  });

  ipcMain.handle('silo:window:state', () => {
    const win = getWindow?.();
    return { maximized: !!win?.isMaximized() };
  });
}

module.exports = { register };
