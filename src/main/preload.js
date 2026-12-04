'use strict';

/**
 * 预加载脚本：只暴露白名单方法，不暴露 ipcRenderer 本体。
 * 渲染进程没有 Node 权限，所有文件与网络访问都在主进程完成。
 */

const { contextBridge, ipcRenderer } = require('electron');

const invoke = (channel, payload) => ipcRenderer.invoke(channel, payload);

contextBridge.exposeInMainWorld('silo', {
  config: {
    get: () => invoke('silo:config:get'),
    set: (patch) => invoke('silo:config:set', patch),
  },
  sessions: {
    list: () => invoke('silo:sessions:list'),
    save: (sessions) => invoke('silo:sessions:save', { sessions }),
  },
  images: {
    upload: (dataUrl) => invoke('silo:images:upload', { dataUrl }),
    dataUrl: (id) => invoke('silo:images:data', { id }),
  },
  agent: {
    start: (messages, options = {}) =>
      invoke('silo:agent:start', { messages, webSearch: !!options.webSearch }),
    cancel: (runId) => invoke('silo:agent:cancel', { runId }),
    approve: (runId, stepId, approved) => invoke('silo:agent:approve', { runId, stepId, approved }),
    onEvent: (cb) => {
      if (typeof cb !== 'function') return () => {};
      const handler = (e, payload) => cb(payload);
      ipcRenderer.on('silo:agent:event', handler);
      return () => ipcRenderer.off('silo:agent:event', handler);
    },
  },
  title: {
    generate: (messages) => invoke('silo:title:generate', { messages }),
  },
  search: {
    test: (query) => invoke('silo:search:test', { query }),
  },
  theme: {
    set: (theme, source) => invoke('silo:theme:set', { theme, source }),
  },
  app: {
    info: () => invoke('silo:app:info'),
    openDataDir: () => invoke('silo:app:open-data-dir'),
  },
});
