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
              mode: o.mode,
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
              mode: o.mode,
              resume: o.resume || 'continue',
            },
          },
          { runId: '' }
        );
      },
      approve: function (runId, stepId, approved) {
        return call('agent_approve', { runId: runId, stepId: stepId, approved: !!approved }, { ok: false });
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
      set: function (theme, source) {
        return call('theme_set', { theme: theme, source: source }, { ok: true });
      },
    },
    app: {
      info: function () {
        return call('app_info', {}, { version: '', dataDir: '', platform: 'win32', mock: false });
      },
      openDataDir: function () {
        return call('app_open_data_dir', {}, { ok: true });
      },
      preview: function (path) {
        return call('app_preview', { path: path || '' }, { error: '预览失败' });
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
