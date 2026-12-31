'use strict';

/**
 * Canvas Host：画布坞、标签、分割条、持久化与事件路由。
 *
 * 对外 API（window.SiloCanvas）：
 *   init()                      绑定 DOM 与 Rust 事件
 *   setSession(id, session)     切换任务；session 用于 progress 画布
 *   setSessionData(session)     刷新 progress 数据
 *   open(type, params)          打开/聚焦某类型画布
 *   toggle(type)                有则聚焦，无则打开
 *   layout(patch)               修改布局
 *   handleEvent(ev)             手动喂事件（测试用）
 */
(function () {
  const $ = (s, r = document) => r.querySelector(s);
  const silo = window.silo;
  const TYPES = () => window.SiloCanvasTypes || {};

  const state = {
    sessionId: null,
    session: null,
    layout: { mode: 'single', ratio: 0.42, chat_visible: true, active: null, right: [], bottom: [] },
    instances: [],
    typeDefs: {},
    views: new Map(),
    ready: false,
    splitterDrag: null,
  };

  const el = {};

  function defaultLayout() {
    return { mode: 'single', ratio: 0.42, chat_visible: true, active: null, right: [], bottom: [] };
  }

  function toast(msg) {
    const host = $('#toasts');
    if (!host) return;
    const node = document.createElement('div');
    node.className = 'toast';
    node.textContent = msg;
    host.appendChild(node);
    setTimeout(() => node.classList.add('is-out'), 2200);
    setTimeout(() => node.remove(), 2600);
  }

  function activeInstance() {
    return state.instances.find((c) => c.id === state.layout.active) || state.instances[0] || null;
  }

  function findType(inst) {
    return state.typeDefs[inst.type] || null;
  }

  /* ---------------- 视图 ---------------- */

  function makeApi(inst) {
    return {
      get sessionId() {
        return state.sessionId;
      },
      canvasId: inst.id,
      get state() {
        const v = state.views.get(inst.id);
        return v ? v.state : inst.state || {};
      },
      get session() {
        return state.session;
      },
      setState(patch) {
        const view = state.views.get(inst.id);
        if (view) view.state = Object.assign({}, view.state, patch || {});
        const next = Object.assign({}, view ? view.state : inst.state || {}, patch || {});
        if (silo && silo.canvas) {
          silo.canvas.set_state(state.sessionId, inst.id, next);
        }
      },
      async preview(path) {
        if (!silo || !silo.app) return { error: '预览不可用' };
        return silo.app.preview(path);
      },
      async requestOp(op, args) {
        if (!silo || !silo.canvas) return { ok: false, error: '画布不可用' };
        const res = await silo.canvas.operate(state.sessionId, inst.id, op, args || {});
        if (res && res.ok && res.result && res.result.state) {
          applyUpdate(inst.id, res.result.state, res.result.rev);
        }
        if (res && res.ok === false) toast(res.error || '操作失败');
        return res;
      },
      userEvent(action, detail) {
        if (!silo || !silo.canvas) return;
        silo.canvas.user_event(state.sessionId, inst.id, action, detail || '');
      },
      openExternal(url) {
        if (silo && silo.app) silo.app.openExternal ? silo.app.openExternal(url) : silo.openExternal?.(url);
      },
      async openFolder(path) {
        if (!silo || !silo.app || !silo.app.openPath) return { ok: false };
        let target = String(path || '');
        if (target && !/^[A-Za-z]:[\\/]/.test(target) && !target.startsWith('\\\\')) {
          try {
            const info = await silo.app.info();
            const root = (info && info.workspaceDir) || '';
            if (root) target = root.replace(/[\\/]+$/, '') + '\\' + target.replace(/^\.?[\\/]+/, '');
          } catch {}
        }
        const res = await silo.app.openPath(target);
        if (res && res.ok === false) toast(res.error || '打开文件夹失败');
        return res;
      },
      copy(text) {
        if (navigator.clipboard && navigator.clipboard.writeText) {
          navigator.clipboard.writeText(String(text || '')).catch(() => {});
        }
      },
      async terminalList() {
        if (!silo || !silo.terminal) return { sessions: [] };
        return silo.terminal.list(state.sessionId);
      },
      async terminalWrite(session, text) {
        if (!silo || !silo.terminal) return { ok: false, error: '终端不可用' };
        return silo.terminal.write(state.sessionId, session, text);
      },
      async terminalExec(session, command) {
        if (!silo || !silo.terminal) return { ok: false, error: '终端不可用' };
        return silo.terminal.exec(state.sessionId, session, command, 120);
      },
      async terminalOpen() {
        if (!silo || !silo.terminal) return { ok: false, error: '终端不可用' };
        return silo.terminal.open(state.sessionId, 'user', '', 'cmd');
      },
      toast,
    };
  }

  function ensureView(inst) {
    const existing = state.views.get(inst.id);
    if (existing) {
      existing.state = inst.state || existing.state;
      if (existing.rev !== inst.rev) {
        existing.rev = inst.rev;
        if (existing.api.render) existing.api.render(existing.state);
      }
      return existing;
    }
    const container = document.createElement('div');
    container.className = 'canvas-view';
    container.dataset.canvas = inst.id;
    container.hidden = true;
    el.stack.appendChild(container);
    const api = makeApi(inst);
    let view = null;
    const custom = !findType(inst) || !findType(inst).preset;
    if (custom && window.SiloCanvasCustom) {
      view = window.SiloCanvasCustom.mount(container, api, inst);
    } else {
      const def = TYPES()[inst.type];
      if (def) view = def.mount(container, api);
      else {
        container.innerHTML = `<div class="cv-empty">未知画布类型 ${inst.type}</div>`;
        view = { render() {}, onOp() { return {}; }, getState: () => ({}) };
      }
    }
    const entry = { id: inst.id, type: inst.type, el: container, api, view, state: inst.state || {}, rev: inst.rev || 0 };
    state.views.set(inst.id, entry);
    return entry;
  }

  function destroyView(id) {
    const v = state.views.get(id);
    if (!v) return;
    if (v.view && v.view.destroy) v.view.destroy();
    v.el.remove();
    state.views.delete(id);
  }

  function applyUpdate(id, nextState, rev) {
    const v = state.views.get(id);
    const inst = state.instances.find((c) => c.id === id);
    if (inst) {
      if (nextState && typeof nextState === 'object') inst.state = nextState;
      if (rev != null) inst.rev = rev;
    }
    if (!v) return;
    v.state = Object.assign({}, v.state, nextState || {});
    v.rev = rev ?? v.rev;
    if (v.view && v.view.render) v.view.render(v.state);
  }

  /* ---------------- 渲染 ---------------- */

  function renderTabs() {
    if (!el.tabs) return;
    el.tabs.innerHTML = state.instances
      .slice()
      .sort((a, b) => (a.order || 0) - (b.order || 0))
      .map((c) => {
        const active = state.layout.active === c.id;
        const def = findType(c);
        const typeLabel = (def && def.title) || c.type;
        const title = c.title || '';
        const dup = !title || title === typeLabel;
        return `<button class="canvas-tab${active ? ' is-active' : ''}" type="button" role="tab" data-canvas="${c.id}" aria-selected="${active ? 'true' : 'false'}">
          <span class="canvas-tab-type">${escapeHtml(typeLabel)}</span>
          ${dup ? '' : `<span class="canvas-tab-title">${escapeHtml(title)}</span>`}
          <i class="canvas-tab-close" data-close="${c.id}" title="关闭">×</i>
        </button>`;
      })
      .join('');
  }

  function escapeHtml(s) {
    return String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  }

  function applyLayoutClass() {
    const ws = el.workspace;
    if (!ws) return;
    const has = state.instances.length > 0;
    const mode = has ? state.layout.mode : 'single';
    ws.dataset.mode = mode;
    ws.style.setProperty('--dock-ratio', String(state.layout.ratio || 0.42));
    el.dock.hidden = mode === 'single' || !has;
    el.splitter.hidden = mode !== 'split-right' && mode !== 'split-bottom';
    el.chatPane.hidden = mode === 'max' && has;
    el.dockMax.textContent = mode === 'max' ? '❐' : '▣';
    el.dockMax.title = mode === 'max' ? '恢复分屏' : '最大化画布';
    const act = activeInstance();
    el.closeCanvas.disabled = !act;
    state.views.forEach((v, id) => {
      v.el.hidden = id !== act?.id;
    });
  }

  function render() {
    applyLayoutClass();
    renderTabs();
  }

  /* ---------------- 快照 / 会话 ---------------- */

  function indexTypes(types) {
    const map = {};
    (types || []).forEach((t) => (map[t.id] = t));
    return map;
  }

  function applySnapshot(snap) {
    if (!snap) return;
    state.instances = snap.instances || [];
    state.layout = Object.assign(defaultLayout(), snap.layout || {});
    state.typeDefs = indexTypes(snap.types);
    const alive = new Set(state.instances.map((c) => c.id));
    [...state.views.keys()].forEach((id) => {
      if (!alive.has(id)) destroyView(id);
    });
    state.instances.forEach((inst) => {
      const v = ensureView(inst);
      v.state = Object.assign({}, v.state, inst.state || {});
      if (v.view && v.view.render) v.view.render(inst.state || {});
    });
    render();
  }

  async function reload() {
    if (!silo || !silo.canvas || !state.sessionId) {
      render();
      return;
    }
    const snap = await silo.canvas.list(state.sessionId);
    applySnapshot(snap);
  }

  function unloadAll() {
    [...state.views.keys()].forEach(destroyView);
    state.instances = [];
    state.layout = defaultLayout();
    render();
  }

  function setSession(id, session) {
    if (state.sessionId !== id) {
      unloadAll();
      state.sessionId = id;
    }
    state.session = session || state.session;
    reload();
    refreshProgress();
  }

  function setSessionData(session) {
    state.session = session;
    refreshProgress();
  }

  function refreshProgress() {
    const inst = state.instances.find((c) => c.type === 'progress');
    if (!inst) return;
    const v = state.views.get(inst.id);
    if (!v) return;
    if (v.view && v.view.refresh) v.view.refresh();
    else if (v.view && v.view.render) v.view.render(v.state);
  }

  /* ---------------- 事件 ---------------- */

  function handleEvent(ev) {
    if (!ev || typeof ev !== 'object') return;
    const isCanvasEvent = typeof ev.type === 'string' && ev.type.startsWith('canvas-');
    if (isCanvasEvent && ev.sessionId && state.sessionId && ev.sessionId !== state.sessionId) return;
    switch (ev.type) {
      case 'canvas-open': {
        if (ev.canvas) {
          const idx = state.instances.findIndex((c) => c.id === ev.canvas.id);
          if (idx >= 0) state.instances[idx] = Object.assign(state.instances[idx], ev.canvas);
          else state.instances.push(ev.canvas);
          ensureView(ev.canvas);
        }
        if (ev.layout) state.layout = Object.assign(defaultLayout(), ev.layout);
        render();
        break;
      }
      case 'canvas-update': {
        applyUpdate(ev.canvasId, ev.state, ev.rev);
        if (state.layout.active !== ev.canvasId) {
          state.layout.active = ev.canvasId;
          render();
        }
        break;
      }
      case 'canvas-close': {
        destroyView(ev.canvasId);
        state.instances = state.instances.filter((c) => c.id !== ev.canvasId);
        if (ev.layout) state.layout = Object.assign(defaultLayout(), ev.layout);
        render();
        break;
      }
      case 'canvas-layout': {
        if (ev.layout) state.layout = Object.assign(defaultLayout(), ev.layout);
        render();
        break;
      }
      case 'canvas-types': {
        reload();
        break;
      }
      case 'canvas-op': {
        runFrontendOp(ev);
        break;
      }
      case 'terminal-output':
      case 'terminal-status': {
        state.views.forEach((v) => {
          if (v.type === 'terminal' && v.view && v.view.onEvent) v.view.onEvent(ev);
        });
        break;
      }
      default:
        break;
    }
  }

  async function runFrontendOp(ev) {
    let result = { ok: false, error: '没有这个画布' };
    const v = state.views.get(ev.canvasId);
    if (v && v.view && v.view.onOp) {
      try {
        const out = (await v.view.onOp(ev.op, ev.args || {})) || {};
        result = Object.assign({ ok: true }, out);
        if (out.state) v.state = out.state;
      } catch (err) {
        result = { ok: false, error: String((err && err.message) || err) };
      }
    }
    if (silo && silo.canvas) silo.canvas.op_result(ev.reqId, result);
  }

  /* ---------------- 坞操作 ---------------- */

  async function focusCanvas(id) {
    if (!silo || !silo.canvas) return;
    if (state.layout.active !== id) {
      state.layout.active = id;
      render();
    }
    await silo.canvas.focus(state.sessionId, id);
  }

  async function closeActive() {
    const act = activeInstance();
    if (!act || !silo || !silo.canvas) return;
    await silo.canvas.close(state.sessionId, act.id);
  }

  async function toggleMax() {
    if (!silo || !silo.canvas) return;
    const mode = state.layout.mode === 'max' ? 'split-right' : 'max';
    await silo.canvas.layout(state.sessionId, { mode });
  }

  async function open(type, params) {
    if (!state.sessionId) return null;
    const existing = state.instances.find((c) => c.type === type);
    if (existing) {
      await focusCanvas(existing.id);
      return existing;
    }
    if (!silo || !silo.canvas) return null;
    const res = await silo.canvas.open(state.sessionId, type, '', { params: params || {} });
    if (res && res.ok && res.canvas) {
      await reload();
      return res.canvas.canvas;
    }
    toast((res && res.error) || '打开画布失败');
    return null;
  }

  async function toggle(type) {
    const existing = state.instances.find((c) => c.type === type);
    if (existing) {
      if (state.layout.active === existing.id && state.layout.mode !== 'single') {
        await closeActive();
      } else {
        await focusCanvas(existing.id);
      }
      return;
    }
    await open(type);
  }

  async function layout(patch) {
    if (!silo || !silo.canvas) return;
    await silo.canvas.layout(state.sessionId, patch || {});
  }

  /* ---------------- 交互绑定 ---------------- */

  function bind() {
    el.workspace = $('#workspace');
    el.chatPane = $('#stage');
    el.splitter = $('#dockSplitter');
    el.dock = $('#canvasDock');
    el.tabs = $('#canvasTabs');
    el.stack = $('#canvasStack');
    el.dockMax = $('#dockMax');
    el.closeCanvas = $('#dockClose');
    if (!el.workspace || !el.dock) return;

    el.tabs.addEventListener('click', (e) => {
      const close = e.target.closest('[data-close]');
      if (close) {
        e.stopPropagation();
        if (silo && silo.canvas) silo.canvas.close(state.sessionId, close.dataset.close);
        return;
      }
      const tab = e.target.closest('[data-canvas]');
      if (tab) focusCanvas(tab.dataset.canvas);
    });
    el.dockMax.addEventListener('click', toggleMax);
    el.closeCanvas.addEventListener('click', closeActive);

    // 分割条：拖动改比例，键盘可调
    const splitter = el.splitter;
    splitter.addEventListener('pointerdown', (e) => {
      e.preventDefault();
      splitter.setPointerCapture(e.pointerId);
      state.splitterDrag = { startX: e.clientX, startY: e.clientY, ratio: state.layout.ratio || 0.42 };
    });
    splitter.addEventListener('pointermove', (e) => {
      const d = state.splitterDrag;
      if (!d) return;
      const rect = el.workspace.getBoundingClientRect();
      let ratio;
      if (state.layout.mode === 'split-bottom') {
        ratio = d.ratio - (e.clientY - d.startY) / Math.max(rect.height, 1);
      } else {
        ratio = d.ratio - (e.clientX - d.startX) / Math.max(rect.width, 1);
      }
      state.layout.ratio = Math.min(0.8, Math.max(0.2, ratio));
      applyLayoutClass();
    });
    splitter.addEventListener('pointerup', async (e) => {
      if (!state.splitterDrag) return;
      state.splitterDrag = null;
      try {
        splitter.releasePointerCapture(e.pointerId);
      } catch {}
      await layout({ ratio: state.layout.ratio });
    });
    splitter.addEventListener('keydown', (e) => {
      const step = e.shiftKey ? 0.05 : 0.02;
      let ratio = state.layout.ratio;
      if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') ratio += step;
      else if (e.key === 'ArrowRight' || e.key === 'ArrowDown') ratio -= step;
      else return;
      e.preventDefault();
      layout({ ratio: Math.min(0.8, Math.max(0.2, ratio)) });
    });

    // Esc：max 模式先回分屏
    document.addEventListener('keydown', (e) => {
      if (e.key !== 'Escape' || !state.instances.length) return;
      if (state.layout.mode === 'max') {
        e.preventDefault();
        layout({ mode: 'split-right' });
      }
    });
  }

  function init() {
    if (state.ready) return;
    bind();
    state.ready = true;
    if (silo && silo.canvas && silo.canvas.onEvent) {
      silo.canvas.onEvent(handleEvent);
    }
    render();
  }

  window.SiloCanvas = {
    init,
    setSession,
    setSessionData,
    handleEvent,
    open,
    toggle,
    focus: focusCanvas,
    close: closeActive,
    layout,
    refresh: reload,
    get state() {
      return state;
    },
  };
})();
