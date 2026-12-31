'use strict';

/**
 * 适配层：把 window.silo 接到 Tauri command 上。
 *
 * 渲染层（app.js）只认 window.silo，不直接碰 invoke；
 * 这里是唯一接触 __TAURI__ 的地方，便于以后替换底层传输。
 */
(function () {
  var T = window.__TAURI__;
  if (!T || !T.core || typeof T.core.invoke !== 'function') return;

  var invoke = T.core.invoke;
  var listen = T.event && T.event.listen;

  function call(cmd, args, fallback) {
    try {
      return Promise.resolve(invoke(cmd, args)).catch(function () {
        return fallback;
      });
    } catch (e) {
      return Promise.resolve(fallback);
    }
  }

  window.silo = {
    config: {
      get: function () {
        return call('config_get', {}, {});
      },
      set: function (patch) {
        return call('config_set', { patch: patch || {} }, { ok: false, error: '保存失败' });
      },
      test: function (patch) {
        return call('config_test', { patch: patch || {} }, { ok: false, error: '测试失败', code: 'other' });
      },
    },
    sessions: {
      list: function () {
        return call('sessions_list', {}, { sessions: [] });
      },
      save: function (sessions) {
        return call('sessions_save', { sessions: sessions || [] }, { error: '保存失败' });
      },
    },
    images: {
      upload: function (dataUrl) {
        return call('images_upload', { dataUrl: dataUrl }, { error: '图片格式无效或体积过大' });
      },
      dataUrl: function (id) {
        return call('images_data', { id: id }, { error: '图片不存在' });
      },
    },
    agent: {
      start: function (messages, options) {
        var o = options || {};
        return call(
          'agent_start',
          {
            payload: {
              messages: messages,
              webSearch: !!o.webSearch,
              sessionId: o.sessionId,
              plan: o.plan,
              progress: o.progress,
              toolPlan: o.toolPlan,
            },
          },
          { runId: '' }
        );
      },
      cancel: function (runId) {
        return call('agent_cancel', { runId: runId }, { ok: false });
      },
      resume: function (messages, options) {
        var o = options || {};
        return call(
          'agent_resume',
          {
            payload: {
              messages: messages,
              webSearch: !!o.webSearch,
              sessionId: o.sessionId,
              plan: o.plan,
              progress: o.progress,
              toolPlan: o.toolPlan,
              resume: o.resume || 'continue',
            },
          },
          { runId: '' }
        );
      },
      approve: function (runId, stepId, approved) {
        return call('agent_approve', { runId: runId, stepId: stepId, approved: !!approved }, { ok: false });
      },
      notify: function (payload) {
        return call('agent_notify', { payload: payload || {} }, { runId: '' });
      },
      onEvent: function (cb) {
        if (typeof cb !== 'function' || typeof listen !== 'function') return function () {};
        var un = null;
        try {
          Promise.resolve(
            listen('agent-event', function (e) {
              cb(e && e.payload);
            })
          )
            .then(function (fn) {
              un = fn;
            })
            .catch(function () {});
        } catch (err) {
          /* 忽略 */
        }
        return function () {
          if (typeof un === 'function') un();
        };
      },
    },
    title: {
      generate: function (messages) {
        return call('title_generate', { messages: messages }, '');
      },
    },
    search: {
      test: function (query) {
        return call('search_test', { query: query }, { error: '搜索失败' });
      },
    },
    theme: {
      set: function (theme) {
        return call('theme_set', { theme: theme }, { ok: true });
      },
    },
    app: {
      info: function () {
        return call('app_info', {}, { version: '', dataDir: '', platform: 'win32', mock: false, workspaceDir: '' });
      },
      openDataDir: function () {
        return call('app_open_data_dir', {}, { ok: true });
      },
      openPath: function (path) {
        return call('app_open_path', { path: path || '' }, { ok: false, error: '打开文件夹失败' });
      },
      preview: function (path) {
        return call('app_preview', { path: path || '' }, { error: '预览失败' });
      },
      openExternal: function (url) {
        return call('open_external', { url: url || '' }, { ok: false, error: '打开链接失败' });
      },
    },
    canvas: {
      list: function (sessionId) {
        return call('canvas_list', { sessionId: sessionId || '' }, { layout: null, instances: [], types: [] });
      },
      open: function (sessionId, typeId, title, params) {
        return call(
          'canvas_open',
          { sessionId: sessionId || '', typeId: typeId || '', title: title || '', params: params || {} },
          { ok: false, error: '打开失败' }
        );
      },
      close: function (sessionId, canvasId) {
        return call('canvas_close', { sessionId: sessionId || '', canvasId: canvasId || '' }, { ok: false });
      },
      layout: function (sessionId, patch) {
        return call('canvas_layout', { sessionId: sessionId || '', layout: patch || {} }, { ok: false });
      },
      focus: function (sessionId, canvasId) {
        return this.layout(sessionId, { active: canvasId || '' });
      },
      set_state: function (sessionId, canvasId, nextState) {
        return call(
          'canvas_set_state',
          { sessionId: sessionId || '', canvasId: canvasId || '', state: nextState || {} },
          { ok: false }
        );
      },
      get_state: function (sessionId, canvasId) {
        return call('canvas_get_state', { sessionId: sessionId || '', canvasId: canvasId || '' }, { ok: false });
      },
      operate: function (sessionId, canvasId, op, args) {
        return call(
          'canvas_operate',
          { sessionId: sessionId || '', canvasId: canvasId || '', op: op || '', args: args || {} },
          { ok: false, error: '操作失败' }
        );
      },
      op_result: function (reqId, result) {
        return call('canvas_op_result', { reqId: reqId || '', result: result || {} }, { ok: false });
      },
      define: function (definition, fromDir) {
        return call('canvas_define', { definition: definition || {}, fromDir: fromDir || '' }, { ok: false });
      },
      remove: function (typeId) {
        return call('canvas_remove', { typeId: typeId || '' }, { ok: false });
      },
      user_event: function (sessionId, canvasId, action, detail) {
        return call(
          'canvas_user_event',
          { sessionId: sessionId || '', canvasId: canvasId || '', action: action || '', detail: detail || '' },
          { ok: false }
        );
      },
      onEvent: function (cb) {
        if (typeof cb !== 'function' || typeof listen !== 'function') return function () {};
        var un = null;
        try {
          Promise.resolve(
            listen('canvas-event', function (e) {
              cb(e && e.payload);
            })
          )
            .then(function (fn) {
              un = fn;
            })
            .catch(function () {});
        } catch (err) {
          /* 忽略 */
        }
        return function () {
          if (typeof un === 'function') un();
        };
      },
    },
    terminal: {
      list: function (silo) {
        return call('terminal_list', { silo: silo || '' }, { sessions: [] });
      },
      open: function (silo, name, cwd, shell) {
        return call(
          'terminal_open',
          { silo: silo || '', name: name || 'user', cwd: cwd || '', shell: shell || 'cmd' },
          { ok: false }
        );
      },
      exec: function (silo, session, command, timeoutSec) {
        return call(
          'terminal_exec',
          { silo: silo || '', session: session || '', command: command || '', timeoutSec: timeoutSec || 120 },
          { ok: false }
        );
      },
      run: function (silo, session, command) {
        return call('terminal_run', { silo: silo || '', session: session || '', command: command || '' }, { ok: false });
      },
      read: function (silo, session, cursor, limit, maxChars) {
        return call(
          'terminal_read',
          { silo: silo || '', session: session || '', cursor: cursor, limit: limit, maxChars: maxChars },
          { ok: false }
        );
      },
      write: function (silo, session, text) {
        return call('terminal_write', { silo: silo || '', session: session || '', text: text || '' }, { ok: false });
      },
      status: function (silo, session) {
        return call('terminal_status', { silo: silo || '', session: session || '' }, { ok: false });
      },
      kill: function (silo, session) {
        return call('terminal_kill', { silo: silo || '', session: session || '' }, { ok: false });
      },
    },
  };

  /* ---------------- 自绘标题栏 ---------------- */

  var btnMin = document.getElementById('winMin');
  var btnMax = document.getElementById('winMax');
  var btnClose = document.getElementById('winClose');

  if (btnMin) btnMin.addEventListener('click', function () { call('window_minimize', {}, { ok: false }); });
  if (btnMax) btnMax.addEventListener('click', function () { call('window_toggle_maximize', {}, { ok: false }); });
  if (btnClose) btnClose.addEventListener('click', function () { call('window_close', {}, { ok: false }); });

  function syncMaxGlyph() {
    call('window_is_maximized', {}, { maximized: false }).then(function (res) {
      var max = !!(res && res.maximized);
      if (btnMax) {
        btnMax.textContent = max ? '\uE923' : '\uE922';
        btnMax.title = max ? '还原' : '最大化';
        btnMax.setAttribute('aria-label', btnMax.title);
      }
      if (btnMax) btnMax.classList.toggle('is-max', max);
    });
  }
  syncMaxGlyph();
  window.addEventListener('resize', syncMaxGlyph);

  /* ---------------- 外链走系统浏览器 ---------------- */

  document.addEventListener(
    'click',
    function (e) {
      var el = e.target;
      while (el && el !== document.body) {
        if (el.tagName === 'A') break;
        el = el.parentElement;
      }
      if (!el || el.tagName !== 'A') return;
      var href = el.getAttribute('href') || '';
      if (!/^https?:\/\//i.test(href)) return;
      e.preventDefault();
      e.stopPropagation();
      call('open_external', { url: href }, { ok: false });
    },
    true
  );
})();
