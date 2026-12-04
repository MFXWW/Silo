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
  const MODEL_FALLBACK = 'deepseek-flash';
  const DEFAULT_BASE_URL = 'https://api.deepseek.com';

  const state = {
    sessions: [],
    activeId: null,
    config: null,
    run: null,
    attachments: [],
    images: [],
    filter: '',
    webSearch: false,
    theme: 'light',
    themeSource: 'system',
    material: 'acrylic',
    settingsDirty: false,
    clearKey: false,
    cursor: -1,
    pendingEvents: new Map(),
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
      silo.theme.set(state.theme, state.themeSource);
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
    const material = $('#segMaterial');
    if (material) {
      $$('button', material).forEach((b) =>
        b.setAttribute('aria-checked', String(b.dataset.value === state.material))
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
    try {
      localStorage.setItem(
        K_UI,
        JSON.stringify({
          themeSource: state.themeSource,
          material: state.material,
          webSearch: state.webSearch,
        })
      );
    } catch {}
  }

  function loadUi() {
    let ui = {};
    try {
      ui = JSON.parse(localStorage.getItem(K_UI) || '{}');
    } catch {}
    state.themeSource = ['system', 'light', 'dark'].includes(ui.themeSource) ? ui.themeSource : 'system';
    state.material = MATERIALS.includes(ui.material) ? ui.material : 'acrylic';
    state.webSearch = !!ui.webSearch;
    applyTheme();
    applyMaterial();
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
    try {
      localStorage.setItem(K_ACTIVE, state.activeId || '');
    } catch {}
    if (immediate) pushSessions();
    else saveTimer = setTimeout(pushSessions, 260);
  }

  /** 上次异常退出可能留下“流式中”消息，读取时归一化 */
  function normalizeSessions(list) {
    const out = Array.isArray(list) ? list.filter((c) => c && Array.isArray(c.messages)) : [];
    for (const c of out) {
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
    let active = '';
    try {
      active = localStorage.getItem(K_ACTIVE) || '';
    } catch {}
    state.activeId = state.sessions.some((c) => c.id === active) ? active : state.sessions[0]?.id || null;
  }

  const activeSession = () => state.sessions.find((c) => c.id === state.activeId) || null;

  function createSession({ silent = false } = {}) {
    const session = {
      id: uid(),
      title: '新任务',
      autoTitle: true,
      messages: [],
      createdAt: Date.now(),
      updatedAt: Date.now(),
    };
    state.sessions.unshift(session);
    state.activeId = session.id;
    persistSessions(true);
    if (!silent) {
      renderSessions();
      renderThread();
      focusInput();
    }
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
  }

  function selectSession(id) {
    if (state.run) {
      toast('当前任务还在进行，先停止再切换');
      return;
    }
    state.activeId = id;
    state.cursor = -1;
    persistSessions(true);
    renderSessions();
    renderThread();
    closeSidebar();
    focusInput();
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

  const deleteArm = { id: '', timer: 0 };

  function armDelete(id, btn) {
    if (deleteArm.id === id) {
      clearTimeout(deleteArm.timer);
      deleteArm.id = '';
      deleteSession(id);
      return;
    }
    deleteArm.id = id;
    if (btn) btn.textContent = '确认';
    toast('再按一次 Delete 或点击确认删除');
    clearTimeout(deleteArm.timer);
    deleteArm.timer = setTimeout(() => {
      deleteArm.id = '';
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
    return /^data:/i.test(ref) ? ref : `silo-img://images/${encodeURIComponent(ref)}`;
  }

  function visibleSteps(steps) {
    return (steps || []).filter((s) => s.kind === 'tool' || (s.text && String(s.text).trim()));
  }

  function stepHtml(s) {
    if (s.kind === 'tool') {
      const stateText =
        s.state === 'running' ? '进行中…' : s.ok === false || s.state === 'error' ? '失败' : '完成';
      return `<div class="step step-tool ${esc(s.state || '')}">
        <span class="dot"></span>
        <span class="title">${esc(s.title || s.name || '工具调用')}</span>
        <span class="state">${stateText}</span>
        ${s.summary ? `<span class="summary">${esc(s.summary)}</span>` : ''}
      </div>`;
    }
    if (s.kind === 'approval') {
      return `<div class="step step-tool"><span class="dot"></span><span class="title">${
        esc(s.title || '等待审批')
      }</span><span class="state">未接入</span></div>`;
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
    const el = document.querySelector(`.msg[data-id="${run.message.id}"]`);
    if (!el) return;
    const m = run.message;
    const stick = nearBottom();
    el.querySelector('.content').innerHTML = mdHtml(m.content || '');

    const steps = Array.isArray(m.steps) ? m.steps : [];
    const hasSteps = visibleSteps(steps).length > 0;
    const box = el.querySelector('.steps');
    box.hidden = !hasSteps;
    if (hasSteps) {
      const body = box.querySelector('.steps-body');
      const stickThink = body.scrollHeight - body.scrollTop - body.clientHeight < 48;
      const prevTop = body.scrollTop;
      body.innerHTML = stepsHtml(steps);
      box.querySelector('.steps-count').textContent = `${visibleSteps(steps).length} 步`;
      body.scrollTop = stickThink ? body.scrollHeight : prevTop;
    }

    if (m.sources?.length) {
      const sbox = el.querySelector('.sources');
      sbox.hidden = false;
      sbox.innerHTML = sourcesHtml(m.sources);
    }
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
        upsertStep(m, {
          id: `approval-${event.id}`,
          kind: 'approval',
          state: 'stopped',
          title: `需要审批：${event.name || '操作'}`,
        });
        scheduleStream();
        break;
      }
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
    renderSessions();
    updateToBottom();
    focusInput();
    if (session && m.status === 'done') maybeTitle(session);
  }

  function startRun(session, message, { webSearch }) {
    const history = session.messages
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
    setRunNote('正在准备…');

    silo.agent
      .start(history, { webSearch })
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

    const userMsg = { id: uid(), role: 'user', content, ts: Date.now(), ...(imageIds.length ? { images: imageIds } : {}) };
    session.messages.push(userMsg);
    if (session.autoTitle) session.title = titleFrom(text || images[0]?.name || atts[0]?.name || '新任务');
    session.updatedAt = Date.now();

    const asst = {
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
    const asst = {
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

  /** Ctrl+Shift+1…9：在系统浏览器里打开第 N 条来源 */
  function openSource(index) {
    const session = activeSession();
    const last = [...(session?.messages || [])].reverse().find((m) => m.role === 'assistant' && m.sources?.length);
    const src = last?.sources?.[index - 1];
    if (!src) {
      toast(`没有第 ${index} 条来源`);
      return;
    }
    try {
      window.open(src.url, '_blank', 'noopener');
      toast(`已打开来源：${src.title || src.url}`);
    } catch {
      toast('无法打开来源', 'error');
    }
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

  function moveMenuCursor(delta) {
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

  let paletteItems = [];
  let paletteCursor = 0;

  function commands() {
    const list = [
      { id: 'new', label: '新任务', hint: 'Ctrl N', run: () => createSession() },
      { id: 'search', label: '搜索任务', hint: 'Ctrl ⇧ F', run: () => focusTaskSearch() },
      { id: 'settings', label: '设置', hint: 'Ctrl ,', run: () => openSettings() },
      { id: 'help', label: '键盘快捷键', hint: 'Ctrl /', run: () => openHelp() },
      {
        id: 'theme',
        label: '切换主题',
        hint: 'Ctrl ⇧ L',
        run: () => cycleTheme(),
      },
      {
        id: 'material',
        label: `切换材质（当前 ${MATERIAL_LABEL[state.material]}）`,
        hint: 'Ctrl ⇧ G',
        run: () => cycleMaterial(),
      },
      {
        id: 'web',
        label: state.webSearch ? '关闭联网检索' : '开启联网检索',
        hint: 'Ctrl ⇧ W',
        run: () => toggleWeb(),
      },
      {
        id: 'attach',
        label: '打开附件菜单',
        hint: 'Alt A',
        run: () => openAttachMenu(),
      },
      { id: 'regen', label: '重新生成上一条回答', hint: 'Ctrl ⇧ R', run: () => regenerateLast() },
      { id: 'copy', label: '复制上一条回答', hint: 'Ctrl ⇧ C', run: () => copyLastAnswer() },
      { id: 'export', label: '导出当前任务（Markdown）', hint: 'Ctrl ⇧ E', run: () => exportCurrent() },
      { id: 'export-all', label: '导出全部任务（JSON）', hint: 'Ctrl ⇧ A', run: () => exportAll() },
      { id: 'import', label: '导入任务备份', hint: 'Ctrl ⇧ I', run: () => $('#importFile').click() },
      { id: 'data-dir', label: '打开数据目录', hint: 'Ctrl ⇧ D', run: () => silo.app.openDataDir() },
      {
        id: 'clear',
        label: '清空全部任务',
        hint: 'Ctrl ⇧ ⌫',
        run: () => {
          if (window.confirm('清空全部任务？此操作不可撤销。')) clearAll();
        },
      },
    ];
    for (const c of state.sessions) {
      list.push({
        id: `session:${c.id}`,
        label: c.title || '新任务',
        hint: dateGroup(c.updatedAt),
        run: () => selectSession(c.id),
      });
    }
    return list;
  }

  function openPalette() {
    const layer = $('#paletteLayer');
    if (!layer.hidden) {
      closePalette();
      return;
    }
    closeAttachMenu({ restoreFocus: false });
    layer.hidden = false;
    $('#paletteInput').value = '';
    renderPalette('');
    $('#paletteInput').focus();
  }

  function closePalette({ restoreFocus = true } = {}) {
    $('#paletteLayer').hidden = true;
    if (restoreFocus) focusInput();
  }

  function renderPalette(query) {
    const q = String(query || '').trim().toLowerCase();
    const all = commands();
    paletteItems = q
      ? all.filter((c) => `${c.label} ${c.hint}`.toLowerCase().includes(q))
      : all;
    const box = $('#paletteList');
    box.innerHTML = '';
    if (!paletteItems.length) {
      const d = document.createElement('div');
      d.className = 'palette-empty';
      d.textContent = '没有匹配的命令';
      box.appendChild(d);
      return;
    }
    paletteCursor = Math.min(paletteCursor, paletteItems.length - 1);
    paletteItems.forEach((c, i) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'palette-item' + (i === paletteCursor ? ' is-cursor' : '');
      btn.setAttribute('role', 'option');
      btn.setAttribute('aria-selected', String(i === paletteCursor));
      btn.dataset.id = c.id;
      btn.innerHTML = `<span class="label">${esc(c.label)}</span><span class="hint">${esc(c.hint || '')}</span>`;
      btn.addEventListener('click', () => runPaletteItem(i));
      btn.addEventListener('mousemove', () => {
        if (paletteCursor === i) return;
        paletteCursor = i;
        $$('#paletteList .palette-item').forEach((el, n) => {
          el.classList.toggle('is-cursor', n === i);
          el.setAttribute('aria-selected', String(n === i));
        });
      });
      box.appendChild(btn);
    });
    const cur = box.querySelector('.is-cursor');
    if (cur) cur.scrollIntoView({ block: 'nearest' });
  }

  function runPaletteItem(index) {
    const item = paletteItems[index];
    if (!item) return;
    closePalette({ restoreFocus: false });
    try {
      item.run();
    } catch {}
  }

  function movePaletteCursor(delta) {
    if (!paletteItems.length) return;
    paletteCursor = Math.max(0, Math.min(paletteItems.length - 1, paletteCursor + delta));
    const box = $('#paletteList');
    $$('.palette-item', box).forEach((el, i) => {
      el.classList.toggle('is-cursor', i === paletteCursor);
      el.setAttribute('aria-selected', String(i === paletteCursor));
    });
    const cur = box.querySelector('.is-cursor');
    if (cur) cur.scrollIntoView({ block: 'nearest' });
  }

  /* =========================================================
   * 设置 / 帮助
   * ========================================================= */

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
    $('#cfgKey').focus();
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
    $('#cfgMax').value = String(c.maxTokens ?? 8192);
    $('#cfgResults').value = String(c.searchResults ?? 6);
    $('#cfgPages').value = String(c.searchPages ?? 3);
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
      maxTokens: $('#cfgMax').value,
      searchResults: $('#cfgResults').value,
      searchPages: $('#cfgPages').value,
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

  function toast(msg, type = '') {
    const box = $('#toasts');
    const el = document.createElement('div');
    el.className = 'toast' + (type ? ' ' + type : '');
    el.textContent = msg;
    box.appendChild(el);
    setTimeout(() => {
      el.style.opacity = '0';
      el.style.transition = 'opacity .2s';
      setTimeout(() => el.remove(), 220);
    }, 3000);
  }

  /* =========================================================
   * 键盘
   * ========================================================= */

  function overlayOpen() {
    return (
      !$('#paletteLayer').hidden ||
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
        ? list[list.length - 1]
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
    for (const id of ['#paletteLayer', '#settingsLayer', '#helpLayer']) {
      const el = $(id);
      if (!el.hidden) return el;
    }
    return null;
  }

  function moveActionFocus(delta) {
    const acts = document.activeElement?.closest?.('.acts');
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
      const key = e.key;

      // Tab：侧栏开关；浮层内是焦点陷阱（不会跑到被遮住的页面）
      if (key === 'Tab' && !e.ctrlKey && !e.altKey && !e.metaKey) {
        const layer = activeLayer();
        if (layer) {
          e.preventDefault();
          trapFocus(layer, e.shiftKey);
          return;
        }
        if (overlayOpen()) return;
        e.preventDefault();
        if (!sidebarOpen()) {
          openSidebar();
          return;
        }
        if (document.activeElement?.closest?.('#sidebar')) {
          tabWithinSidebar(e.shiftKey);
          return;
        }
        closeSidebar();
        return;
      }

      // Esc：逐层关闭
      if (key === 'Escape') {
        if (!$('#imgViewer').hidden) {
          e.preventDefault();
          closeImageViewer();
          return;
        }
        if (!$('#paletteLayer').hidden) {
          e.preventDefault();
          closePalette();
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
        if (document.activeElement?.closest?.('.acts')) {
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

      const mod = e.ctrlKey || e.metaKey;
      if (mod && !e.altKey) {
        const k = key.toLowerCase();
        if (k === 'n') {
          e.preventDefault();
          if (!state.run) createSession();
          return;
        }
        if (k === 'k') {
          e.preventDefault();
          openPalette();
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
        if (k === 'w' && e.shiftKey) {
          e.preventDefault();
          toggleWeb();
          return;
        }
        if (k === 'l' && e.shiftKey) {
          e.preventDefault();
          cycleTheme();
          return;
        }
        if (k === 'g' && e.shiftKey) {
          e.preventDefault();
          cycleMaterial();
          return;
        }
        if (k === 'f' && e.shiftKey) {
          e.preventDefault();
          focusTaskSearch();
          return;
        }
        if (k === 'r' && e.shiftKey) {
          e.preventDefault();
          regenerateLast();
          return;
        }
        if (k === 'i' && e.shiftKey) {
          e.preventDefault();
          $('#importFile').click();
          return;
        }
        if (k === 'd' && e.shiftKey) {
          e.preventDefault();
          silo.app.openDataDir();
          return;
        }
        if (k === 'c' && e.shiftKey) {
          e.preventDefault();
          copyLastAnswer();
          return;
        }
        if ((k === 'backspace' || key === 'Backspace') && e.shiftKey) {
          e.preventDefault();
          if (window.confirm('清空全部任务？此操作不可撤销。')) clearAll();
          return;
        }
        if (k === 'e' && e.shiftKey) {
          e.preventDefault();
          exportCurrent();
          return;
        }
        if (k === 'a' && e.shiftKey) {
          e.preventDefault();
          exportAll();
          return;
        }
        if (k === 'm' && e.shiftKey) {
          e.preventDefault();
          focusMessageActions();
          return;
        }
      }

      // 设置面板：Ctrl+S 保存（优先于其它全局快捷键）
      if (mod && !e.altKey && !$('#settingsLayer').hidden && key.toLowerCase() === 's') {
        e.preventDefault();
        saveSettings();
        return;
      }

      // Alt+A：附件菜单（不依赖 Ctrl，输入框里也能直接按）
      if (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && key.toLowerCase() === 'a') {
        e.preventDefault();
        if (!$('#attachMenu').hidden) closeAttachMenu();
        else openAttachMenu();
        return;
      }

      // Ctrl+Shift+1…9：打开第 N 条来源
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && /^[1-9]$/.test(key)) {
        e.preventDefault();
        openSource(Number(key));
        return;
      }

      // 侧栏内：方向键 / Enter / Delete
      if (sidebarOpen() && !overlayOpen()) {
        if (key === 'ArrowDown' || key === 'ArrowUp') {
          e.preventDefault();
          moveSessionCursor(key === 'ArrowDown' ? 1 : -1);
          return;
        }
        if (key === 'Enter' && document.activeElement?.closest?.('#sidebar')) {
          const cur = $('#sessionList .is-cursor');
          if (cur) {
            e.preventDefault();
            selectSession(cur.dataset.id);
          }
          return;
        }
        if (key === 'Delete' && document.activeElement?.closest?.('#sidebar')) {
          const cur = $('#sessionList .is-cursor');
          if (cur) {
            e.preventDefault();
            armDelete(cur.dataset.id, null);
          }
          return;
        }
      }

      // 消息操作内：左右切换按钮，上下切换消息
      if (document.activeElement?.closest?.('.acts')) {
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
          moveMenuCursor(key === 'ArrowDown' ? 1 : -1);
          return;
        }
        if (key === 'Enter' || key === ' ') {
          const cur = document.activeElement?.closest?.('.menu-item');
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
    ['#segTheme', '#segMaterial'].forEach((sel) => {
      const seg = $(sel);
      if (!seg) return;
      seg.addEventListener('click', (e) => {
        const btn = e.target.closest('button[data-value]');
        if (!btn) return;
        if (sel === '#segTheme') setThemeSource(btn.dataset.value);
        else setMaterial(btn.dataset.value);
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

    // 命令面板
    $('#paletteInput').addEventListener('input', (e) => {
      paletteCursor = 0;
      renderPalette(e.target.value);
    });
    $('#paletteInput').addEventListener('keydown', (e) => {
      if (e.key === 'ArrowDown') {
        e.preventDefault();
        movePaletteCursor(1);
      } else if (e.key === 'ArrowUp') {
        e.preventDefault();
        movePaletteCursor(-1);
      } else if (e.key === 'Enter') {
        e.preventDefault();
        runPaletteItem(paletteCursor);
      }
    });
    $('#paletteLayer').addEventListener('mousedown', (e) => {
      if (e.target.id === 'paletteLayer') closePalette();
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
    silo.agent.onEvent(({ runId, event }) => {
      const run = state.run;
      if (!run) {
        if (!state.pendingEvents.has(runId)) state.pendingEvents.set(runId, []);
        state.pendingEvents.get(runId).push(event);
        return;
      }
      if (run.runId && run.runId !== runId) return;
      if (!run.runId) run.runId = runId;
      applyEvent(run, event);
    });

    bindEvents();
    await Promise.all([loadSessions(), refreshConfig()]);
    applyTheme();
    renderSessions();
    renderThread();
    renderAttachments();
    updateSendState();
    autosize();
    setBusy(false);
    focusInput();

    if (state.config && !state.config.hasApiKey && !state.config.mock) {
      toast('还没有配置 API Key：按 Ctrl+, 打开设置即可填写');
    }
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
  else init();
})();
