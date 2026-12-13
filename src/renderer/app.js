'use strict';

/* =========================================================
 * Silo 渲染进程
 * 纯原生 DOM。所有数据经 window.silo（preload 白名单）走 IPC，
 * 没有 HTTP 服务、没有 Node 权限。
 *
 * 交互模型：
 *   Tab          展开/收起侧栏（浮层内不拦截，保留正常焦点遍历）
 *   Ctrl+K       命令面板：所有功能的统一入口
 *   方向键        侧栏 / 菜单 / 消息操作内移动
 *   Esc          停止生成 / 关闭浮层 / 回到输入框
 * ========================================================= */

(function () {
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
  const uid = () => Date.now().toString(36) + Math.random().toString(36).slice(2, 8);
  const esc = (s) =>
    String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

  const silo = window.silo;
  const K_ACTIVE = 'silo.active.v1';
  const K_UI = 'silo.ui.v1';
  const K_MENU = 'silo.menu.v1';
  const MODEL_FALLBACK = 'deepseek-flash';
  const DEFAULT_BASE_URL = 'https://api.deepseek.com';

  /* ---------------- localStorage 小工具（静默失败） ---------------- */
  function lsGet(key, fallback = '') {
    try {
      const v = localStorage.getItem(key);
      return v == null ? fallback : v;
    } catch {
      return fallback;
    }
  }

  function lsSet(key, value) {
    try {
      localStorage.setItem(key, value);
    } catch {}
  }

  function lsJson(key, fallback) {
    try {
      const v = JSON.parse(lsGet(key, ''));
      return v == null ? fallback : v;
    } catch {
      return fallback;
    }
  }

  const state = {
    sessions: [],
    activeId: null,
    config: null,
    run: null,
    attachments: [],
    images: [],
    filter: '',
    webSearch: false,
    allowAll: false,
    theme: 'light',
    themeSource: 'system',
    material: 'acrylic',
    settingsDirty: false,
    clearKey: false,
    cursor: -1,
    pendingEvents: new Map(),
    menu: { mode: 'simple', page: 0, cursor: 0, query: '', focus: 'list' },
    menuRecent: [],
    todoCursor: 0,
    todoEdit: '',
    planOpen: false,
  };

  /* =========================================================
   * 主题与材质
   * ========================================================= */

  const media = window.matchMedia('(prefers-color-scheme: dark)');
  const MATERIALS = ['acrylic', 'glass'];
  const MATERIAL_LABEL = { acrylic: 'Acrylic', glass: '流动玻璃' };

  function resolveTheme() {
    if (state.themeSource === 'system') return media.matches ? 'dark' : 'light';
    return state.themeSource;
  }

  function applyTheme() {
    state.theme = resolveTheme();
    document.documentElement.dataset.theme = state.theme;
    try {
      silo.theme.set(state.theme);
    } catch {}
  }

  function applyMaterial() {
    document.documentElement.dataset.material = state.material;
  }

  function setThemeSource(source) {
    if (!['system', 'light', 'dark'].includes(source)) return;
    state.themeSource = source;
    applyTheme();
    persistUi();
    syncAppearanceControls();
  }

  function setMaterial(material) {
    state.material = MATERIALS.includes(material) ? material : 'acrylic';
    applyMaterial();
    persistUi();
    syncAppearanceControls();
    toast(`材质：${MATERIAL_LABEL[state.material]}`);
  }

  function cycleTheme() {
    const order = ['system', 'light', 'dark'];
    setThemeSource(order[(order.indexOf(state.themeSource) + 1) % order.length]);
    toast(`主题：${state.themeSource === 'system' ? '跟随系统' : state.themeSource === 'light' ? '浅色' : '深色'}`);
  }

  function cycleMaterial() {
    setMaterial(state.material === 'acrylic' ? 'glass' : 'acrylic');
  }

  /** 设置面板里的分段控件与侧栏状态保持一致 */
  function syncAppearanceControls() {
    const theme = $('#segTheme');
    if (theme) {
      $$('button', theme).forEach((b) =>
        b.setAttribute('aria-checked', String(b.dataset.value === state.themeSource))
      );
    }
    const seg = $('#segMaterial');
    if (seg) {
      $$('button', seg).forEach((b) =>
        b.setAttribute('aria-checked', String(b.dataset.value === state.material))
      );
    }
    const term = $('#segTerminal');
    if (term) {
      const on = (state.config?.terminalEnabled ?? true) !== false;
      $$('button', term).forEach((b) =>
        b.setAttribute('aria-checked', String((b.dataset.value === 'on') === on))
      );
    }
  }

  media.addEventListener('change', () => {
    if (state.themeSource === 'system') applyTheme();
  });

  /* =========================================================
   * 界面偏好
   * ========================================================= */

  function persistUi() {
    lsSet(
      K_UI,
      JSON.stringify({
        themeSource: state.themeSource,
        material: state.material,
        webSearch: state.webSearch,
        allowAll: state.allowAll,
        planOpen: state.planOpen,
      })
    );
  }

  function loadUi() {
    const ui = lsJson(K_UI, {});
    state.themeSource = ['system', 'light', 'dark'].includes(ui.themeSource) ? ui.themeSource : 'system';
    state.material = MATERIALS.includes(ui.material) ? ui.material : 'acrylic';
    state.webSearch = !!ui.webSearch;
    state.allowAll = !!ui.allowAll;
    state.planOpen = !!ui.planOpen;
    applyTheme();
    applyMaterial();
    syncAllowAllBadge();
  }

  function syncAllowAllBadge() {
    const el = $('#allowAllBadge');
    if (el) el.hidden = !state.allowAll;
  }

  /* =========================================================
   * 任务数据
   * ========================================================= */

  let saveTimer = 0;
  let saving = false;
  let savePending = false;

  async function pushSessions() {
    if (saving) {
      savePending = true;
      return;
    }
    saving = true;
    try {
      const res = await silo.sessions.save(state.sessions);
      if (res?.error) toast(res.error, 'error');
    } catch {
      toast('任务保存失败', 'error');
    } finally {
      saving = false;
      if (savePending) {
        savePending = false;
        pushSessions();
      }
    }
  }

  function persistSessions(immediate = false) {
    clearTimeout(saveTimer);
    lsSet(K_ACTIVE, state.activeId || '');
    if (immediate) pushSessions();
    else saveTimer = setTimeout(pushSessions, 260);
  }

  /** 上次异常退出可能留下“流式中”消息，读取时归一化 */
  function normalizePlan(raw) {
    if (!Array.isArray(raw)) return [];
    return raw
      .filter((t) => t && typeof t === 'object')
      .slice(0, 200)
      .map((t, i) => ({
        id: String(t.id || `t${i + 1}-${Math.random().toString(36).slice(2, 6)}`),
        title: String(t.title || '').slice(0, 300),
        state: ['pending', 'in_progress', 'blocked', 'done'].includes(t.state) ? t.state : 'pending',
        criteria: String(t.criteria || '').slice(0, 500),
        detail: String(t.detail || '').slice(0, 2000),
        retries: Number(t.retries) || 0,
        skipped: !!t.skipped,
      }))
      .filter((t) => t.title);
  }

  function normalizeProgress(raw) {
    const p = raw && typeof raw === 'object' ? raw : {};
    return {
      originalTask: String(p.originalTask || '').slice(0, 8000),
      criteria: String(p.criteria || '').slice(0, 2000),
      status: String(p.status || '').slice(0, 2000),
      hypotheses: String(p.hypotheses || '').slice(0, 2000),
      assumptions: String(p.assumptions || '').slice(0, 4000),
      clarify: String(p.clarify || '').slice(0, 4000),
      evidence: Array.isArray(p.evidence) ? p.evidence.map((x) => String(x || '').slice(0, 500)).slice(-40) : [],
    };
  }

  /** 每个会话的开工前工具规划：{ tools, todo, reason, at } */
  function normalizeToolPlan(raw) {
    if (!raw || typeof raw !== 'object') return null;
    const allowed = ['canvas', 'terminal'];
    const legacy = { web_search: 'canvas', fetch_page: 'canvas', log_read: 'canvas' };
    const tools = Array.isArray(raw.tools)
      ? [...new Set(raw.tools.map((t) => legacy[t] || t).filter((t) => allowed.includes(t)))]
      : [];
    return {
      tools,
      todo: !!raw.todo,
      reason: String(raw.reason || '').slice(0, 200),
      at: Number(raw.at) || 0,
    };
  }

  function normalizeSessions(list) {
    const out = Array.isArray(list) ? list.filter((c) => c && Array.isArray(c.messages)) : [];
    for (const c of out) {
      c.plan = normalizePlan(c.plan);
      c.progress = normalizeProgress(c.progress);
      c.toolPlan = normalizeToolPlan(c.toolPlan);
      for (const m of c.messages) {
        if (!m || m.role !== 'assistant') continue;
        if (m.status === 'streaming') m.status = 'stopped';
        if (!Array.isArray(m.steps)) {
          m.steps = m.reasoning
            ? [{ id: 'legacy', kind: 'think', state: 'done', title: '思考过程', text: m.reasoning }]
            : [];
        }
        for (const s of m.steps) if (s && s.state === 'running') s.state = 'stopped';
        if (m.phase === 'prepare') m.phase = 'done';
        if (typeof m.reasoning === 'string' && m.reasoning.trim()) {
          m.reasoning = m.reasoning.slice(0, 30000);
        } else {
          delete m.reasoning;
        }
      }
    }
    return out;
  }

  async function loadSessions() {
    try {
      const res = await silo.sessions.list();
      state.sessions = normalizeSessions(res?.sessions);
    } catch {
      state.sessions = [];
    }
    let active = lsGet(K_ACTIVE, '');
    state.activeId = state.sessions.some((c) => c.id === active) ? active : state.sessions[0]?.id || null;
  }

  const activeSession = () => state.sessions.find((c) => c.id === state.activeId) || null;

  /** 新的助手占位消息（流式写入的目标） */
  function newAssistantMessage() {
    return {
      id: uid(),
      role: 'assistant',
      content: '',
      steps: [],
      phase: 'prepare',
      sources: [],
      status: 'streaming',
      model: state.config?.model || MODEL_FALLBACK,
      ts: Date.now(),
    };
  }

  /* ---- 画布坞同步（宿主脚本负责渲染） ---- */
  function syncCanvasSession() {
    if (!window.SiloCanvas) return;
    SiloCanvas.setSession(state.activeId, activeSession());
  }

  function syncCanvasProgress(session) {
    if (window.SiloCanvas) SiloCanvas.setSessionData(session || activeSession());
  }

  function createSession({ silent = false } = {}) {
    const session = {
      id: uid(),
      title: '新任务',
      autoTitle: true,
      messages: [],
      plan: [],
      progress: normalizeProgress(null),
      toolPlan: null,
      createdAt: Date.now(),
      updatedAt: Date.now(),
    };
    state.sessions.unshift(session);
    state.activeId = session.id;
    state.planOpen = false;
    persistSessions(true);
    if (!silent) {
      renderSessions();
      renderThread();
      focusInput();
    }
    syncCanvasSession();
    return session;
  }

  function deleteSession(id) {
    const idx = state.sessions.findIndex((c) => c.id === id);
    if (idx < 0) return;
    if (state.run && state.run.sessionId === id) stopRun();
    state.sessions.splice(idx, 1);
    if (state.activeId === id) state.activeId = state.sessions[0]?.id || null;
    persistSessions(true);
    renderSessions();
    renderThread();
    syncCanvasSession();
  }

  function selectSession(id) {
    if (state.run) {
      toast('当前任务还在进行，先停止再切换');
      return;
    }
    state.activeId = id;
    state.cursor = -1;
    state.todoCursor = 0;
    state.planOpen = !!(state.sessions.find((c) => c.id === id)?.plan || []).length;
    persistSessions(true);
    renderSessions();
    renderThread();
    closeSidebar();
    focusInput();
    syncCanvasSession();
  }

  function titleFrom(text) {
    const t = String(text || '')
      .replace(/```[\s\S]*?```/g, ' ')
      .replace(/[📎*#>`]/g, ' ')
      .replace(/\s+/g, ' ')
      .trim();
    return (t || '新任务').slice(0, 24);
  }

  /* =========================================================
   * Markdown / 公式 / 高亮
   * ========================================================= */

  if (window.marked) {
    try {
      marked.setOptions({ gfm: true, breaks: true });
    } catch {}
  }

  function basicMd(text) {
    return esc(text).replace(/```([\s\S]*?)```/g, (m) => `<pre><code>${m}</code></pre>`).replace(/\n/g, '<br>');
  }

  const CODE_SPLIT = /(```[\s\S]*?(?:```|$)|~~~[\s\S]*?(?:~~~|$)|`[^`\n]*`|https?:\/\/[^\s<>()]+)/g;
  const MATH_RE = /\\\[([\s\S]+?)\\\]|\\\(([\s\S]+?)\\\)|\$\$([\s\S]+?)\$\$|\$([^$\n]+?)\$/g;
  const MATH_HINT = /[\\^_{}=<>+\-*/|]/;

  function looksInlineMath(body) {
    if (!body || /[\u4e00-\u9fa5]/.test(body)) return false;
    if (/^\s|\s$/.test(body)) return false;
    return MATH_HINT.test(body) || !/\s/.test(body);
  }

  function maskMath(text, store) {
    const maskSegment = (seg) =>
      seg.replace(MATH_RE, (m, bracket, paren, displayDollar, inlineDollar) => {
        if (inlineDollar !== undefined && !looksInlineMath(inlineDollar)) return m;
        const expr = bracket ?? paren ?? displayDollar ?? inlineDollar ?? '';
        if (!expr.trim()) return m;
        store.push({ expr, display: bracket !== undefined || displayDollar !== undefined });
        return `@@KATEX_${store.length - 1}@@`;
      });
    return String(text)
      .split(CODE_SPLIT)
      .map((part, i) => (i % 2 ? part : maskSegment(part)))
      .join('');
  }

  function restoreMath(html, store) {
    if (!store.length) return html;
    const hasKatex = window.katex && typeof window.katex.renderToString === 'function';
    return html.replace(/@@KATEX_(\d+)@@/g, (m, i) => {
      const item = store[Number(i)];
      if (!item) return '';
      if (!hasKatex) return item.display ? `$$${esc(item.expr)}$$` : `$${esc(item.expr)}$`;
      try {
        return window.katex.renderToString(item.expr, {
          displayMode: item.display,
          throwOnError: false,
          strict: false,
          trust: false,
        });
      } catch {
        return m;
      }
    });
  }

  function mdHtml(text) {
    if (!text) return '';
    const math = [];
    const prepared = maskMath(text, math);
    let html;
    try {
      html = window.marked ? marked.parse(prepared) : basicMd(prepared);
    } catch {
      html = basicMd(prepared);
    }
    try {
      html = window.DOMPurify ? DOMPurify.sanitize(html, { ADD_ATTR: ['target', 'rel'] }) : html;
    } catch {}
    return restoreMath(html, math);
  }

  const hlQueue = [];
  let hlScheduled = false;

  function scheduleHighlight() {
    if (hlScheduled) return;
    hlScheduled = true;
    const run = () => {
      hlScheduled = false;
      const started = performance.now();
      while (hlQueue.length) {
        const code = hlQueue.shift();
        if (!code || !code.isConnected || code.dataset.hl) continue;
        try {
          hljs.highlightElement(code);
          code.dataset.hl = '1';
        } catch {}
        if (performance.now() - started > 8) break;
      }
      if (hlQueue.length) scheduleHighlight();
    };
    if (typeof requestIdleCallback === 'function') requestIdleCallback(run, { timeout: 600 });
    else setTimeout(run, 0);
  }

  function enhanceCode(root, deferHighlight = false) {
    $$('pre', root).forEach((pre) => {
      if (pre.closest('.code-card')) return;
      const code = pre.querySelector('code');
      let lang = '';
      if (code) {
        const cls = Array.from(code.classList).find((c) => c.startsWith('language-'));
        if (cls) lang = cls.slice(9);
        if (window.hljs && !code.dataset.hl) {
          if (deferHighlight) {
            hlQueue.push(code);
            scheduleHighlight();
          } else {
            try {
              hljs.highlightElement(code);
              code.dataset.hl = '1';
            } catch {}
          }
        }
      }
      const card = document.createElement('div');
      card.className = 'code-card';
      pre.parentNode.insertBefore(card, pre);
      const head = document.createElement('div');
      head.className = 'code-head';
      head.innerHTML = `<span>${esc(lang || 'code')}</span><button type="button" class="copy-code">复制</button>`;
      card.appendChild(head);
      card.appendChild(pre);
    });
  }

  /* =========================================================
   * 侧栏
   * ========================================================= */

  function sidebarOpen() {
    return $('#app').classList.contains('sidebar-open');
  }

  function openSidebar() {
    $('#app').classList.add('sidebar-open');
    $('#sidebar').setAttribute('aria-hidden', 'false');
    $('#scrim').hidden = false;
    state.cursor = -1;
    renderSessions();
    // 面板刚切到可见时（visibility 过渡）同步 focus 可能失败，退回下一帧再聚焦
    const focusSearch = () => {
      const input = $('#sessionSearch');
      if (!input) return;
      input.focus();
      input.select();
    };
    focusSearch();
    requestAnimationFrame(focusSearch);
  }

  function closeSidebar({ restoreFocus = true } = {}) {
    $('#app').classList.remove('sidebar-open');
    $('#sidebar').setAttribute('aria-hidden', 'true');
    $('#scrim').hidden = true;
    if (restoreFocus) focusInput();
  }

  function toggleSidebar() {
    if (sidebarOpen()) closeSidebar();
    else openSidebar();
  }

  /** 空白处或输入框里 Shift+Tab 才接管；面板与其它可编辑元素保持原生反向遍历 */
  function canShiftTabInto() {
    if (overlayOpen()) return false;
    const el = document.activeElement;
    if (!el || el === document.body || el === document.documentElement) return true;
    if (el.closest('#sidebar, #progress, #docLayer, #settingsLayer, #helpLayer, #paletteLayer')) return false;
    if (el.matches('input, textarea, select, [contenteditable="true"]')) return el.id === 'input';
    return !!el.closest('#thread, #stage');
  }

  function focusTaskSearch() {
    if (!sidebarOpen()) openSidebar();
    else {
      const input = $('#sessionSearch');
      input.focus();
      input.select();
    }
  }

  function dateGroup(ts) {
    const d = new Date(ts || Date.now());
    const today = new Date();
    const start = new Date(today.getFullYear(), today.getMonth(), today.getDate()).getTime();
    if (d.getTime() >= start) return '今天';
    if (d.getTime() >= start - 86400000) return '昨天';
    if (d.getTime() >= start - 7 * 86400000) return '最近 7 天';
    return '更早';
  }

  function visibleSessions() {
    const q = state.filter.trim().toLowerCase();
    const list = state.sessions.slice().sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0));
    if (!q) return list;
    return list.filter((c) => {
      if ((c.title || '').toLowerCase().includes(q)) return true;
      return c.messages.some((m) => (m.content || '').toLowerCase().includes(q));
    });
  }

  function renderSessions() {
    const box = $('#sessionList');
    const list = visibleSessions();
    box.innerHTML = '';
    if (!list.length) {
      const d = document.createElement('div');
      d.className = 'session-empty';
      d.textContent = state.filter ? '没有匹配的任务' : '还没有任务';
      box.appendChild(d);
      return;
    }
    let group = '';
    list.forEach((c, index) => {
      const g = dateGroup(c.updatedAt);
      if (g !== group) {
        group = g;
        const h = document.createElement('div');
        h.className = 'session-group';
        h.textContent = g;
        box.appendChild(h);
      }
      const item = document.createElement('div');
      item.className = 'session-item';
      item.setAttribute('role', 'option');
      item.dataset.id = c.id;
      item.setAttribute('aria-selected', String(c.id === state.activeId));
      item.innerHTML = `<span class="t">${esc(c.title || '新任务')}</span>
        <button class="del" type="button" tabindex="-1" title="删除任务" aria-label="删除任务">✕</button>`;
      if (index === state.cursor) item.classList.add('is-cursor');
      item.addEventListener('click', (e) => {
        if (e.target.closest('.del')) {
          armDelete(c.id, e.target.closest('.del'));
          return;
        }
        selectSession(c.id);
      });
      box.appendChild(item);
    });
  }

  const deleteArm = { id: '', timer: 0, btn: null };

  function resetDelBtn(btn) {
    if (!btn) return;
    btn.textContent = '✕';
    btn.classList.remove('is-armed');
    btn.title = '删除任务';
  }

  function armDelete(id, btn) {
    if (deleteArm.id === id) {
      clearTimeout(deleteArm.timer);
      deleteArm.id = '';
      deleteArm.btn = null;
      deleteSession(id);
      return;
    }
    if (deleteArm.btn && deleteArm.btn !== btn) resetDelBtn(deleteArm.btn);
    deleteArm.id = id;
    deleteArm.btn = btn || null;
    if (btn) {
      btn.textContent = '确认';
      btn.classList.add('is-armed');
      btn.title = '再次点击确认删除';
    }
    toast('再按一次 Delete 或点击确认删除');
    clearTimeout(deleteArm.timer);
    deleteArm.timer = setTimeout(() => {
      deleteArm.id = '';
      deleteArm.btn = null;
      renderSessions();
    }, 3000);
  }

  /** 侧栏内方向键导航 */
  function moveSessionCursor(delta) {
    const items = $$('#sessionList .session-item');
    if (!items.length) return;
    const current = items.findIndex((el) => el.dataset.id === (($('#sessionList .is-cursor') || {}).dataset || {}).id);
    let next = current < 0 ? (delta > 0 ? 0 : items.length - 1) : current + delta;
    next = Math.max(0, Math.min(items.length - 1, next));
    items.forEach((el, i) => el.classList.toggle('is-cursor', i === next));
    items[next].scrollIntoView({ block: 'nearest' });
    state.cursor = next;
  }

  /* =========================================================
   * 进度面板（TODO + 状态文档）
   * ========================================================= */

  const todoExpanded = new Set();
  const todoKey = (session, t) => `${session.id}:${t.id}`;

  function ensurePlan(session) {
    if (!session) return [];
    if (!Array.isArray(session.plan)) session.plan = [];
    if (!session.progress) session.progress = normalizeProgress(null);
    return session.plan;
  }

  function syncOriginalTask(session) {
    const p = session.progress;
    if (p.originalTask) return;
    const first = session.messages.find((m) => m.role === 'user' && m.content && m.content.trim());
    if (first) p.originalTask = String(first.content).slice(0, 8000);
  }

  /** 证据只记录可核查的指针：工具名 + 结果摘要 */
  function collectEvidence(session) {
    const out = [];
    for (const m of session.messages) {
      if (m.role !== 'assistant') continue;
      for (const s of m.steps || []) {
        if (s.kind !== 'tool' || !s.title) continue;
        const state = s.state === 'running' ? '进行中' : s.state === 'error' || s.ok === false ? '失败' : '完成';
        out.push(`${s.title} · ${state}${s.summary ? ` · ${s.summary}` : ''}`);
      }
    }
    return out.slice(-12);
  }

  function progressSummaryOf(session) {
    const todos = session.plan || [];
    if (!todos.length) return '进度 · 还没有计划（a 新增）';
    const done = todos.filter((t) => t.state === 'done').length;
    const current = todos.find((t) => t.state === 'in_progress') || todos.find((t) => t.state !== 'done');
    return `进度 · ${done}/${todos.length}${current ? ` · ${current.title}` : ' · 全部完成'}`;
  }

  function hasPlanContent(session) {
    if (!session) return false;
    // 状态文档已搬到 Ctrl+K 浮层，不再撑开面板
    return (session.plan || []).length > 0;
  }

  function docOpen() {
    return !$('#docLayer').hidden;
  }

  function openDocSheet() {
    const session = activeSession();
    if (!session) {
      toast('还没有任务');
      return;
    }
    ensurePlan(session);
    syncOriginalTask(session);
    renderDoc(session);
    closeAttachMenu({ restoreFocus: false });
    $('#docLayer').hidden = false;
    $('#docCriteria').focus();
  }

  function closeDocSheet({ restoreFocus = true } = {}) {
    const layer = $('#docLayer');
    if (layer.hidden) return;
    layer.hidden = true;
    if (restoreFocus) focusInput();
  }

  /* ---- 只读预览（Ctrl+K → C） ---- */

  function previewSize(n) {
    if (!n) return '';
    if (n < 1024) return `${n} B`;
    if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${(n / 1024 / 1024).toFixed(1)} MB`;
  }

  function openPreview() {
    closeAttachMenu({ restoreFocus: false });
    $('#previewLayer').hidden = false;
    $('#previewPath').value = '';
    $('#previewPath').focus();
    loadPreview('');
  }

  function closePreview({ restoreFocus = true } = {}) {
    const layer = $('#previewLayer');
    if (layer.hidden) return;
    layer.hidden = true;
    if (restoreFocus) focusInput();
  }

  async function loadPreview(path) {
    $('#previewMeta').textContent = '读取中…';
    let res = null;
    try {
      res = await silo.app.preview(path);
    } catch {}
    renderPreview(res || { error: '预览失败' });
  }

  function renderPreview(data) {
    const box = $('#previewContent');
    const meta = $('#previewMeta');
    box.innerHTML = '';
    if (!data || data.error) {
      meta.textContent = (data && data.error) || '预览失败';
      return;
    }
    const bits = [data.path || '.'];
    if (data.size) bits.push(previewSize(data.size));
    if (data.truncated) bits.push('已截断');
    meta.textContent = bits.join(' · ');

    if (data.kind === 'dir') {
      const list = document.createElement('div');
      list.className = 'preview-list';
      for (const e of data.entries || []) {
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = 'preview-entry' + (e.dir ? ' is-dir' : '');
        btn.textContent = (e.dir ? '📁 ' : '📄 ') + e.name;
        btn.addEventListener('click', () => {
          $('#previewPath').value = e.path;
          loadPreview(e.path);
        });
        list.appendChild(btn);
      }
      if (!list.children.length) {
        list.textContent = '（空目录）';
        list.className = 'preview-empty';
      }
      box.appendChild(list);
      return;
    }

    if (data.kind === 'image') {
      const img = document.createElement('img');
      img.className = 'preview-image';
      img.src = data.dataUrl;
      img.alt = data.name || '图片预览';
      box.appendChild(img);
      return;
    }

    if (data.kind === 'markdown') {
      const div = document.createElement('div');
      div.className = 'msg-body preview-markdown';
      div.innerHTML = mdHtml(data.content || '');
      box.appendChild(div);
      return;
    }

    if (data.kind === 'html') {
      let clean = '';
      try {
        clean = window.DOMPurify
          ? DOMPurify.sanitize(data.content || '', {
              FORBID_TAGS: ['script', 'style', 'iframe', 'form', 'input', 'textarea', 'button', 'link'],
            })
          : '';
      } catch {}
      const div = document.createElement('div');
      div.className = 'msg-body preview-markdown';
      div.innerHTML = clean;
      box.appendChild(div);
      return;
    }

    const pre = document.createElement('pre');
    pre.className = 'preview-code' + (data.kind === 'diff' ? ' is-diff' : '');
    pre.textContent = data.content || '';
    box.appendChild(pre);
  }

  function renderProgress() {
    const box = $('#progress');
    const session = activeSession();
    if (!session || (!hasPlanContent(session) && !state.planOpen)) {
      box.hidden = true;
      return;
    }
    box.hidden = false;
    ensurePlan(session);
    syncOriginalTask(session);
    $('#progressSummary').textContent = progressSummaryOf(session);
    $('#btnProgressToggle').setAttribute('aria-expanded', String(state.planOpen));
    $('#progressBody').hidden = !state.planOpen;
    if (state.planOpen) {
      renderTodos(session);
    }
    if (docOpen()) renderDoc(session);
    syncCanvasProgress(session);
  }

  function renderTodos(session) {
    const list = $('#todoList');
    const todos = session.plan;
    list.innerHTML = '';
    if (!todos.length) {
      const d = document.createElement('li');
      d.className = 'todo-empty';
      d.textContent = '还没有计划。按 a 新增。';
      list.appendChild(d);
      return;
    }
    state.todoCursor = Math.max(0, Math.min(todos.length - 1, state.todoCursor));
    todos.forEach((t, i) => {
      const li = document.createElement('li');
      li.className = 'todo-item' + (i === state.todoCursor ? ' is-cursor' : '');
      li.dataset.id = t.id;
      li.dataset.state = t.state;
      li.setAttribute('role', 'option');
      li.setAttribute('aria-selected', String(t.state === 'done'));
      li.tabIndex = i === state.todoCursor ? 0 : -1;

      const dot = document.createElement('span');
      dot.className = 'dot';
      dot.textContent = '✓';
      dot.title = '切换完成（Space）';

      if (state.todoEdit === t.id) {
        const input = document.createElement('input');
        input.className = 'title-edit';
        input.value = t.title;
        input.setAttribute('aria-label', '编辑 TODO');
        input.addEventListener('keydown', (e) => {
          if (e.key === 'Enter' && !e.isComposing) {
            e.preventDefault();
            const v = input.value.trim();
            if (v) t.title = v;
            state.todoEdit = '';
            commitPlan(session);
          } else if (e.key === 'Escape') {
            e.preventDefault();
            state.todoEdit = '';
            renderTodos(session);
            focusTodo(state.todoCursor);
          }
        });
        input.addEventListener('blur', () => {
          if (state.todoEdit !== t.id) return;
          const v = input.value.trim();
          if (v) t.title = v;
          state.todoEdit = '';
          commitPlan(session);
        });
        li.append(dot, input);
        list.appendChild(li);
        queueMicrotask(() => {
          input.focus();
          input.select();
        });
        return;
      }

      const title = document.createElement('span');
      title.className = 'title';
      title.textContent = t.title;
      if (t.skipped) {
        const b = document.createElement('span');
        b.className = 'badge';
        b.textContent = '已跳过';
        title.appendChild(b);
      } else if (t.state === 'in_progress') {
        const b = document.createElement('span');
        b.className = 'badge';
        b.textContent = '进行中';
        title.appendChild(b);
      } else if (t.state === 'blocked') {
        const b = document.createElement('span');
        b.className = 'badge';
        b.textContent = t.retries ? `阻塞 ${t.retries}/3` : '阻塞';
        title.appendChild(b);
      }
      li.append(dot, title);

      if (todoExpanded.has(todoKey(session, t)) && (t.detail || t.criteria)) {
        const d = document.createElement('span');
        d.className = 'detail';
        d.textContent = [t.criteria ? `完成标准：${t.criteria}` : '', t.detail].filter(Boolean).join('\n');
        li.appendChild(d);
      }

      dot.addEventListener('click', (e) => {
        e.stopPropagation();
        toggleTodo(session, i);
      });
      li.addEventListener('click', (e) => {
        if (e.target.closest('input')) return;
        state.todoCursor = i;
        const key = todoKey(session, t);
        if (todoExpanded.has(key)) todoExpanded.delete(key);
        else todoExpanded.add(key);
        renderTodos(session);
        focusTodo(i);
      });
      list.appendChild(li);
    });
  }

  function renderDoc(session) {
    if (!session) return;
    const p = session.progress;
    $('#docOriginal').textContent = p.originalTask || '（发送第一条消息后自动记录）';
    const ev = collectEvidence(session);
    $('#docEvidence').textContent = ev.length ? ev.join('\n') : '（还没有工具调用记录）';
    const fields = [
      ['#docCriteria', 'criteria'],
      ['#docStatus', 'status'],
      ['#docHypotheses', 'hypotheses'],
    ];
    for (const [sel, key] of fields) {
      const el = $(sel);
      if (document.activeElement === el) continue;
      el.value = p[key] || '';
    }
    const assumptions = $('#docAssumptions');
    if (assumptions) assumptions.textContent = p.assumptions || '（无）';
  }

  function commitPlan(session) {
    session.updatedAt = Date.now();
    persistSessions(true);
    renderProgress();
    renderSessions();
    focusTodo(state.todoCursor);
  }

  function focusTodo(index) {
    const items = $$('#todoList .todo-item');
    if (!items.length) return;
    const i = Math.max(0, Math.min(items.length - 1, index));
    state.todoCursor = i;
    items.forEach((el, n) => {
      el.classList.toggle('is-cursor', n === i);
      el.tabIndex = n === i ? 0 : -1;
    });
    items[i].focus();
    items[i].scrollIntoView({ block: 'nearest' });
  }

  function moveTodoCursor(delta) {
    const items = $$('#todoList .todo-item');
    if (!items.length) return;
    if (delta === 'home') return focusTodo(0);
    if (delta === 'end') return focusTodo(items.length - 1);
    focusTodo(state.todoCursor + delta);
  }

  function toggleTodoAtCursor() {
    const s = activeSession();
    if (!s) return;
    toggleTodo(s, state.todoCursor);
  }

  function expandTodoAtCursor() {
    const s = activeSession();
    if (!s) return;
    const t = s.plan[state.todoCursor];
    if (!t) return;
    const key = todoKey(s, t);
    if (todoExpanded.has(key)) todoExpanded.delete(key);
    else todoExpanded.add(key);
    renderTodos(s);
    focusTodo(state.todoCursor);
  }

  function deleteTodoAtCursor() {
    const s = activeSession();
    if (!s) return;
    deleteTodo(s, state.todoCursor);
  }

  function editTodoAtCursor() {
    const s = activeSession();
    if (!s) return;
    const t = s.plan[state.todoCursor];
    if (!t) return;
    state.todoEdit = t.id;
    renderTodos(s);
  }

  function setPlanOpen(open) {
    state.planOpen = !!open;
    persistUi();
    renderProgress();
  }

  function toggleProgress() {
    setPlanOpen(!state.planOpen);
  }

  function toggleTodo(session, index) {
    const t = session.plan[index];
    if (!t) return;
    t.state = t.state === 'done' ? 'pending' : 'done';
    if (t.state === 'done') todoExpanded.delete(todoKey(session, t));
    commitPlan(session);
  }

  function deleteTodo(session, index) {
    const [removed] = session.plan.splice(index, 1);
    if (!removed) return;
    const undo = {
      sessionId: session.id,
      at: index,
      item: removed,
    };
    commitPlan(session);
    toast(`已删除「${removed.title}」`, '', {
      label: '撤销',
      run: () => {
        const target = state.sessions.find((c) => c.id === undo.sessionId);
        if (!target) return;
        target.plan.splice(Math.min(undo.at, target.plan.length), 0, undo.item);
        commitPlan(target);
      },
    });
  }

  function addTodo() {
    const form = $('#todoForm');
    form.hidden = false;
    const input = $('#todoInput');
    input.value = '';
    input.focus();
  }

  function commitTodoInput(session) {
    const input = $('#todoInput');
    const title = String(input.value || '').trim();
    $('#todoForm').hidden = true;
    if (!title) return;
    session.plan.push({
      id: `t${Date.now().toString(36)}`,
      title: title.slice(0, 300),
      state: 'pending',
      criteria: '',
      detail: '',
    });
    state.todoCursor = session.plan.length - 1;
    commitPlan(session);
  }

  /* =========================================================
   * 消息渲染
   * ========================================================= */


  function fmtTime(ts) {
    if (!ts) return '';
    return new Date(ts).toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' });
  }

  function hostOf(url) {
    try {
      return new URL(url).hostname.replace(/^www\./, '');
    } catch {
      return '';
    }
  }

  function imageSrc(ref) {
    return /^data:/i.test(ref) ? ref : `http://silo-img.localhost/images/${encodeURIComponent(ref)}`;
  }

  function visibleSteps(steps) {
    return (steps || []).filter(
      (s) =>
        s.kind === 'tool' ||
        s.kind === 'action' ||
        s.kind === 'plan' ||
        s.kind === 'clarify' ||
        s.kind === 'approval' ||
        (s.text && String(s.text).trim())
    );
  }

  function stepHtml(s) {
    if (s.kind === 'clarify') {
      const qs = (s.questions || []).map((q) => `<li>${esc(q)}</li>`).join('');
      const as = (s.assumptions || []).map((a) => `<li>${esc(a)}</li>`).join('');
      if (!qs && !as) return '';
      return `<div class="step step-clarify">
        <div class="clarify-title">澄清</div>
        ${qs ? `<div class="clarify-row"><span class="clarify-label">问题</span><ol>${qs}</ol></div>` : ''}
        ${as ? `<div class="clarify-row"><span class="clarify-label">假设</span><ul>${as}</ul></div>` : ''}
      </div>`;
    }
    if (s.kind === 'approval') {
      const decided = s.decided === true ? '已允许' : s.decided === false ? '已拒绝' : '';
      const sid = s.stepId || s.id;
      return `<div class="step step-tool ${decided ? 'done' : 'running'} approval" data-step-id="${esc(sid)}">
        <span class="dot"></span>
        <span class="title">${esc(s.title || '等待审批')}</span>
        <span class="state">${decided || '需要你确认'}</span>
        ${
          decided
            ? ''
            : `<span class="approve-acts">
                 <button type="button" class="mini ok" data-approve="1" data-step="${esc(sid)}">允许</button>
                 <button type="button" class="mini danger" data-approve="0" data-step="${esc(sid)}">拒绝</button>
               </span>`
        }
      </div>`;
    }
    if (s.kind === 'tool' || s.kind === 'action' || s.kind === 'plan') {
      const stateText =
        s.state === 'running' ? '进行中…' : s.ok === false || s.state === 'error' ? '失败' : '完成';
      return `<div class="step step-tool ${esc(s.state || '')}">
        <span class="dot"></span>
        <span class="title">${esc(s.title || s.name || '工具调用')}</span>
        <span class="state">${stateText}</span>
        ${s.summary ? `<span class="summary">${esc(s.summary)}</span>` : ''}
      </div>`;
    }
    return `<div class="step step-think"><div class="md">${mdHtml(s.text || '')}</div></div>`;
  }

  function stepsHtml(steps) {
    return visibleSteps(steps).map(stepHtml).join('');
  }

  function sourcesHtml(sources) {
    // Electron 内不展示网址；来源只用标题标识，host 放在 title 提示里
    return (
      `<div class="sources-title">来源</div>` +
      sources
        .map(
          (s) =>
            `<a class="src" href="${esc(s.url)}" target="_blank" rel="noopener noreferrer" title="${esc(
              s.host || hostOf(s.url)
            )}"><span class="idx">${s.id}</span><span class="src-title">${esc(s.title)}</span></a>`
        )
        .join('')
    );
  }

  function buildMessage(m, opts = {}) {
    const el = document.createElement('div');
    el.className = 'msg';
    el.dataset.id = m.id;
    el.dataset.role = m.role;

    if (m.role === 'user') {
      el.classList.add('user');
      el.innerHTML = `<div class="body">
          <div class="bubble"></div>
          <div class="acts">
            <button type="button" data-act="edit">编辑</button>
            <button type="button" data-act="copy">复制</button>
            <button type="button" data-act="del" class="danger">删除</button>
          </div>
        </div>`;
      const bubble = el.querySelector('.bubble');
      if (m.content) {
        const t = document.createElement('div');
        t.textContent = m.content;
        bubble.appendChild(t);
      }
      if (m.images?.length) {
        const grid = document.createElement('div');
        grid.className = 'bubble-imgs';
        m.images.forEach((ref, i) => {
          const im = document.createElement('img');
          im.src = imageSrc(ref);
          im.alt = `图片 ${i + 1}`;
          im.loading = 'lazy';
          im.tabIndex = 0;
          im.setAttribute('role', 'button');
          im.setAttribute('aria-label', `查看图片 ${i + 1}`);
          const open = () => openImageViewer(imageSrc(ref));
          im.addEventListener('click', open);
          im.addEventListener('keydown', (e) => {
            if (e.key === 'Enter' || e.key === ' ') {
              e.preventDefault();
              open();
            }
          });
          grid.appendChild(im);
        });
        bubble.appendChild(grid);
      }
      return el;
    }

    const steps = Array.isArray(m.steps) ? m.steps : [];
    const hasSteps = visibleSteps(steps).length > 0;
    const preparing = m.status === 'streaming' && m.phase === 'prepare';

    el.classList.add('assistant');
    el.innerHTML = `<div class="body">
        <div class="assistant-head">
          <span class="who">Silo</span>
          <span class="model">${esc(m.model || '')}</span>
          <span class="meta">${esc(fmtTime(m.ts))}</span>
        </div>
        <details class="steps" ${hasSteps ? '' : 'hidden'} ${preparing ? 'open' : ''}>
          <summary><span class="steps-label">处理过程</span><span class="steps-count"></span></summary>
          <div class="steps-body"></div>
        </details>
        <div class="content md"></div>
        <div class="sources" hidden></div>
        <div class="msg-error" hidden></div>
        ${
          m.status === 'stopped'
            ? `<div class="resume-acts">
                 <button type="button" data-act="resume" data-mode="continue">继续当前项</button>
                 <button type="button" data-act="resume" data-mode="replan">重新规划</button>
               </div>`
            : ''
        }
        <div class="acts">
          <button type="button" data-act="copy">复制</button>
          <button type="button" data-act="regen">重新生成</button>
          <button type="button" data-act="del" class="danger">删除</button>
        </div>
        <div class="foot-meta"></div>
      </div>`;

    const content = el.querySelector('.content');
    content.innerHTML = mdHtml(m.content || '');
    if (m.status !== 'streaming') enhanceCode(content, !!opts.deferHeavy);

    if (hasSteps) {
      const box = el.querySelector('.steps');
      box.hidden = false;
      const count = visibleSteps(steps).length;
      box.querySelector('.steps-count').textContent = `${count} 步`;
      const body = box.querySelector('.steps-body');
      if (m.status === 'streaming') {
        body.innerHTML = stepsHtml(steps);
      } else {
        // 折叠时不渲染思考正文（往往很长），首次展开再填
        body.dataset.lazy = '1';
        box.addEventListener('toggle', () => {
          if (!box.open || !body.dataset.lazy) return;
          body.dataset.lazy = '';
          body.innerHTML = stepsHtml(steps);
          enhanceCode(body);
        });
      }
    }

    if (m.sources?.length) {
      const box = el.querySelector('.sources');
      box.hidden = false;
      box.innerHTML = sourcesHtml(m.sources);
    }
    if (m.status === 'error') {
      const err = el.querySelector('.msg-error');
      err.hidden = false;
      err.textContent = m.error || '回答失败';
    }
    const meta = el.querySelector('.foot-meta');
    const bits = [];
    if (m.usage?.total_tokens) bits.push(`${m.usage.total_tokens} tokens`);
    if (m.elapsed) bits.push(`${m.elapsed.toFixed(1)}s`);
    if (m.status === 'stopped') bits.push('已停止');
    meta.textContent = bits.join(' · ');
    return el;
  }

  const FIRST_RENDER = 12;
  const HISTORY_CHUNK = 12;
  let renderedFrom = 0;

  function renderThread() {
    const thread = $('#thread');
    const session = activeSession();
    const stage = $('#stage');
    renderProgress();
    thread.innerHTML = '';
    renderedFrom = 0;
    if (!session || !session.messages.length) {
      stage.classList.add('is-empty');
      $('#btnToBottom').hidden = true;
      return;
    }
    stage.classList.remove('is-empty');
    const msgs = session.messages;
    renderedFrom = Math.max(0, msgs.length - FIRST_RENDER);
    const frag = document.createDocumentFragment();
    for (let i = renderedFrom; i < msgs.length; i++) frag.appendChild(buildMessage(msgs[i], { deferHeavy: true }));
    thread.appendChild(frag);
    fillViewport();
    scrollToBottom(false);
  }

  function extendHistory() {
    const session = activeSession();
    if (!session || renderedFrom <= 0) return;
    const thread = $('#thread');
    const from = Math.max(0, renderedFrom - HISTORY_CHUNK);
    const frag = document.createDocumentFragment();
    for (let i = from; i < renderedFrom; i++) {
      frag.appendChild(buildMessage(session.messages[i], { deferHeavy: true }));
    }
    const prev = thread.scrollHeight;
    thread.insertBefore(frag, thread.firstChild);
    thread.scrollTop += thread.scrollHeight - prev;
    renderedFrom = from;
  }

  function fillViewport() {
    const thread = $('#thread');
    let guard = 0;
    while (renderedFrom > 0 && thread.scrollHeight <= thread.clientHeight + 8 && guard++ < 8) extendHistory();
  }

  function rebuildMessage(m) {
    const el = document.querySelector(`.msg[data-id="${m.id}"]`);
    if (!el) return renderThread();
    el.replaceWith(buildMessage(m));
  }

  /* ---------------- 滚动 ---------------- */

  function nearBottom() {
    const thread = $('#thread');
    return thread.scrollHeight - thread.scrollTop - thread.clientHeight < 140;
  }

  function scrollToBottom(smooth = false) {
    const thread = $('#thread');
    if (smooth) thread.scrollTo({ top: thread.scrollHeight, behavior: 'smooth' });
    else thread.scrollTop = thread.scrollHeight;
  }

  function updateToBottom() {
    const thread = $('#thread');
    const show = thread.scrollHeight > thread.clientHeight + 40 && !nearBottom();
    $('#btnToBottom').hidden = !show;
  }

  /* =========================================================
   * 流式事件
   * ========================================================= */

  let rafPending = false;

  function scheduleStream() {
    if (rafPending) return;
    rafPending = true;
    requestAnimationFrame(() => {
      rafPending = false;
      applyStream();
    });
  }

  function applyStream() {
    const run = state.run;
    if (!run) return;
    const el = run.dom?.el?.isConnected
      ? run.dom.el
      : document.querySelector(`.msg[data-id="${run.message.id}"]`);
    if (!el) return;
    // 一帧内反复查到的是同一批节点，缓存到 run 上
    if (el !== run.dom?.el) {
      run.dom = {
        el,
        content: el.querySelector('.content'),
        steps: el.querySelector('.steps'),
        stepsBody: el.querySelector('.steps-body'),
        stepsCount: el.querySelector('.steps-count'),
        sources: el.querySelector('.sources'),
      };
    }
    const dom = run.dom;
    const m = run.message;
    const stick = nearBottom();
    dom.content.innerHTML = mdHtml(m.content || '');

    const steps = Array.isArray(m.steps) ? m.steps : [];
    const shown = visibleSteps(steps);
    const hasSteps = shown.length > 0;
    const box = dom.steps;
    box.hidden = !hasSteps;
    if (hasSteps) {
      const body = dom.stepsBody;
      const stickThink = body.scrollHeight - body.scrollTop - body.clientHeight < 48;
      const prevTop = body.scrollTop;
      body.innerHTML = stepsHtml(steps);
      dom.stepsCount.textContent = `${shown.length} 步`;
      body.scrollTop = stickThink ? body.scrollHeight : prevTop;
    }

    if (m.sources?.length) {
      const sbox = dom.sources;
      sbox.hidden = false;
      sbox.innerHTML = sourcesHtml(m.sources);
    }
    if (docOpen()) renderDoc(activeSession());
    if (stick) scrollToBottom(false);
    updateToBottom();
  }

  function setRunNote(text) {
    const note = $('#runNote');
    if (text) {
      note.hidden = false;
      note.textContent = text;
    } else {
      note.hidden = true;
      note.textContent = '';
    }
  }

  function applyEvent(run, event) {
    const m = run.message;
    switch (event.type) {
      case 'run-start':
        break;
      case 'model':
        if (event.model) m.model = event.model;
        break;
      case 'phase':
        m.phase = event.phase === 'answer' ? 'answer' : 'prepare';
        if (m.phase === 'answer') {
          setRunNote('');
          const box = document.querySelector(`.msg[data-id="${m.id}"] .steps`);
          if (box) box.open = false;
        }
        scheduleStream();
        break;
      case 'status':
        setRunNote(event.text || '');
        break;
      case 'step':
        if (event.step?.id) upsertStep(m, event.step);
        scheduleStream();
        break;
      case 'step-delta': {
        const step = (m.steps || []).find((x) => x.id === event.id);
        if (step) step.text = (step.text || '') + (event.text || '');
        scheduleStream();
        break;
      }
      case 'tool-result': {
        const step = (m.steps || []).find((x) => x.id === event.id);
        if (step) Object.assign(step, { state: event.state || 'done', ok: event.ok, summary: event.summary });
        scheduleStream();
        break;
      }
      case 'approval-request': {
        if (state.allowAll) {
          upsertStep(m, {
            id: `approval-${event.id}`,
            kind: 'approval',
            state: 'done',
            stepId: event.id,
            title: `已自动允许：${event.name || '操作'}`,
            risk: event.risk,
            decided: true,
          });
          setRunNote('Allow All：已自动批准');
          if (run.runId) silo.agent.approve(run.runId, event.id, true).catch(() => {});
          scheduleStream();
          break;
        }
        upsertStep(m, {
          id: `approval-${event.id}`,
          kind: 'approval',
          state: 'running',
          stepId: event.id,
          title: `需要审批：${event.name || '操作'}`,
          risk: event.risk,
        });
        setRunNote('等待你审批…');
        scheduleStream();
        break;
      }
      case 'clarify': {
        const qs = Array.isArray(event.questions) ? event.questions : [];
        const as = Array.isArray(event.assumptions) ? event.assumptions : [];
        if (qs.length || as.length) {
          upsertStep(m, {
            id: 'clarify',
            kind: 'clarify',
            state: 'done',
            questions: qs,
            assumptions: as,
          });
          const s = state.sessions.find((c) => c.id === run.sessionId);
          if (s && as.length) s.progress.assumptions = as.map((a) => `- ${a}`).join('\n');
          if (docOpen() && s) renderDoc(s);
        }
        scheduleStream();
        break;
      }
      case 'tools': {
        const s = state.sessions.find((c) => c.id === run.sessionId);
        if (s) {
          s.toolPlan = normalizeToolPlan(event);
          persistSessions();
          const names = (s.toolPlan?.tools || []).slice();
          if (s.toolPlan?.todo) names.push('todo');
          setRunNote(names.length ? `工具：${names.join(' · ')}` : '直接作答');
        }
        scheduleStream();
        break;
      }
      case 'plan':
        if (Array.isArray(event.plan)) {
          const s = state.sessions.find((c) => c.id === run.sessionId);
          if (s) {
            const had = s.plan.length > 0;
            s.plan = event.plan;
            if (!had && event.plan.length) state.planOpen = true;
            renderProgress();
          }
        }
        break;
      case 'progress':
        if (event.progress) {
          const s = state.sessions.find((c) => c.id === run.sessionId);
          if (s) {
            s.progress = { ...s.progress, ...event.progress };
            if (docOpen()) renderDoc(s);
            syncCanvasProgress(s);
          }
        }
        break;
      case 'sources':
        m.sources = Array.isArray(event.sources) ? event.sources : [];
        break;
      case 'delta':
        m.content += event.text || '';
        scheduleStream();
        break;
      case 'usage':
        m.usage = event.usage;
        break;
      case 'error': {
        m.status = 'error';
        m.error = event.message || '请求失败';
        toast(m.error, 'error');
        break;
      }
      case 'done':
        if (typeof event.reasoning === 'string' && event.reasoning.trim()) {
          m.reasoning = event.reasoning.slice(0, 30000);
        }
        finalizeRun(run, event.aborted ? 'stopped' : 'done');
        break;
      default:
        break;
    }
  }

  function upsertStep(asst, patch) {
    if (!Array.isArray(asst.steps)) asst.steps = [];
    const idx = asst.steps.findIndex((s) => s.id === patch.id);
    if (idx >= 0) asst.steps[idx] = { ...asst.steps[idx], ...patch };
    else asst.steps.push({ ...patch });
  }

  function finalizeRun(run, status) {
    if (state.run !== run) return;
    const m = run.message;
    m.status = status === 'stopped' ? 'stopped' : m.status === 'error' ? 'error' : 'done';
    m.elapsed = (performance.now() - run.startedAt) / 1000;
    m.phase = m.status;
    for (const step of m.steps || []) {
      if (step.state === 'running') step.state = m.status === 'done' ? 'done' : 'stopped';
    }
    if (m.usage?.completion_tokens) m.tokens = m.usage.completion_tokens;
    const session = state.sessions.find((c) => c.id === run.sessionId);
    if (session) session.updatedAt = Date.now();
    state.run = null;
    state.pendingEvents.clear();
    setBusy(false);
    setRunNote('');
    persistSessions(true);
    rebuildMessage(m);
    renderProgress();
    renderSessions();
    updateToBottom();
    focusInput();
    if (session && m.status === 'done') maybeTitle(session);
  }

  function startRun(session, message, { webSearch, resumeMode, historyOverride } = {}) {
    const history =
      historyOverride ||
      session.messages
        .filter(
          (m) =>
            m.id !== message.id &&
            (m.role === 'user' || m.role === 'assistant') &&
            ((m.content && m.content.trim()) || m.images?.length)
        )
        .map((m) => ({
          role: m.role,
          content: m.content || '',
          ...(m.role === 'user' && m.images?.length ? { images: m.images } : {}),
          ...(m.role === 'assistant' && m.reasoning ? { reasoning: m.reasoning } : {}),
        }));

    const run = {
      sessionId: session.id,
      message,
      startedAt: performance.now(),
      runId: null,
    };
    state.pendingEvents.clear();
    state.run = run;
    setBusy(true);
    setRunNote(resumeMode ? '继续处理…' : '正在准备…');

    const options = {
      webSearch,
      sessionId: session.id,
      plan: session.plan,
      progress: session.progress,
      toolPlan: session.toolPlan || null,
    };
    const starter = resumeMode
      ? silo.agent.resume(history, { ...options, resume: resumeMode })
      : silo.agent.start(history, options);

    starter
      .then(({ runId }) => {
        run.runId = runId;
        const buffered = state.pendingEvents.get(runId) || [];
        state.pendingEvents.delete(runId);
        for (const ev of buffered) if (state.run === run) applyEvent(run, ev);
      })
      .catch((e) => {
        message.status = 'error';
        message.error = e?.message || '启动失败';
        finalizeRun(run, 'error');
      });
  }

  /** 停止后：从当前项继续（默认）或扔掉旧计划重新规划 */
  function resumeRun(msgId, mode) {
    const session = activeSession();
    if (!session || state.run) return;
    const idx = session.messages.findIndex((m) => m.id === msgId);
    if (idx < 0) return;
    let lastUser = -1;
    for (let i = session.messages.length - 1; i >= 0; i--) {
      if (session.messages[i].role === 'user') {
        lastUser = i;
        break;
      }
    }
    if (lastUser < 0) return;
    const history = session.messages
      .slice(0, lastUser + 1)
      .filter(
        (m) =>
          (m.role === 'user' || m.role === 'assistant') &&
          ((m.content && m.content.trim()) || m.images?.length)
      )
      .map((m) => ({
        role: m.role,
        content: m.content || '',
        ...(m.role === 'user' && m.images?.length ? { images: m.images } : {}),
        ...(m.role === 'assistant' && m.reasoning ? { reasoning: m.reasoning } : {}),
      }));

    const asst = newAssistantMessage();
    session.messages.push(asst);
    session.updatedAt = Date.now();
    state.planOpen = session.plan.length > 0;
    persistSessions(true);
    renderThread();
    scrollToBottom(false);
    startRun(session, asst, {
      webSearch: state.webSearch,
      resumeMode: mode === 'replan' ? 'replan' : 'continue',
      historyOverride: history,
    });
  }

  function stopRun() {
    const run = state.run;
    if (!run) return;
    if (run.runId) silo.agent.cancel(run.runId).catch(() => {});
    else finalizeRun(run, 'stopped');
  }

  async function maybeTitle(session) {
    if (!session.autoTitle) return;
    session.autoTitle = false;
    try {
      const msgs = session.messages.filter((m) => m.content || m.images?.length).slice(-2);
      const title = await silo.title.generate(
        msgs.map((m) => ({
          role: m.role,
          content: m.content || (m.images?.length ? `（${m.images.length} 张图片）` : ''),
        }))
      );
      if (title) {
        session.title = title;
        session.updatedAt = Date.now();
        persistSessions(true);
        renderSessions();
      }
    } catch {}
  }

  /* =========================================================
   * 发送
   * ========================================================= */

  function setBusy(busy) {
    $('#btnSend').hidden = busy;
    $('#btnStop').hidden = !busy;
    $('#input').disabled = false;
    updateSendState();
  }

  function updateSendState() {
    const has = $('#input').value.trim().length > 0 || state.attachments.length > 0 || state.images.length > 0;
    $('#btnSend').disabled = !has || !!state.run;
  }

  function langOf(name) {
    const ext = String(name).split('.').pop().toLowerCase();
    const map = {
      js: 'js', mjs: 'js', cjs: 'js', ts: 'ts', tsx: 'tsx', jsx: 'jsx', py: 'python', rb: 'ruby',
      go: 'go', rs: 'rust', java: 'java', c: 'c', h: 'c', cpp: 'cpp', hpp: 'cpp', cs: 'csharp',
      php: 'php', sh: 'bash', ps1: 'powershell', sql: 'sql', html: 'html', css: 'css', scss: 'scss',
      json: 'json', yml: 'yaml', yaml: 'yaml', md: 'markdown', txt: 'text', csv: 'text', log: 'text',
      xml: 'xml', toml: 'ini', ini: 'ini',
    };
    return map[ext] || 'text';
  }

  async function sendMessage() {
    if (state.run) return;
    if (!state.config?.hasApiKey && !state.config?.mock) {
      toast('还没有配置 API Key', 'error');
      openSettings();
      return;
    }

    const ta = $('#input');
    const text = String(ta.value || '').trim();
    const atts = state.attachments.slice();
    const images = state.images.slice();
    if (!text && !atts.length && !images.length) return;

    let imageIds = [];
    if (images.length) {
      try {
        setRunNote('正在保存图片…');
        for (const img of images) {
          const res = await silo.images.upload(img.dataUrl);
          if (res?.id) imageIds.push(res.id);
          else throw new Error(res?.error || '上传失败');
        }
      } catch (e) {
        setRunNote('');
        toast(`图片保存失败：${e.message || e}`, 'error');
        return;
      }
      setRunNote('');
    }

    let session = activeSession();
    if (!session) session = createSession({ silent: true });

    let content = text;
    if (atts.length) {
      const blocks = atts.map((a) => `📎 附件：${a.name}\n\`\`\`${langOf(a.name)}\n${a.content}\n\`\`\``);
      content += (content ? '\n\n' : '') + blocks.join('\n\n');
    }

    // 工具集与是否需要 todo 由后端开工前的一次模型调用决定
    session.progress.originalTask = content.slice(0, 8000);

    const userMsg = { id: uid(), role: 'user', content, ts: Date.now(), ...(imageIds.length ? { images: imageIds } : {}) };
    session.messages.push(userMsg);
    if (session.autoTitle) session.title = titleFrom(text || images[0]?.name || atts[0]?.name || '新任务');
    session.updatedAt = Date.now();

    const asst = newAssistantMessage();
    session.messages.push(asst);

    ta.value = '';
    state.attachments = [];
    state.images = [];
    renderAttachments();
    autosize();
    persistSessions(true);

    if (state.sessions[0] !== session) {
      state.sessions = [session, ...state.sessions.filter((c) => c.id !== session.id)];
    }
    renderSessions();
    renderThread();
    scrollToBottom(true);
    updateSendState();

    startRun(session, asst, { webSearch: state.webSearch });
  }

  /* =========================================================
   * 消息操作
   * ========================================================= */

  function copyText(text, btn) {
    const done = () => {
      if (btn) {
        const old = btn.textContent;
        btn.textContent = '已复制';
        setTimeout(() => (btn.textContent = old), 1200);
      } else toast('已复制', 'ok');
    };
    if (navigator.clipboard?.writeText) {
      navigator.clipboard.writeText(text).then(done, () => toast('复制失败', 'error'));
    } else {
      const ta = document.createElement('textarea');
      ta.value = text;
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      ta.remove();
      done();
    }
  }

  function regenerate(msgId) {
    const session = activeSession();
    if (!session || state.run) return;
    const idx = session.messages.findIndex((m) => m.id === msgId);
    if (idx < 0) return;
    session.messages.splice(idx);
    const last = session.messages[session.messages.length - 1];
    if (!last || last.role !== 'user') {
      renderThread();
      return;
    }
    const asst = newAssistantMessage();
    session.messages.push(asst);
    session.updatedAt = Date.now();
    persistSessions(true);
    renderThread();
    scrollToBottom(false);
    startRun(session, asst, { webSearch: state.webSearch });
  }

  function regenerateLast() {
    const session = activeSession();
    if (!session || state.run) return;
    const last = [...session.messages].reverse().find((m) => m.role === 'assistant');
    if (!last) {
      toast('当前任务还没有可重新生成的回答');
      return;
    }
    regenerate(last.id);
  }

  /** Ctrl+Shift+C：复制最后一条回答 */
  function copyLastAnswer() {
    const session = activeSession();
    const last = [...(session?.messages || [])].reverse().find((m) => m.role === 'assistant' && m.content);
    if (!last) {
      toast('当前任务还没有可复制的回答');
      return;
    }
    copyText(last.content, null);
  }

  async function editMessage(msgId) {
    const session = activeSession();
    if (!session || state.run) return;
    const idx = session.messages.findIndex((m) => m.id === msgId);
    if (idx < 0 || session.messages[idx].role !== 'user') return;
    const m = session.messages[idx];
    const imgs = [];
    for (const ref of m.images || []) {
      const res = await silo.images.dataUrl(ref);
      if (res?.dataUrl) imgs.push({ name: '图片', dataUrl: res.dataUrl });
    }
    session.messages.splice(idx);
    session.updatedAt = Date.now();
    persistSessions(true);
    renderThread();
    const ta = $('#input');
    ta.value = m.content;
    if (imgs.length) {
      state.images = imgs;
      renderAttachments();
    }
    focusInput();
    ta.setSelectionRange(ta.value.length, ta.value.length);
    updateSendState();
  }

  function deleteMessage(msgId) {
    const session = activeSession();
    if (!session || state.run) return;
    const idx = session.messages.findIndex((m) => m.id === msgId);
    if (idx < 0) return;
    session.messages.splice(idx, 1);
    session.updatedAt = Date.now();
    persistSessions(true);
    renderThread();
    renderSessions();
  }

  /* =========================================================
   * 附件与图片
   * ========================================================= */

  const MAX_ATTACH = 6;
  const MAX_ATTACH_BYTES = 300 * 1024;
  const MAX_IMAGES = 6;
  const IMG_MAX_EDGE = 1024;
  const IMG_QUALITY = 0.82;
  const IMG_KEEP_BYTES = 700 * 1024;

  function readDataUrl(file) {
    return new Promise((resolve, reject) => {
      const r = new FileReader();
      r.onload = () => resolve(String(r.result || ''));
      r.onerror = () => reject(r.error || new Error('读取失败'));
      r.readAsDataURL(file);
    });
  }

  function shrinkImage(dataUrl) {
    return new Promise((resolve) => {
      const img = new Image();
      img.onload = () => {
        const w = img.naturalWidth || img.width;
        const h = img.naturalHeight || img.height;
        const scale = Math.min(1, IMG_MAX_EDGE / Math.max(w, h));
        if (scale >= 1 && dataUrl.length <= IMG_KEEP_BYTES) return resolve(dataUrl);
        const cw = Math.max(1, Math.round(w * scale));
        const ch = Math.max(1, Math.round(h * scale));
        const canvas = document.createElement('canvas');
        canvas.width = cw;
        canvas.height = ch;
        const ctx = canvas.getContext('2d');
        // JPEG 没有透明通道，先铺白底
        ctx.fillStyle = '#fff';
        ctx.fillRect(0, 0, cw, ch);
        ctx.drawImage(img, 0, 0, cw, ch);
        try {
          resolve(canvas.toDataURL('image/jpeg', IMG_QUALITY));
        } catch {
          resolve(dataUrl);
        }
      };
      img.onerror = () => resolve(dataUrl);
      img.src = dataUrl;
    });
  }

  async function addImages(fileList) {
    const files = Array.from(fileList || []).filter((f) => /^image\//i.test(f.type || ''));
    if (!files.length) return;
    for (const f of files) {
      if (state.images.length >= MAX_IMAGES) {
        toast(`最多 ${MAX_IMAGES} 张图片`, 'error');
        break;
      }
      try {
        const raw = await readDataUrl(f);
        const dataUrl = await shrinkImage(raw);
        state.images.push({ name: f.name || '粘贴的图片', dataUrl });
      } catch {
        toast(`${f.name || '图片'} 读取失败`, 'error');
      }
    }
    renderAttachments();
  }

  async function addFiles(fileList) {
    const all = Array.from(fileList || []);
    const imgs = all.filter((f) => /^image\//i.test(f.type || ''));
    if (imgs.length) await addImages(imgs);
    const files = all.filter((f) => !/^image\//i.test(f.type || '')).slice(0, MAX_ATTACH);
    for (const f of files) {
      if (state.attachments.length >= MAX_ATTACH) {
        toast(`最多 ${MAX_ATTACH} 个附件`, 'error');
        break;
      }
      if (f.size > MAX_ATTACH_BYTES) {
        toast(`${f.name} 超过 300KB`, 'error');
        continue;
      }
      try {
        const content = await f.text();
        state.attachments.push({ name: f.name, content: content.slice(0, MAX_ATTACH_BYTES) });
      } catch {
        toast(`${f.name} 读取失败`, 'error');
      }
    }
    renderAttachments();
  }

  function renderAttachments() {
    const box = $('#attachments');
    if (!state.images.length && !state.attachments.length) {
      box.hidden = true;
      box.innerHTML = '';
      updateSendState();
      return;
    }
    box.hidden = false;
    box.innerHTML = '';
    state.images.forEach((img, i) => {
      const el = document.createElement('span');
      el.className = 'chip';
      el.title = img.name;
      const im = document.createElement('img');
      im.src = img.dataUrl;
      im.alt = img.name;
      const name = document.createElement('span');
      name.className = 'name';
      name.textContent = img.name;
      const rm = document.createElement('button');
      rm.type = 'button';
      rm.className = 'rm';
      rm.title = '移除';
      rm.textContent = '✕';
      rm.addEventListener('click', () => {
        state.images.splice(i, 1);
        renderAttachments();
      });
      el.append(im, name, rm);
      box.appendChild(el);
    });
    state.attachments.forEach((a, i) => {
      const el = document.createElement('span');
      el.className = 'chip';
      const name = document.createElement('span');
      name.className = 'name';
      name.textContent = a.name;
      const rm = document.createElement('button');
      rm.type = 'button';
      rm.className = 'rm';
      rm.title = '移除';
      rm.textContent = '✕';
      rm.addEventListener('click', () => {
        state.attachments.splice(i, 1);
        renderAttachments();
      });
      el.append(name, rm);
      box.appendChild(el);
    });
    updateSendState();
  }

  let viewerReturnFocus = null;

  function openImageViewer(src) {
    const v = $('#imgViewer');
    viewerReturnFocus = document.activeElement;
    v.querySelector('img').src = src;
    v.hidden = false;
    v.focus();
  }

  function closeImageViewer() {
    const v = $('#imgViewer');
    if (!v || v.hidden) return;
    v.hidden = true;
    v.querySelector('img').removeAttribute('src');
    const back = viewerReturnFocus;
    viewerReturnFocus = null;
    if (back && back.isConnected) back.focus();
  }

  /* =========================================================
   * 输入区
   * ========================================================= */

  function autosize() {
    const ta = $('#input');
    ta.style.height = 'auto';
    ta.style.height = Math.min(ta.scrollHeight, window.innerHeight * 0.4) + 'px';
  }

  function focusInput() {
    const ta = $('#input');
    ta.focus();
    const len = ta.value.length;
    try {
      ta.setSelectionRange(len, len);
    } catch {}
  }

  function toggleWeb(force) {
    state.webSearch = force === undefined ? !state.webSearch : !!force;
    persistUi();
    updateAttachMenu();
    toast(state.webSearch ? '已开启联网检索' : '已关闭联网检索');
  }

  /** Allow All：所有写入/控制类工具调用自动批准；开启时需确认 */
  function toggleAllowAll(force) {
    const next = force === undefined ? !state.allowAll : !!force;
    if (next && !state.allowAll) {
      const ok = window.confirm('开启 Allow All 后，所有写入/控制操作将自动批准，不再逐次询问。确定开启？');
      if (!ok) return;
    }
    state.allowAll = next;
    persistUi();
    syncAllowAllBadge();
    toast(next ? 'Allow All 已开启：自动批准工具调用' : 'Allow All 已关闭：恢复逐次审批');
    if (next) approvePendingApprovals();
  }

  /** 开启 Allow All 时把当前挂起的审批一并放行 */
  function approvePendingApprovals() {
    const run = state.run;
    if (!run?.runId) return;
    const ids = (run.message.steps || [])
      .filter((s) => s.kind === 'approval' && s.state === 'running')
      .map((s) => s.stepId)
      .filter(Boolean);
    for (const stepId of ids) {
      silo.agent
        .approve(run.runId, stepId, true)
        .then((res) => {
          if (!res?.ok) return;
          const step = (run.message.steps || []).find((s) => s.kind === 'approval' && s.stepId === stepId);
          if (step) {
            step.decided = true;
            step.state = 'done';
            step.title = String(step.title || '操作').replace(/^需要审批：/, '已自动允许：');
          }
          scheduleStream();
        })
        .catch(() => {});
    }
  }

  /* ---------------- 附件菜单 ---------------- */

  function openAttachMenu() {
    const menu = $('#attachMenu');
    menu.hidden = false;
    updateAttachMenu();
    positionAttachMenu();
    const first = menu.querySelector('.menu-item');
    if (first) first.focus();
  }

  function closeAttachMenu({ restoreFocus = true } = {}) {
    const menu = $('#attachMenu');
    if (menu.hidden) return;
    menu.hidden = true;
    if (restoreFocus) focusInput();
  }

  function positionAttachMenu() {
    const menu = $('#attachMenu');
    const btn = $('#btnAttach');
    const r = btn.getBoundingClientRect();
    menu.style.left = `${Math.max(12, r.left)}px`;
    menu.style.top = `${Math.max(12, r.top - menu.offsetHeight - 8)}px`;
  }

  function updateAttachMenu() {
    const web = $('#attachMenu [data-act="web"]');
    if (web) web.setAttribute('aria-checked', String(state.webSearch));
  }

  function moveAttachCursor(delta) {
    const items = $$('#attachMenu .menu-item');
    if (!items.length) return;
    const current = items.findIndex((el) => el === document.activeElement || el.classList.contains('is-cursor'));
    let next = current < 0 ? (delta > 0 ? 0 : items.length - 1) : current + delta;
    next = Math.max(0, Math.min(items.length - 1, next));
    items.forEach((el, i) => el.classList.toggle('is-cursor', i === next));
    items[next].focus();
  }

  /* =========================================================
   * 命令面板
   * ========================================================= */

  function menuPages() {
    return [
      {
        id: 'panel',
        label: '面板',
        items: [
          { id: 'sidebar', key: 'b', label: '任务侧栏', hint: 'Ctrl B', run: () => toggleSidebar() },
          { id: 'files', key: 'c', label: '文件画布', hint: 'Ctrl K C', run: () => window.SiloCanvas && SiloCanvas.toggle('files') },
          { id: 'progress-canvas', key: 'p', label: '进度画布（计划 / 状态文档）', hint: 'Ctrl K P', run: () => window.SiloCanvas && SiloCanvas.toggle('progress') },
          { id: 'terminal-canvas', key: 't', label: '终端画布', hint: 'Ctrl K T', run: () => window.SiloCanvas && SiloCanvas.toggle('terminal') },
          { id: 'browser-canvas', key: 'w', label: '网页画布（搜索 / 读正文）', hint: 'Ctrl K W', run: () => window.SiloCanvas && SiloCanvas.toggle('browser') },
          { id: 'progress', key: 'j', label: '进度面板（TODO）', hint: '', run: () => toggleProgress() },
          { id: 'doc', key: 'd', label: '状态文档（浮层）', hint: '', run: () => openDocSheet() },
        ],
      },
      {
        id: 'task',
        label: '任务',
        items: [
          { id: 'new', key: 'n', label: '新任务', hint: 'Ctrl N', run: () => createSession() },
          { id: 'search', key: 'f', label: '搜索任务', hint: '', run: () => focusTaskSearch() },
        ],
      },
      {
        id: 'run',
        label: '运行',
        items: [
          { id: 'regen', key: 'r', label: '重新生成上一条回答', hint: '', run: () => regenerateLast() },
          { id: 'copy', key: 'y', label: '复制上一条回答', hint: '', run: () => copyLastAnswer() },
          {
            id: 'web',
            key: 'w',
            label: state.webSearch ? '关闭联网检索' : '开启联网检索',
            hint: '',
            run: () => toggleWeb(),
          },
          {
            id: 'allow-all',
            key: 'a',
            label: state.allowAll ? '关闭 Allow All（自动批准）' : '开启 Allow All（自动批准）',
            hint: state.allowAll ? '当前：开' : '当前：关',
            run: () => toggleAllowAll(),
          },
        ],
      },
      {
        id: 'look',
        label: '外观',
        items: [
          { id: 'theme', key: 'l', label: '切换主题', hint: `当前 ${state.themeSource}`, run: () => cycleTheme() },
          { id: 'material', key: 'g', label: '切换材质', hint: `当前 ${MATERIAL_LABEL[state.material]}`, run: () => cycleMaterial() },
        ],
      },
      {
        id: 'data',
        label: '数据',
        items: [
          { id: 'export', key: 'e', label: '导出当前任务（Markdown）', hint: '', run: () => exportCurrent() },
          { id: 'export-all', key: 'a', label: '导出全部任务（JSON）', hint: '', run: () => exportAll() },
          { id: 'import', key: 'i', label: '导入任务备份', hint: '', run: () => $('#importFile').click() },
          { id: 'data-dir', key: 'd', label: '打开数据目录', hint: '', run: () => silo.app.openDataDir() },
          {
            id: 'clear',
            key: 'x',
            label: '清空全部任务',
            hint: '',
            run: () => {
              if (window.confirm('清空全部任务？此操作不可撤销。')) clearAll();
            },
          },
        ],
      },
      {
        id: 'other',
        label: '其他',
        items: [
          { id: 'settings', key: 's', label: '设置', hint: 'Ctrl ,', run: () => openSettings() },
          { id: 'help', key: 'h', label: '键盘快捷键', hint: 'Ctrl /', run: () => openHelp() },
          { id: 'msg-actions', key: 'm', label: '聚焦消息操作', hint: '', run: () => focusMessageActions() },
          { id: 'image', key: 'u', label: '添加图片', hint: 'Ctrl U', run: () => $('#imageInput').click() },
          { id: 'file', key: 'o', label: '添加文件', hint: 'Ctrl O', run: () => $('#fileInput').click() },
        ],
      },
    ];
  }

  function allMenuItems() {
    return menuPages().flatMap((p) => p.items);
  }

  function menuOpen() {
    return !$('#paletteLayer').hidden;
  }

  function loadMenuRecent() {
    const j = lsJson(K_MENU, []);
    state.menuRecent = Array.isArray(j) ? j.filter((x) => typeof x === 'string').slice(0, 12) : [];
  }

  function rememberMenu(id) {
    state.menuRecent = [id, ...state.menuRecent.filter((x) => x !== id)].slice(0, 12);
    lsSet(K_MENU, JSON.stringify(state.menuRecent));
  }

  function simpleItems() {
    const byId = new Map(allMenuItems().map((it) => [it.id, it]));
    const out = [];
    for (const id of state.menuRecent) {
      const it = byId.get(id);
      if (it && !out.includes(it)) out.push(it);
    }
    for (const id of ['progress-canvas', 'files', 'terminal-canvas', 'doc', 'new', 'web', 'allow-all', 'settings', 'help']) {
      const it = byId.get(id);
      if (it && !out.includes(it)) out.push(it);
    }
    return out.slice(0, 9);
  }

  function openMenu() {
    const layer = $('#paletteLayer');
    if (!layer.hidden) {
      if (state.menu.mode === 'simple') {
        state.menu.mode = 'detailed';
        state.menu.page = 0;
        state.menu.cursor = 0;
        state.menu.query = '';
        state.menu.focus = 'list';
        $('#paletteInput').value = '';
        renderMenu();
        return;
      }
      closeMenu();
      return;
    }
    closeAttachMenu({ restoreFocus: false });
    layer.hidden = false;
    state.menu = { mode: 'simple', page: 0, cursor: 0, query: '', focus: 'list', items: [] };
    $('#paletteInput').value = '';
    renderMenu();
  }

  function closeMenu({ restoreFocus = true } = {}) {
    const layer = $('#paletteLayer');
    if (layer.hidden) return;
    layer.hidden = true;
    state.menu.query = '';
    state.menu.focus = 'list';
    $('#paletteInput').value = '';
    if (restoreFocus) focusInput();
  }

  function focusMenuItem() {
    const el = $$('#paletteList .palette-item')[state.menu.cursor];
    if (el) {
      el.focus();
      el.scrollIntoView({ block: 'nearest' });
    }
  }

  function renderMenu() {
    const pages = menuPages();
    const query = state.menu.query.trim().toLowerCase();
    const tabs = $('#paletteTabs');
    const box = $('#paletteList');
    const foot = $('#paletteFoot');
    const showTabs = !query && state.menu.mode === 'detailed';

    let items;
    if (query) {
      items = allMenuItems().filter((it) => `${it.label} ${it.hint || ''} ${it.key}`.toLowerCase().includes(query));
    } else if (state.menu.mode === 'detailed') {
      state.menu.page = Math.max(0, Math.min(pages.length - 1, state.menu.page));
      items = pages[state.menu.page].items;
    } else {
      items = simpleItems();
    }
    state.menu.items = items;
    state.menu.cursor = Math.max(0, Math.min(items.length - 1, state.menu.cursor));

    tabs.hidden = !showTabs;
    if (showTabs) {
      tabs.innerHTML = '';
      pages.forEach((p, i) => {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = 'palette-tab';
        b.setAttribute('role', 'tab');
        b.setAttribute('aria-selected', String(i === state.menu.page));
        b.textContent = p.label;
        b.addEventListener('click', () => {
          state.menu.page = i;
          state.menu.cursor = 0;
          renderMenu();
          state.menu.focus = 'list';
          focusMenuItem();
        });
        tabs.appendChild(b);
      });
    }

    box.innerHTML = '';
    if (!items.length) {
      const d = document.createElement('div');
      d.className = 'palette-empty';
      d.textContent = query ? '没有匹配的命令' : '没有命令';
      box.appendChild(d);
      foot.innerHTML = '';
      $('#paletteInput').focus();
      return;
    }

    items.forEach((it, i) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'palette-item' + (i === state.menu.cursor ? ' is-cursor' : '');
      btn.setAttribute('role', 'option');
      btn.setAttribute('aria-selected', String(i === state.menu.cursor));
      btn.dataset.id = it.id;
      btn.innerHTML =
        '<span class="label">' + esc(it.label) + '</span>' +
        (it.hint ? '<span class="hint">' + esc(it.hint) + '</span>' : '') +
        '<span class="key">' + esc(it.key || '') + '</span>';
      btn.addEventListener('click', () => runMenuItem(i));
      box.appendChild(btn);
    });

    // 鼠标移动只绑一条委托监听，避免每次渲染 N 个监听器
    box.onmousemove = (e) => {
      const btn = e.target.closest('.palette-item');
      if (!btn) return;
      const i = items.findIndex((it) => it.id === btn.dataset.id);
      if (i < 0 || state.menu.cursor === i) return;
      state.menu.cursor = i;
      $$('.palette-item', box).forEach((el, n) => {
        el.classList.toggle('is-cursor', n === i);
        el.setAttribute('aria-selected', String(n === i));
      });
    };

    foot.innerHTML = showTabs
      ? '<kbd>↑</kbd><kbd>↓</kbd> 选择 · <kbd>←</kbd><kbd>→</kbd> 翻页 · <kbd>Enter</kbd> 执行 · <kbd>/</kbd> 搜索 · <kbd>Esc</kbd> 关闭'
      : '<kbd>↑</kbd><kbd>↓</kbd> 选择 · <kbd>Enter</kbd> 执行 · <kbd>/</kbd> 搜索 · <kbd>Ctrl K</kbd> 详细版 · <kbd>Esc</kbd> 关闭';

    if (state.menu.focus === 'search') $('#paletteInput').focus();
    else focusMenuItem();
  }

  function runMenuItem(index) {
    const item = (state.menu.items || [])[index];
    if (!item) return;
    rememberMenu(item.id);
    closeMenu({ restoreFocus: false });
    try {
      item.run();
    } catch {}
  }

  function moveMenuCursor(delta) {
    const items = state.menu.items || [];
    if (!items.length) return;
    state.menu.cursor = Math.max(0, Math.min(items.length - 1, state.menu.cursor + delta));
    const els = $$('#paletteList .palette-item');
    els.forEach((el, i) => {
      el.classList.toggle('is-cursor', i === state.menu.cursor);
      el.setAttribute('aria-selected', String(i === state.menu.cursor));
    });
    const cur = els[state.menu.cursor];
    if (cur) {
      cur.focus();
      cur.scrollIntoView({ block: 'nearest' });
    }
  }

  function moveMenuPage(delta) {
    if (state.menu.mode !== 'detailed' || state.menu.query) return;
    const pages = menuPages();
    state.menu.page = (state.menu.page + delta + pages.length) % pages.length;
    state.menu.cursor = 0;
    renderMenu();
  }

  /** 返回 true 表示按键已被菜单消费 */
  function handleMenuKey(e) {
    if (!menuOpen()) return false;
    const key = e.key;
    const inSearch = document.activeElement === $('#paletteInput');

    if (key === 'Escape') {
      e.preventDefault();
      closeMenu();
      return true;
    }
    if (key === 'Tab') {
      e.preventDefault();
      if (inSearch) {
        state.menu.focus = 'list';
        focusMenuItem();
      } else {
        state.menu.focus = 'search';
        $('#paletteInput').focus();
      }
      return true;
    }
    if (key === '/' && !inSearch) {
      e.preventDefault();
      state.menu.focus = 'search';
      $('#paletteInput').focus();
      return true;
    }
    if (key === 'ArrowDown') {
      e.preventDefault();
      if (inSearch) {
        state.menu.focus = 'list';
        focusMenuItem();
      } else {
        moveMenuCursor(1);
      }
      return true;
    }
    if (key === 'ArrowUp') {
      e.preventDefault();
      if (!inSearch) moveMenuCursor(-1);
      return true;
    }
    if (key === 'ArrowLeft' || key === 'ArrowRight') {
      if (state.menu.mode !== 'detailed' || state.menu.query) return false;
      e.preventDefault();
      moveMenuPage(key === 'ArrowRight' ? 1 : -1);
      return true;
    }
    if (key === 'Enter') {
      e.preventDefault();
      runMenuItem(state.menu.cursor);
      return true;
    }
    if (key === 'Backspace' && inSearch) {
      if (!$('#paletteInput').value) {
        e.preventDefault();
        state.menu.query = '';
        state.menu.focus = 'list';
        renderMenu();
      }
      return true;
    }
    if (!inSearch && key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
      const ch = key.toLowerCase();
      const idx = (state.menu.items || []).findIndex((it) => it.key === ch);
      if (idx >= 0) {
        e.preventDefault();
        runMenuItem(idx);
        return true;
      }
      state.menu.focus = 'search';
      $('#paletteInput').focus();
      return false;
    }
    return false;
  }

  /* =========================================================
   * 设置 / 帮助
   * ========================================================= */

  /* ---------- 设置分区导航（Sui.group 控件组） ---------- */

  let settingsNav = null;

  function settingsFirstFocusable(sec) {
    return $$('button, input, select, textarea, [tabindex]:not([tabindex="-1"])', sec)
      .find((el) => !el.disabled && !el.hidden);
  }

  /** 把设置面板左侧的分区列表交给控件组：↑↓ 选择分区，Enter / → 进入分区 */
  function initSettingsNav() {
    const nav = $('#settingsNav');
    const pane = $('#settingsPane');
    if (!nav || !pane || !window.Sui || settingsNav) return;

    const sections = $$('#settingsPane > .sec');
    if (!sections.length) return;

    nav.textContent = '';
    sections.forEach((sec, i) => {
      const title = sec.querySelector('h3');
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.dataset.suiItem = '';
      btn.dataset.index = String(i);
      btn.textContent = (title ? title.textContent : `分区 ${i + 1}`).trim();
      if (sec.id) btn.setAttribute('aria-controls', sec.id);
      nav.appendChild(btn);
    });

    let fromScroll = false;

    function goTo(index, focusFirst) {
      const sec = sections[index];
      if (!sec) return;
      sec.scrollIntoView({ block: 'start' });
      if (focusFirst) {
        const first = settingsFirstFocusable(sec);
        if (first) first.focus();
      }
    }

    settingsNav = window.Sui.group(nav, {
      label: '设置分区',
      ariaCurrent: 'true',
      onChange: (indices) => {
        if (!fromScroll) goTo(indices[0] || 0, false);
      }
    });

    nav.addEventListener('click', (e) => {
      const btn = e.target.closest('button[data-sui-item]');
      if (!btn) return;
      goTo(Number(btn.dataset.index) || 0, true);
    });

    // 内容区滚动时反向同步高亮，但不触发再次滚动
    function syncFromScroll() {
      if (!settingsNav) return;
      const paneTop = pane.getBoundingClientRect().top;
      let active = 0;
      sections.forEach((sec, i) => {
        if (sec.getBoundingClientRect().top - paneTop <= 24) active = i;
      });
      if (settingsNav.getSelection()[0] !== active) {
        fromScroll = true;
        settingsNav.select(active);
        fromScroll = false;
      }
    }
    pane.addEventListener('scroll', syncFromScroll);
  }

  async function refreshConfig() {
    try {
      state.config = await silo.config.get();
    } catch {
      state.config = null;
    }
  }

  async function openSettings() {
    await refreshConfig();
    fillSettingsForm();
    state.settingsDirty = false;
    state.clearKey = false;

    let info = {};
    try {
      info = await silo.app.info();
    } catch {}
    $('#cfgDataDir').textContent = info.dataDir || '—';
    $('#appVersion').textContent = info.version
      ? `Silo ${info.version}${info.mock ? ' · 模拟模式' : ''}`
      : '';

    closeAttachMenu({ restoreFocus: false });
    $('#settingsLayer').hidden = false;
    initSettingsNav();
    const pane = $('#settingsPane');
    if (pane) pane.scrollTop = 0;
    if (settingsNav) {
      settingsNav.refresh();
      settingsNav.select(0);
      settingsNav.focus(0);
      if (pane) pane.scrollTop = 0;
    } else {
      $('#cfgKey').focus();
    }
  }

  /** 把当前配置填进表单；API Key 不回显，只显示掩码提示 */
  function fillSettingsForm() {
    const c = state.config || {};
    $('#cfgKey').value = '';
    $('#cfgKey').placeholder = c.hasApiKey ? '已保存，留空则不修改' : 'sk-…';
    $('#cfgKeyHint').textContent = c.hasApiKey
      ? `已加密保存（${c.keyHint}）· 留空则不修改`
      : '尚未设置 API Key';
    $('#btnClearKey').disabled = !c.hasApiKey;

    const custom = !!c.baseUrl && c.baseUrl.replace(/\/+$/, '') !== DEFAULT_BASE_URL;
    $('#cfgProvider').value = custom ? 'custom' : 'deepseek';
    $('#baseField').hidden = !custom;
    $('#cfgBase').value = custom ? c.baseUrl || '' : DEFAULT_BASE_URL;

    $('#cfgModel').value = c.model || MODEL_FALLBACK;
    $('#cfgVisionModel').value = c.visionModel || '';
    $('#cfgVisionBase').value = c.visionBaseUrl || '';
    $('#cfgTemp').value = String(c.temperature ?? 1);
    $('#cfgThinking').value = c.thinkingEffort || '';
    $('#cfgMax').value = String(c.maxTokens ?? 8192);
    $('#cfgResults').value = String(c.searchResults ?? 6);
    $('#cfgPages').value = String(c.searchPages ?? 3);
    $('#cfgWorkspace').value = c.workspaceDir || '';
    $('#cfgTermTimeout').value = String(c.terminalTimeout ?? 120);
    $('#cfgSystem').value = String(c.systemPrompt || '');
    $('#settingsError').hidden = true;
    $('#settingsError').textContent = '';
    syncAppearanceControls();
  }

  async function saveSettings() {
    const btn = $('#btnSaveSettings');
    if (btn.disabled) return;
    const err = $('#settingsError');
    err.hidden = true;

    const custom = $('#cfgProvider').value === 'custom';
    const patch = {
      baseUrl: custom ? $('#cfgBase').value.trim() : DEFAULT_BASE_URL,
      model: $('#cfgModel').value.trim(),
      visionModel: $('#cfgVisionModel').value.trim(),
      visionBaseUrl: $('#cfgVisionBase').value.trim(),
      temperature: $('#cfgTemp').value,
      thinkingEffort: $('#cfgThinking').value,
      maxTokens: $('#cfgMax').value,
      searchResults: $('#cfgResults').value,
      searchPages: $('#cfgPages').value,
      workspaceDir: $('#cfgWorkspace').value.trim(),
      terminalTimeout: $('#cfgTermTimeout').value,
      terminalEnabled: ($('#segTerminal [aria-checked="true"]') || {}).dataset?.value !== 'off',
      systemPrompt: $('#cfgSystem').value,
    };
    const key = $('#cfgKey').value.trim();
    if (key) patch.apiKey = key;
    if (state.clearKey) patch.clearApiKey = true;

    btn.disabled = true;
    btn.textContent = '保存中…';
    try {
      const res = await silo.config.set(patch);
      if (!res?.ok) {
        err.hidden = false;
        err.textContent = res?.error || '保存失败';
        btn.focus();
        return;
      }
      state.config = { ...res.config, mock: state.config?.mock };
      state.clearKey = false;
      state.settingsDirty = false;
      fillSettingsForm();
      toast('设置已保存', 'ok');
    } catch (e) {
      err.hidden = false;
      err.textContent = e?.message || '保存失败';
    } finally {
      btn.disabled = false;
      btn.innerHTML = '保存 <kbd>Ctrl S</kbd>';
    }
  }

  function markSettingsDirty() {
    state.settingsDirty = true;
    const err = $('#settingsError');
    if (err && !err.hidden) err.hidden = true;
  }

  function toggleClearKey() {
    state.clearKey = !state.clearKey;
    const btn = $('#btnClearKey');
    const hint = $('#cfgKeyHint');
    if (state.clearKey) {
      btn.textContent = '取消清除';
      hint.textContent = '保存后将删除已存储的 Key';
    } else {
      btn.textContent = '清除';
      const c = state.config || {};
      hint.textContent = c.hasApiKey ? `已加密保存（${c.keyHint}）· 留空则不修改` : '尚未设置 API Key';
    }
    state.settingsDirty = true;
  }

  function closeSettings({ restoreFocus = true } = {}) {
    if (state.settingsDirty && !window.confirm('放弃未保存的设置修改？')) return false;
    state.settingsDirty = false;
    state.clearKey = false;
    $('#settingsLayer').hidden = true;
    if (restoreFocus) focusInput();
    return true;
  }

  async function testSearch() {
    const out = $('#searchTestOut');
    out.hidden = false;
    out.textContent = '正在检索…';
    try {
      const res = await silo.search.test('Silo 电脑操作 agent');
      if (res?.error) {
        out.textContent = `检索失败：${res.error}`;
        return;
      }
      const lines = [`共 ${res.sources.length} 条结果（查询词：${(res.queries || []).join(' / ')}）`];
      res.sources.slice(0, 8).forEach((s) => lines.push(`[${s.id}] ${s.title}\n    ${s.url}`));
      out.textContent = lines.join('\n');
    } catch (e) {
      out.textContent = `检索失败：${e.message || e}`;
    }
  }

  function openHelp() {
    $('#helpLayer').hidden = false;
    $('#btnCloseHelp').focus();
  }

  function closeHelp({ restoreFocus = true } = {}) {
    $('#helpLayer').hidden = true;
    if (restoreFocus) focusInput();
  }

  /* =========================================================
   * 导入导出
   * ========================================================= */

  function download(name, text, mime = 'text/plain;charset=utf-8') {
    const blob = new Blob([text], { type: mime });
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob);
    a.download = name;
    document.body.appendChild(a);
    a.click();
    setTimeout(() => {
      URL.revokeObjectURL(a.href);
      a.remove();
    }, 2000);
  }

  function exportCurrent() {
    const session = activeSession();
    if (!session || !session.messages.length) {
      toast('没有可导出的内容', 'error');
      return;
    }
    const lines = [`# ${session.title || '任务'}\n`, `> 导出时间：${new Date().toLocaleString('zh-CN')}\n`];
    for (const m of session.messages) {
      lines.push(`## ${m.role === 'user' ? '我' : 'Silo'}${m.model ? ` (${m.model})` : ''}\n`);
      if (m.steps?.length) {
        lines.push('<details><summary>处理过程</summary>\n');
        for (const s of m.steps) {
          if (s.kind === 'tool') lines.push(`\n> 工具：${s.title || s.name}${s.summary ? `（${s.summary}）` : ''}\n`);
          else if (s.text) lines.push(`\n${s.text}\n`);
        }
        lines.push('\n</details>\n');
      }
      lines.push(`${m.content}\n`);
      if (m.images?.length) lines.push(`（含 ${m.images.length} 张图片）\n`);
      if (m.sources?.length) {
        lines.push('**来源**\n');
        m.sources.forEach((s) => lines.push(`${s.id}. [${s.title}](${s.url})`));
        lines.push('');
      }
    }
    download(
      `${(session.title || 'silo').replace(/[\\/:*?"<>|]/g, '_')}.md`,
      lines.join('\n'),
      'text/markdown;charset=utf-8'
    );
  }

  async function exportAll() {
    if (!state.sessions.length) {
      toast('没有可导出的内容', 'error');
      return;
    }
    toast('正在打包…');
    const out = [];
    for (const c of state.sessions) {
      const msgs = [];
      for (const m of c.messages) {
        if (m.images?.length) {
          const images = [];
          for (const ref of m.images) {
            if (/^data:/i.test(ref)) {
              images.push(ref);
            } else {
              const res = await silo.images.dataUrl(ref);
              images.push(res?.dataUrl || ref);
            }
          }
          msgs.push({ ...m, images });
        } else {
          msgs.push(m);
        }
      }
      out.push({ ...c, messages: msgs });
    }
    download(`silo-backup-${new Date().toISOString().slice(0, 10)}.json`, JSON.stringify(out, null, 2), 'application/json');
  }

  async function importAll(file) {
    try {
      const data = JSON.parse(await file.text());
      const arr = Array.isArray(data) ? data : [];
      let n = 0;
      for (const c of arr) {
        if (!c || !Array.isArray(c.messages)) continue;
        const id = c.id && !state.sessions.some((x) => x.id === c.id) ? c.id : uid();
        state.sessions.push({ ...c, id, updatedAt: c.updatedAt || Date.now() });
        n++;
      }
      state.sessions = normalizeSessions(state.sessions);
      persistSessions(true);
      renderSessions();
      renderThread();
      toast(`已导入 ${n} 个任务`, 'ok');
    } catch {
      toast('导入失败：文件不是有效的备份', 'error');
    }
  }

  function clearAll() {
    state.sessions = [];
    state.activeId = null;
    persistSessions(true);
    renderSessions();
    renderThread();
    toast('已清空', 'ok');
  }

  /* =========================================================
   * Toast
   * ========================================================= */

  function toast(msg, type = '', action = null) {
    const box = $('#toasts');
    const el = document.createElement('div');
    el.className = 'toast' + (type ? ' ' + type : '') + (action ? ' has-action' : '');
    const text = document.createElement('span');
    text.textContent = msg;
    el.appendChild(text);
    if (action) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'toast-act';
      btn.textContent = action.label;
      btn.addEventListener('click', () => {
        el.remove();
        action.run();
      });
      el.appendChild(btn);
    }
    box.appendChild(el);
    setTimeout(() => {
      el.style.opacity = '0';
      el.style.transition = 'opacity .2s';
      setTimeout(() => el.remove(), 220);
    }, action ? 6000 : 3000);
  }

  /* =========================================================
   * 键盘
   * ========================================================= */

  function overlayOpen() {
    return (
      !$('#paletteLayer').hidden ||
      !$('#docLayer').hidden ||
      !$('#previewLayer').hidden ||
      !$('#settingsLayer').hidden ||
      !$('#helpLayer').hidden ||
      !$('#attachMenu').hidden ||
      !$('#imgViewer').hidden
    );
  }

  /** 消息操作：Ctrl+Shift+M 进入最近一条消息的操作按钮，方向键移动，Esc 回输入框 */
  function focusMessageActions() {
    const groups = $$('#thread .msg .acts').filter((el) => el.offsetParent !== null);
    const acts = groups[groups.length - 1];
    const buttons = acts ? $$('button', acts).filter((b) => b.offsetParent !== null) : [];
    if (!buttons.length) {
      toast('当前没有可操作的消息');
      return;
    }
    // 落在第一个按钮（复制），避免误触删除
    buttons[0].focus();
  }

  /** 侧栏内可聚焦元素：Tab 依次遍历，走到最后一个再按 Tab 收起侧栏 */
  function sidebarFocusables() {
    return $$('#sidebar input, #sidebar button, #sidebar [tabindex]:not([tabindex="-1"])').filter(
      (el) => el.offsetParent !== null && !el.disabled && el.tabIndex !== -1
    );
  }

  function tabWithinSidebar(backward) {
    const list = sidebarFocusables();
    if (!list.length) return closeSidebar();
    const i = list.indexOf(document.activeElement);
    const next = backward
      ? i <= 0
        ? null
        : list[i - 1]
      : i < 0
      ? list[0]
      : i + 1 >= list.length
      ? null
      : list[i + 1];
    if (!next) {
      closeSidebar();
      return;
    }
    next.focus();
  }

  /** 浮层内的 Tab 焦点陷阱：键盘用户不会把焦点跑到被遮住的页面上 */
  function trapFocus(root, backward) {
    if (!root) return;
    const list = $$(
      'button, input, textarea, select, a[href], [tabindex]:not([tabindex="-1"])',
      root
    ).filter((el) => el.offsetParent !== null && !el.disabled && el.tabIndex !== -1);
    if (!list.length) return;
    const i = list.indexOf(document.activeElement);
    const next = backward
      ? i <= 0
        ? list[list.length - 1]
        : list[i - 1]
      : i < 0
      ? list[0]
      : i + 1 >= list.length
      ? list[0]
      : list[i + 1];
    next.focus();
  }

  function activeLayer() {
    for (const id of ['#paletteLayer', '#docLayer', '#previewLayer', '#settingsLayer', '#helpLayer']) {
      const el = $(id);
      if (!el.hidden) return el;
    }
    return null;
  }

  function moveActionFocus(delta) {
    const acts = document.activeElement?.closest?.('.acts, .approve-acts');
    if (!acts) return false;
    const buttons = $$('button', acts);
    const i = buttons.indexOf(document.activeElement);
    if (i < 0) return false;
    if (delta === -1 || delta === 1) {
      // 消息内左右移动
      const next = buttons[(i + delta + buttons.length) % buttons.length];
      next.focus();
      return true;
    }
    // 审批卡只有左右两个按钮，上下不跨消息
    if (acts.classList.contains('approve-acts')) return true;
    // 上下：切换消息
    const allActs = $$('#thread .msg .acts').filter((el) => el.offsetParent !== null);
    const idx = allActs.indexOf(acts);
    const target = allActs[idx + (delta > 1 ? 1 : -1)];
    if (!target) return true;
    const targetBtns = $$('button', target);
    (targetBtns[Math.min(i, targetBtns.length - 1)] || targetBtns[0]).focus();
    return true;
  }

  document.addEventListener(
    'keydown',
    (e) => {
      if (e.isComposing) return;
      const key = e.key;
      const mod = e.ctrlKey || e.metaKey;
      const el = document.activeElement;
      const inField = !!el && (el.matches?.('input, textarea, select, [contenteditable="true"]') || el.isContentEditable);

      // Ctrl+K：一次简略版，再按一次详细版，再按一次关闭
      if (mod && !e.altKey && key.toLowerCase() === 'k') {
        e.preventDefault();
        openMenu();
        return;
      }

      // Ctrl+K 菜单内的全部导航键
      if (handleMenuKey(e)) return;

      // Tab：浮层内焦点陷阱；Shift+Tab 在空白处展开侧栏
      if (key === 'Tab' && !e.ctrlKey && !e.altKey && !e.metaKey) {
        const layer = activeLayer();
        if (layer) {
          e.preventDefault();
          trapFocus(layer, e.shiftKey);
          return;
        }
        if (overlayOpen()) return;
        if (!e.shiftKey) return;
        if (document.activeElement?.closest?.('#sidebar')) {
          e.preventDefault();
          tabWithinSidebar(true);
          return;
        }
        if (canShiftTabInto()) {
          e.preventDefault();
          toggleSidebar();
        }
        return;
      }

      // Esc：逐层关闭
      if (key === 'Escape') {
        if (!$('#imgViewer').hidden) {
          e.preventDefault();
          closeImageViewer();
          return;
        }
        if (!$('#docLayer').hidden) {
          e.preventDefault();
          closeDocSheet();
          return;
        }
        if (!$('#previewLayer').hidden) {
          e.preventDefault();
          closePreview();
          return;
        }
        if (!$('#settingsLayer').hidden) {
          e.preventDefault();
          closeSettings();
          return;
        }
        if (!$('#helpLayer').hidden) {
          e.preventDefault();
          closeHelp();
          return;
        }
        if (!$('#attachMenu').hidden) {
          e.preventDefault();
          closeAttachMenu();
          return;
        }
        if (el?.closest?.('#progress') && !inField) {
          e.preventDefault();
          focusInput();
          return;
        }
        if (el?.closest?.('.acts')) {
          e.preventDefault();
          focusInput();
          return;
        }
        if (state.run) {
          e.preventDefault();
          stopRun();
          return;
        }
        if (sidebarOpen()) {
          e.preventDefault();
          closeSidebar();
        }
        return;
      }

      // 常驻直连键
      if (mod && !e.altKey) {
        const k = key.toLowerCase();
        if (k === 'n') {
          e.preventDefault();
          if (!state.run) createSession();
          return;
        }
        if (k === ',') {
          e.preventDefault();
          openSettings();
          return;
        }
        if (k === '/') {
          e.preventDefault();
          openHelp();
          return;
        }
        if (k === 'u') {
          e.preventDefault();
          $('#imageInput').click();
          return;
        }
        if (k === 'o') {
          e.preventDefault();
          $('#fileInput').click();
          return;
        }
        if (k === 'b') {
          e.preventDefault();
          toggleSidebar();
          return;
        }
        if (k === 'w' && e.shiftKey) {
          e.preventDefault();
          toggleWeb();
          return;
        }
        if (k === 'c' && e.shiftKey) {
          e.preventDefault();
          copyLastAnswer();
          return;
        }
        if (k === 's' && !$('#settingsLayer').hidden) {
          e.preventDefault();
          saveSettings();
          return;
        }
      }

      // Alt+A：附件菜单（输入框里也能直接按）
      if (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && key.toLowerCase() === 'a') {
        e.preventDefault();
        if (!$('#attachMenu').hidden) closeAttachMenu();
        else openAttachMenu();
        return;
      }

      // 进度面板：控制键优先层
      if (el?.closest?.('#progress') && !inField && !overlayOpen()) {
        const onTodo = el.closest('.todo-item');
        if (onTodo) {
          if (key === ' ' || key === 'Spacebar') {
            e.preventDefault();
            toggleTodoAtCursor();
            return;
          }
          if (key === 'Enter') {
            e.preventDefault();
            expandTodoAtCursor();
            return;
          }
          if (key === 'Backspace' || key === 'Delete') {
            e.preventDefault();
            deleteTodoAtCursor();
            return;
          }
          if (key === 'a') {
            e.preventDefault();
            addTodo();
            return;
          }
          if (key === 'e') {
            e.preventDefault();
            editTodoAtCursor();
            return;
          }
          if (key === 'ArrowDown' || key === 'j') {
            e.preventDefault();
            moveTodoCursor(1);
            return;
          }
          if (key === 'ArrowUp' || key === 'k') {
            e.preventDefault();
            moveTodoCursor(-1);
            return;
          }
          if (key === 'Home' || key === 'g') {
            e.preventDefault();
            moveTodoCursor('home');
            return;
          }
          if (key === 'End' || (key === 'G' && e.shiftKey)) {
            e.preventDefault();
            moveTodoCursor('end');
            return;
          }
        }
        if (key === 'p' || key === ' ') {
          e.preventDefault();
          toggleProgress();
          return;
        }
      }

      // 侧栏内：方向键 / j k / Enter / 删除 / 搜索 / 首尾
      // 搜索框等可编辑元素里保持原生输入，不劫持单键
      if (sidebarOpen() && !overlayOpen() && !inField && el?.closest?.('#sidebar')) {
        if (key === 'ArrowDown' || key === 'j') {
          e.preventDefault();
          moveSessionCursor(1);
          return;
        }
        if (key === 'ArrowUp' || key === 'k') {
          e.preventDefault();
          moveSessionCursor(-1);
          return;
        }
        if (key === 'Enter') {
          const cur = $('#sessionList .is-cursor');
          if (cur) {
            e.preventDefault();
            selectSession(cur.dataset.id);
          }
          return;
        }
        if (key === 'Delete' || key === 'Backspace' || key === 'x') {
          const cur = $('#sessionList .is-cursor');
          if (cur) {
            e.preventDefault();
            armDelete(cur.dataset.id, cur.querySelector('.del'));
          }
          return;
        }
        if (key === '/') {
          e.preventDefault();
          focusTaskSearch();
          return;
        }
        if (key === 'Home' || key === 'g') {
          e.preventDefault();
          const items = $$('#sessionList .session-item');
          if (items.length) {
            state.cursor = 0;
            renderSessions();
            $$('#sessionList .session-item')[0]?.scrollIntoView({ block: 'nearest' });
          }
          return;
        }
        if (key === 'End' || (key === 'G' && e.shiftKey)) {
          e.preventDefault();
          const items = $$('#sessionList .session-item');
          if (items.length) {
            state.cursor = items.length - 1;
            renderSessions();
            $$('#sessionList .session-item')[items.length - 1]?.scrollIntoView({ block: 'nearest' });
          }
          return;
        }
      }

      // 消息操作 / 审批卡内：左右切换按钮，上下切换消息
      if (el?.closest?.('.acts, .approve-acts')) {
        if (key === 'ArrowRight') {
          e.preventDefault();
          moveActionFocus(1);
          return;
        }
        if (key === 'ArrowLeft') {
          e.preventDefault();
          moveActionFocus(-1);
          return;
        }
        if (key === 'ArrowDown') {
          e.preventDefault();
          moveActionFocus(2);
          return;
        }
        if (key === 'ArrowUp') {
          e.preventDefault();
          moveActionFocus(-2);
          return;
        }
      }

      // 附件菜单
      if (!$('#attachMenu').hidden) {
        if (key === 'ArrowDown' || key === 'ArrowUp') {
          e.preventDefault();
          moveAttachCursor(key === 'ArrowDown' ? 1 : -1);
          return;
        }
        if (key === 'Enter' || key === ' ') {
          const cur = el?.closest?.('.menu-item');
          if (cur) {
            e.preventDefault();
            cur.click();
          }
          return;
        }
      }
    },
    true
  );

  /* =========================================================
   * 事件绑定
   * ========================================================= */

  function bindEvents() {
    $('#btnNew').addEventListener('click', () => {
      if (state.run) return toast('当前任务还在进行');
      createSession();
    });
    $('#btnCloseSide').addEventListener('click', () => closeSidebar());
    $('#scrim').addEventListener('click', () => closeSidebar());

    $('#sessionSearch').addEventListener('input', (e) => {
      state.filter = e.target.value;
      state.cursor = -1;
      renderSessions();
    });

    $('#btnSettings').addEventListener('click', () => openSettings());
    $('#btnTheme').addEventListener('click', () => cycleTheme());
    $('#btnMaterial').addEventListener('click', () => cycleMaterial());
    $('#btnHelp').addEventListener('click', () => openHelp());

    // 设置里的主题 / 材质分段控件
    ['#segTheme', '#segMaterial', '#segTerminal'].forEach((sel) => {
      const seg = $(sel);
      if (!seg) return;
      seg.addEventListener('click', (e) => {
        const btn = e.target.closest('button[data-value]');
        if (!btn) return;
        if (sel === '#segTheme') setThemeSource(btn.dataset.value);
        else if (sel === '#segMaterial') setMaterial(btn.dataset.value);
        else {
          if (!state.config) state.config = {};
          state.config.terminalEnabled = btn.dataset.value === 'on';
          syncAppearanceControls();
          markSettingsDirty();
        }
      });
      // 方向键在分段内移动并直接生效
      seg.addEventListener('keydown', (e) => {
        if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
        const items = $$('button[data-value]', seg);
        const i = items.indexOf(document.activeElement);
        if (i < 0) return;
        e.preventDefault();
        const next = items[(i + (e.key === 'ArrowRight' ? 1 : -1) + items.length) % items.length];
        next.focus();
        next.click();
      });
    });

    $('#cfgProvider').addEventListener('change', (e) => {
      const custom = e.target.value === 'custom';
      $('#baseField').hidden = !custom;
      if (custom) {
        $('#cfgBase').focus();
      } else {
        $('#cfgBase').value = DEFAULT_BASE_URL;
      }
      markSettingsDirty();
    });

    $('#btnAttach').addEventListener('click', () => {
      if (!$('#attachMenu').hidden) closeAttachMenu();
      else openAttachMenu();
    });

    $('#btnCanvas')?.addEventListener('click', () => {
      if (window.SiloCanvas) SiloCanvas.toggle('files');
    });

    window.addEventListener('silo:canvas-form', (e) => {
      if (state.run) return;
      const values = e.detail || {};
      const text = Object.keys(values)
        .map((k) => `${k}=${values[k]}`)
        .join('；');
      const input = $('#input');
      input.value = `表单提交：${text}\n请按这些回答继续任务。`;
      autosize();
      sendMessage();
    });

    $('#attachMenu').addEventListener('click', (e) => {
      const item = e.target.closest('.menu-item');
      if (!item) return;
      const act = item.dataset.act;
      closeAttachMenu();
      if (act === 'image') $('#imageInput').click();
      else if (act === 'file') $('#fileInput').click();
      else if (act === 'web') toggleWeb();
    });

    document.addEventListener('click', (e) => {
      if (!$('#attachMenu').hidden && !e.target.closest('#attachMenu') && !e.target.closest('#btnAttach')) {
        closeAttachMenu({ restoreFocus: false });
      }
    });

    $('#btnToBottom').addEventListener('click', () => scrollToBottom(true));

    const thread = $('#thread');
    thread.addEventListener('scroll', () => {
      updateToBottom();
      if (thread.scrollTop < 160) extendHistory();
    }, { passive: true });
    thread.addEventListener('wheel', (e) => {
      if (e.deltaY < 0 && thread.scrollTop < 160) extendHistory();
    }, { passive: true });

    thread.addEventListener('click', (e) => {
      const codeBtn = e.target.closest('.copy-code');
      if (codeBtn) {
        const pre = codeBtn.closest('.code-card')?.querySelector('pre');
        copyText(pre ? pre.innerText : '', codeBtn);
        return;
      }
      const approveBtn = e.target.closest('[data-approve]');
      if (approveBtn) {
        const stepId = approveBtn.dataset.step;
        const allowed = approveBtn.dataset.approve === '1';
        const run = state.run;
        if (!run?.runId) return;
        silo.agent
          .approve(run.runId, stepId, allowed)
          .then((res) => {
            if (!res?.ok) {
              toast(res?.reason || '该审批请求已失效', 'error');
              return;
            }
            // 审批卡与动作步骤共用 stepId，必须更新审批卡本身，否则按钮会残留
            const steps = run.message.steps || [];
            const step =
              steps.find((s) => s.kind === 'approval' && s.stepId === stepId) ||
              steps.find((s) => (s.stepId || s.id) === stepId);
            if (step) {
              step.decided = allowed;
              step.state = allowed ? 'done' : 'error';
            }
            setRunNote(allowed ? '已允许，继续执行…' : '已拒绝，正在调整…');
            persistSessions();
            scheduleStream();
          })
          .catch(() => toast('审批提交失败', 'error'));
        return;
      }
      const btn = e.target.closest('button[data-act]');
      if (!btn) return;
      const id = btn.closest('.msg')?.dataset.id;
      const session = activeSession();
      const m = session?.messages.find((x) => x.id === id);
      if (!m) return;
      const act = btn.dataset.act;
      if (act === 'copy') copyText(m.content || '', btn);
      else if (act === 'regen') regenerate(id);
      else if (act === 'del') deleteMessage(id);
      else if (act === 'edit') editMessage(id);
      else if (act === 'resume') resumeRun(id, btn.dataset.mode || 'continue');
    });

    const ta = $('#input');
    ta.addEventListener('input', () => {
      autosize();
      updateSendState();
    });
    ta.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
        e.preventDefault();
        if (!state.run) sendMessage();
      }
    });

    $('#composer').addEventListener('submit', (e) => {
      e.preventDefault();
      if (!state.run) sendMessage();
    });
    $('#btnStop').addEventListener('click', stopRun);

    $('#imageInput').addEventListener('change', (e) => {
      addImages(e.target.files);
      e.target.value = '';
    });
    $('#fileInput').addEventListener('change', (e) => {
      addFiles(e.target.files);
      e.target.value = '';
    });

    document.addEventListener('paste', (e) => {
      const items = e.clipboardData?.items;
      if (!items) return;
      const files = [];
      for (const it of items) {
        if (it.kind === 'file' && /^image\//i.test(it.type || '')) {
          const f = it.getAsFile();
          if (f) files.push(f);
        }
      }
      if (files.length) {
        e.preventDefault();
        addImages(files);
      }
    });

    ['dragover', 'drop'].forEach((t) =>
      document.addEventListener(t, (e) => {
        if (!e.dataTransfer) return;
        e.preventDefault();
        if (t === 'drop' && e.dataTransfer.files?.length) addFiles(e.dataTransfer.files);
      })
    );

    $('#imgViewer').addEventListener('click', () => closeImageViewer());

    // Ctrl+K 菜单
    $('#paletteInput').addEventListener('input', (e) => {
      state.menu.query = e.target.value;
      state.menu.cursor = 0;
      state.menu.focus = 'search';
      renderMenu();
    });
    $('#paletteLayer').addEventListener('mousedown', (e) => {
      if (e.target.id === 'paletteLayer') closeMenu();
    });

    // 状态文档浮层（Ctrl+K → D）
    $('#btnCloseDoc').addEventListener('click', () => closeDocSheet());
    $('#btnDocClose2').addEventListener('click', () => closeDocSheet());
    $('#docLayer').addEventListener('mousedown', (e) => {
      if (e.target.id === 'docLayer') closeDocSheet();
    });

    // 只读预览浮层（Ctrl+K → C）
    $('#btnClosePreview').addEventListener('click', () => closePreview());
    $('#btnPreviewClose2').addEventListener('click', () => closePreview());
    $('#previewLayer').addEventListener('mousedown', (e) => {
      if (e.target.id === 'previewLayer') closePreview();
    });
    $('#btnPreviewOpen').addEventListener('click', () => loadPreview($('#previewPath').value.trim()));
    $('#previewPath').addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.isComposing) {
        e.preventDefault();
        loadPreview($('#previewPath').value.trim());
      }
    });

    // 进度面板
    $('#btnProgressToggle').addEventListener('click', () => toggleProgress());
    $('#btnTodoAdd').addEventListener('click', () => addTodo());
    $('#todoForm').addEventListener('submit', (e) => {
      e.preventDefault();
      const s = activeSession();
      if (s) commitTodoInput(s);
    });
    $('#todoInput').addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.isComposing) {
        e.preventDefault();
        const s = activeSession();
        if (s) commitTodoInput(s);
      } else if (e.key === 'Escape') {
        e.preventDefault();
        $('#todoForm').hidden = true;
        focusInput();
      }
    });
    [
      ['#docCriteria', 'criteria'],
      ['#docStatus', 'status'],
      ['#docHypotheses', 'hypotheses'],
    ].forEach(([sel, key]) => {
      $(sel).addEventListener('input', (e) => {
        const s = activeSession();
        if (!s) return;
        ensurePlan(s);
        s.progress[key] = e.target.value;
        s.updatedAt = Date.now();
        persistSessions();
      });
    });

    // 设置
    $('#btnCloseSettings').addEventListener('click', () => closeSettings());
    $('#btnCloseSettings2').addEventListener('click', () => closeSettings());
    $('#btnSaveSettings').addEventListener('click', saveSettings);
    $('#btnClearKey').addEventListener('click', toggleClearKey);
    $('#settingsLayer').addEventListener('mousedown', (e) => {
      if (e.target.id === 'settingsLayer') closeSettings();
    });
    $('#settingsLayer').addEventListener('input', markSettingsDirty);
    $('#settingsLayer').addEventListener('change', markSettingsDirty);
    $('#settingsLayer').addEventListener('keydown', (e) => {
      if (e.key !== 'Enter' || e.isComposing) return;
      // 输入框里回车直接保存；系统提示词是 textarea，保留换行
      if (e.target.tagName === 'INPUT') {
        e.preventDefault();
        saveSettings();
      }
    });
    $('#btnOpenData').addEventListener('click', () => silo.app.openDataDir());
    $('#btnTestSearch').addEventListener('click', testSearch);
    $('#btnExportAll').addEventListener('click', exportAll);
    $('#importFile').addEventListener('change', (e) => {
      if (e.target.files?.[0]) importAll(e.target.files[0]);
      e.target.value = '';
    });

    let clearArm = 0;
    $('#btnClearAll').addEventListener('click', (e) => {
      const btn = e.target;
      if (!clearArm) {
        clearArm = setTimeout(() => {
          clearArm = 0;
          btn.textContent = '清空全部任务';
        }, 3000);
        btn.textContent = '再点一次确认';
        return;
      }
      clearTimeout(clearArm);
      clearArm = 0;
      btn.textContent = '清空全部任务';
      clearAll();
      closeSettings();
    });

    // 帮助
    $('#btnCloseHelp').addEventListener('click', () => closeHelp());
    $('#btnCloseHelp2').addEventListener('click', () => closeHelp());
    $('#helpLayer').addEventListener('mousedown', (e) => {
      if (e.target.id === 'helpLayer') closeHelp();
    });

    window.addEventListener('beforeunload', () => {
      clearTimeout(saveTimer);
      try {
        silo.sessions.save(state.sessions);
      } catch {}
    });
  }

  /* =========================================================
   * 启动
   * ========================================================= */

  async function init() {
    loadUi();
    if (window.SiloCanvas) SiloCanvas.init();
    silo.agent.onEvent(({ runId, event }) => {
      const run = state.run;
      if (!run) {
        if (!state.pendingEvents.has(runId)) {
          // 正常情况下一启动就会被取走；这里只防异常 runId 无限堆积
          if (state.pendingEvents.size >= 8) {
            state.pendingEvents.delete(state.pendingEvents.keys().next().value);
          }
          state.pendingEvents.set(runId, []);
        }
        const buf = state.pendingEvents.get(runId);
        if (buf.length < 500) buf.push(event);
        return;
      }
      if (run.runId && run.runId !== runId) return;
      if (!run.runId) run.runId = runId;
      applyEvent(run, event);
    });

    bindEvents();
    loadMenuRecent();
    await Promise.all([loadSessions(), refreshConfig()]);
    applyTheme();
    renderSessions();
    renderThread();
    renderProgress();
    renderAttachments();
    updateSendState();
    autosize();
    setBusy(false);
    focusInput();
    syncCanvasSession();

    if (state.config && !state.config.hasApiKey && !state.config.mock) {
      toast('还没有配置 API Key：按 Ctrl+, 打开设置即可填写');
    }
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
  else init();
})();
