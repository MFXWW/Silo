'use strict';

/**
 * 内置画布类型：files / browser / progress / terminal / diff / doc / form
 *
 * 每个类型 = 可视 UI + agent 句柄（ops）。视图只读 `state`，通过 api 修改
 * 状态或请求后端数据；所有状态都会由 host 写回 Rust 持久化。
 */
(function () {
  const esc = (s) =>
    String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

  const registry = {};

  function md(text) {
    try {
      if (window.marked && window.DOMPurify) {
        return window.DOMPurify.sanitize(window.marked.parse(String(text || '')));
      }
    } catch {
      /* 回退纯文本 */
    }
    return `<pre class="sui-pre">${esc(text || '')}</pre>`;
  }

  function fmtSize(n) {
    if (!n) return '';
    if (n < 1024) return n + ' B';
    if (n < 1024 * 1024) return (n / 1024).toFixed(1) + ' KB';
    return (n / 1024 / 1024).toFixed(1) + ' MB';
  }

  /* ---------------- files ---------------- */

  registry.files = {
    title: '文件',
    mount(root, api) {
      let state = Object.assign({ tabs: [], active: null, lastDir: '', query: '', hits: [] }, api.state || {});
      let dir = null;
      let file = null;
      let loading = false;
      let seq = 0;

      root.innerHTML = `
        <div class="cv-files">
          <div class="cv-files-bar">
            <input class="cv-input" data-role="path" type="text" placeholder="工作区内路径，留空看根目录" spellcheck="false">
            <button class="cv-btn" type="button" data-role="open">打开</button>
            <button class="cv-btn" type="button" data-role="search">搜索</button>
          </div>
          <div class="cv-tabs" data-role="tabs"></div>
          <div class="cv-files-body"><div class="cv-empty">加载中…</div></div>
          <div class="cv-files-foot" data-role="meta"></div>
        </div>
        <div class="cv-menu" role="menu" hidden></div>`;

      const pathInput = root.querySelector('[data-role=path]');
      const tabsEl = root.querySelector('[data-role=tabs]');
      const bodyEl = root.querySelector('.cv-files-body');
      const metaEl = root.querySelector('[data-role=meta]');
      const menuEl = root.querySelector('.cv-menu');

      function hideFileMenu() {
        if (menuEl) menuEl.hidden = true;
      }

      function showFileMenu(path, dir, anchor, x, y) {
        if (!menuEl) return;
        menuEl.innerHTML =
          `<button type="button" role="menuitem" data-op="open">${dir ? '打开文件夹' : '打开文件'}</button>` +
          '<button type="button" role="menuitem" data-op="folder">打开所在文件夹</button>' +
          '<button type="button" role="menuitem" data-op="copy">复制路径</button>';
        menuEl.dataset.path = path;
        menuEl.dataset.dir = dir ? '1' : '0';
        menuEl.hidden = false;
        const pad = 8;
        const w = menuEl.offsetWidth || 160;
        const h = menuEl.offsetHeight || 96;
        const rect = anchor ? anchor.getBoundingClientRect() : null;
        let left = rect ? rect.left : x;
        let top = rect ? rect.bottom + 4 : y;
        if (top + h > window.innerHeight - pad) top = Math.max(pad, rect ? rect.top - h - 4 : y - h);
        left = Math.max(pad, Math.min(left, window.innerWidth - w - pad));
        menuEl.style.left = `${left}px`;
        menuEl.style.top = `${Math.max(pad, top)}px`;
        menuEl.querySelector('button')?.focus();
      }

      async function load(path) {
        const my = ++seq;
        loading = true;
        const res = await api.preview(path);
        if (my !== seq) return;
        loading = false;
        if (res && res.error) {
          bodyEl.innerHTML = `<div class="cv-error">${esc(res.error)}</div>`;
          return;
        }
        if (res && res.kind === 'dir') {
          dir = res;
          file = null;
          state.lastDir = res.path === '.' ? '' : res.path;
          api.setState({ lastDir: state.lastDir });
          pathInput.value = state.lastDir;
          renderDir();
        } else if (res) {
          file = res;
          renderFile();
        }
      }

      function renderDir() {
        if (!dir) return;
        const rows = (dir.entries || [])
          .map(
            (e) => `
            <div class="cv-row-wrap">
              <button class="cv-row" type="button" data-path="${esc(e.path)}" data-dir="${e.dir ? '1' : '0'}">
                <span class="cv-icon">${e.dir ? '▸' : '·'}</span>
                <span class="cv-name">${esc(e.name)}</span>
                <span class="cv-size">${e.dir ? '' : fmtSize(e.size)}</span>
              </button>
              <button class="cv-more" type="button" data-more-path="${esc(e.path)}" data-more-dir="${e.dir ? '1' : '0'}" title="更多操作" aria-label="更多操作">⋯</button>
            </div>`
          )
          .join('');
        bodyEl.innerHTML = `<div class="cv-list">${rows || '<div class="cv-empty">空目录</div>'}</div>`;
        metaEl.textContent = `${dir.path} · ${(dir.entries || []).length} 项（只读）`;
        renderTabs();
      }

      function renderFile() {
        if (!file) return;
        let inner = '';
        if (file.kind === 'image') {
          inner = `<img class="cv-image" alt="${esc(file.name)}" src="${esc(file.dataUrl)}">`;
        } else if (file.kind === 'markdown') {
          inner = `<div class="cv-md">${md(file.content)}</div>`;
        } else if (file.kind === 'html') {
          inner = `<pre class="cv-pre">${esc(file.content)}</pre>`;
        } else {
          inner = `<pre class="cv-pre">${esc(file.content)}</pre>`;
        }
        bodyEl.innerHTML = `<div class="cv-file">${inner}</div>`;
        metaEl.textContent = `${file.path} · ${fmtSize(file.size)}${file.truncated ? ' · 已截断' : ''}（只读）`;
        renderTabs();
      }

      function renderTabs() {
        const tabs = state.tabs || [];
        tabsEl.innerHTML = tabs
          .map(
            (t) => `<button class="cv-tab${t === state.active ? ' is-active' : ''}" type="button" data-tab="${esc(t)}">
              <span>${esc(t.split('/').pop() || t)}</span><i data-close="${esc(t)}">×</i>
            </button>`
          )
          .join('');
        tabsEl.hidden = tabs.length === 0;
      }

      function renderHits() {
        const hits = state.hits || [];
        const rows = hits
          .map(
            (h) => `<button class="cv-row" type="button" data-path="${esc(h.path)}" data-dir="0">
              <span class="cv-icon">·</span>
              <span class="cv-name">${esc(h.path)}${h.line ? `<small> :${h.line}</small>` : ''}</span>
              <span class="cv-snippet">${esc(h.snippet || '')}</span>
            </button>`
          )
          .join('');
        bodyEl.innerHTML = `<div class="cv-list">${rows || '<div class="cv-empty">没有匹配</div>'}</div>`;
        metaEl.textContent = `搜索「${state.query}」· ${hits.length} 项`;
        renderTabs();
      }

      async function openEntry(path, dir) {
        if (dir) {
          load(path);
        } else {
          state.tabs = [...(state.tabs || []).filter((x) => x !== path), path].slice(-8);
          state.active = path;
          api.setState({ tabs: state.tabs, active: state.active });
          load(path);
          api.userEvent('打开文件', path);
        }
      }

      root.addEventListener('click', async (e) => {
        const close = e.target.closest('[data-close]');
        if (close) {
          const t = close.dataset.close;
          state.tabs = (state.tabs || []).filter((x) => x !== t);
          if (state.active === t) state.active = state.tabs[state.tabs.length - 1] || null;
          api.setState({ tabs: state.tabs, active: state.active });
          renderTabs();
          if (state.active) load(state.active);
          return;
        }
        const tab = e.target.closest('[data-tab]');
        if (tab) {
          state.active = tab.dataset.tab;
          api.setState({ active: state.active });
          renderTabs();
          load(state.active);
          return;
        }
        const more = e.target.closest('[data-more-path]');
        if (more) {
          e.stopPropagation();
          showFileMenu(more.dataset.morePath, more.dataset.moreDir === '1', more);
          return;
        }
        const menuBtn = e.target.closest('.cv-menu button[data-op]');
        if (menuBtn) {
          e.stopPropagation();
          const path = menuEl?.dataset.path || '';
          const dir = menuEl?.dataset.dir === '1';
          const op = menuBtn.dataset.op;
          hideFileMenu();
          if (op === 'open') openEntry(path, dir);
          else if (op === 'folder') api.openFolder(path);
          else if (op === 'copy') api.copy(path);
          return;
        }
        hideFileMenu();
        const row = e.target.closest('[data-path]');
        if (row) {
          openEntry(row.dataset.path, row.dataset.dir === '1');
          return;
        }
        if (e.target.closest('[data-role=open]')) load(pathInput.value.trim());
        if (e.target.closest('[data-role=search]')) {
          const q = pathInput.value.trim();
          if (!q) return;
          await api.requestOp('search', { query: q });
        }
      });

      root.addEventListener('contextmenu', (e) => {
        const wrap = e.target.closest('.cv-row-wrap');
        if (!wrap) return;
        const row = wrap.querySelector('.cv-row');
        if (!row) return;
        e.preventDefault();
        showFileMenu(row.dataset.path, row.dataset.dir === '1', null, e.clientX, e.clientY);
      });

      const onDocClick = (e) => {
        if (!e.target.closest('.cv-menu') && !e.target.closest('[data-more-path]')) hideFileMenu();
      };
      const onDocKey = (e) => {
        if (e.key === 'Escape') hideFileMenu();
      };
      document.addEventListener('click', onDocClick);
      document.addEventListener('keydown', onDocKey);
      pathInput.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' && !e.isComposing) {
          e.preventDefault();
          const q = pathInput.value.trim();
          if (q && state.tabs && state.tabs.includes(q)) {
            state.active = q;
            api.setState({ active: q });
            renderTabs();
            load(q);
          } else {
            load(q);
          }
        }
      });

      const initial = state.active || state.path || state.lastDir || '';
      if (state.hits && state.hits.length && !state.active) renderHits();
      else if (initial) load(initial);
      else load('');

      return {
        render(next) {
          const prev = state.active;
          state = Object.assign({}, state, next || {});
          if (state.active && state.active !== prev && !loading) {
            load(state.active);
            return;
          }
          if (!state.active && Array.isArray(state.hits) && state.hits.length) {
            renderHits();
            return;
          }
          if (!loading) renderTabs();
        },
        async onOp(op, args) {
          if (op === 'reveal') {
            const p = args.path || state.active;
            if (p) {
              state.active = p;
              renderTabs();
              await load(p);
            }
          }
          if (op === 'state') return { state };
          return {};
        },
        getState: () => state,
        destroy() {
          document.removeEventListener('click', onDocClick);
          document.removeEventListener('keydown', onDocKey);
        },
      };
    },
  };

  /* ---------------- browser ---------------- */

  registry.browser = {
    title: '网页',
    mount(root, api) {
      let state = Object.assign({ results: [] }, api.state || {});
      let tab = 'results';
      let reading = false;

      root.innerHTML = `
        <div class="cv-browser">
          <div class="cv-files-bar">
            <input class="cv-input" data-role="q" type="text" placeholder="搜索词，或粘贴网址" spellcheck="false">
            <button class="cv-btn" type="button" data-role="go">搜索 / 打开</button>
            <button class="cv-btn" type="button" data-role="external" title="在系统浏览器打开">↗</button>
          </div>
          <div class="cv-tabs" data-role="tabs"></div>
          <div class="cv-browser-body"></div>
          <div class="cv-files-foot" data-role="meta"></div>
        </div>`;
      const qInput = root.querySelector('[data-role=q]');
      const tabsEl = root.querySelector('[data-role=tabs]');
      const body = root.querySelector('.cv-browser-body');
      const meta = root.querySelector('[data-role=meta]');

      function renderTabs() {
        const items = [
          ['results', '结果'],
          ['page', '正文'],
        ];
        tabsEl.innerHTML = items
          .filter(([id]) => id !== 'page' || state.url)
          .map(([id, label]) => `<button class="cv-tab${tab === id ? ' is-active' : ''}" type="button" data-view="${id}">${label}</button>`)
          .join('');
      }

      function render() {
        renderTabs();
        if (tab === 'results') {
          const rows = (state.results || [])
            .map(
              (r) => `<button class="cv-row cv-result" type="button" data-url="${esc(r.url)}">
                <span class="cv-icon">${r.id || '·'}</span>
                <span class="cv-name">${esc(r.title || r.url)}</span>
                <span class="cv-snippet">${esc(r.host || '')} ${esc(r.snippet || '')}</span>
              </button>`
            )
            .join('');
          body.innerHTML = `<div class="cv-list">${rows || '<div class="cv-empty">没有结果；在上方输入搜索词。</div>'}</div>`;
          meta.textContent = state.query ? `搜索「${state.query}」· ${(state.results || []).length} 条` : '联网检索只读';
        } else {
          body.innerHTML = `<div class="cv-page">
            <div class="cv-page-head">
              <strong>${esc(state.title || state.url || '')}</strong>
              <span>${esc(state.url || '')}</span>
            </div>
            <pre class="cv-pre">${esc(state.text || '（正文未加载）')}</pre>
          </div>`;
          meta.textContent = '正文模式（受站点限制时以纯文本展示）';
        }
      }

      async function go(value) {
        const q = String(value || '').trim();
        if (!q) return;
        if (/^https?:\/\//i.test(q)) {
          reading = true;
          await api.requestOp('open', { url: q });
          reading = false;
          tab = 'page';
        } else {
          await api.requestOp('search', { query: q });
          tab = 'results';
        }
        render();
      }

      root.addEventListener('click', (e) => {
        const view = e.target.closest('[data-view]');
        if (view) {
          tab = view.dataset.view;
          render();
          return;
        }
        const result = e.target.closest('[data-url]');
        if (result) {
          go(result.dataset.url);
          api.userEvent('打开网页', result.dataset.url);
          return;
        }
        if (e.target.closest('[data-role=go]')) go(qInput.value);
        if (e.target.closest('[data-role=external]') && state.url) api.openExternal(state.url);
      });
      qInput.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' && !e.isComposing) {
          e.preventDefault();
          go(qInput.value);
        }
      });

      render();
      if (state.url && !state.text) api.requestOp('open', { url: state.url });
      return {
        render(next) {
          state = Object.assign({}, state, next || {});
          if (next && next.url) tab = 'page';
          else if (!state.url) tab = 'results';
          render();
        },
        onOp(op, args) {
          if (op === 'back' || op === 'forward' || op === 'reload') {
            return { data: { note: '视图状态已同步' } };
          }
          if (op === 'links') return { data: { links: state.results || [] } };
          return {};
        },
        getState: () => state,
      };
    },
  };

  /* ---------------- progress ---------------- */

  registry.progress = {
    title: '进度',
    mount(root, api) {
      let state = Object.assign({ section: 'status', expanded: {} }, api.state || {});
      root.innerHTML = `<div class="cv-progress"><div class="cv-empty">等待任务数据…</div></div>`;
      const box = root.querySelector('.cv-progress');

      function evidenceList(s, progress) {
        if (Array.isArray(progress.evidence) && progress.evidence.length) return progress.evidence.slice(-12);
        const out = [];
        for (const m of s.messages || []) {
          if (m.role !== 'assistant') continue;
          for (const st of m.steps || []) {
            if (st.kind !== 'tool' && st.kind !== 'action') continue;
            const state = st.state === 'running' ? '进行中' : st.state === 'error' || st.ok === false ? '失败' : '完成';
            out.push(`${st.title || st.name || '工具'} · ${state}${st.summary ? ` · ${st.summary}` : ''}`);
          }
        }
        return out.slice(-12);
      }

      function render() {
        const s = api.session || {};
        const plan = s.plan || [];
        const progress = s.progress || {};
        const evidence = evidenceList(s, progress);
        const mark = { done: '✓', in_progress: '◐', blocked: '!', pending: '○' };
        const rows = plan
          .map(
            (t, i) => `<li class="cv-plan-item is-${esc(t.state || 'pending')}${t.skipped ? ' is-skipped' : ''}">
              <span class="cv-mark">${mark[t.state] || '○'}</span>
              <div class="cv-plan-text">
                <div class="cv-plan-title">${esc(t.title || '')}</div>
                ${t.criteria ? `<div class="cv-plan-criteria">标准：${esc(t.criteria)}</div>` : ''}
                ${t.detail ? `<div class="cv-plan-detail">${esc(t.detail)}</div>` : ''}
              </div>
              <span class="cv-plan-no">${i + 1}</span>
            </li>`
          )
          .join('');
        const section = state.section || 'status';
        const texts = {
          status: progress.status || '（空）',
          criteria: progress.criteria || '（空）',
          hypotheses: progress.hypotheses || '（空）',
          assumptions: progress.assumptions || '（空）',
        };
        const ev = (evidence || []).map((x) => `<li>${esc(x)}</li>`).join('');
        box.innerHTML = `
          <div class="cv-progress-plan">
            <div class="cv-progress-title">计划 <span>${plan.length}</span></div>
            <ol class="cv-plan">${rows || '<li class="cv-empty">当前任务没有计划</li>'}</ol>
          </div>
          <div class="cv-progress-doc">
            <div class="cv-tabs" data-role="sections">
              ${['status', 'criteria', 'hypotheses', 'assumptions']
                .map((k) => `<button class="cv-tab${section === k ? ' is-active' : ''}" type="button" data-section="${k}">${
                  { status: '状态', criteria: '标准', hypotheses: '猜想', assumptions: '假设' }[k]
                }</button>`)
                .join('')}
            </div>
            <pre class="cv-pre cv-doc-text">${esc(texts[section] || '（空）')}</pre>
            <div class="cv-progress-title">证据 <span>${(evidence || []).length}</span></div>
            <ul class="cv-evidence">${ev || '<li class="cv-empty">暂无证据</li>'}</ul>
          </div>`;
      }

      box.addEventListener('click', (e) => {
        const b = e.target.closest('[data-section]');
        if (b) {
          state.section = b.dataset.section;
          api.setState({ section: state.section });
          render();
        }
      });

      render();
      return {
        render(next) {
          state = Object.assign({}, state, next || {});
          render();
        },
        refresh: render,
        onOp(op, args) {
          if (op === 'showSection' && args.section) {
            state.section = args.section;
            api.setState({ section: state.section });
            render();
          }
          if (op === 'expandItem' && args.id) {
            state.expanded = Object.assign({}, state.expanded, { [args.id]: args.expanded !== false });
            api.setState({ expanded: state.expanded });
          }
          return {};
        },
        getState: () => state,
      };
    },
  };

  /* ---------------- terminal ---------------- */

  registry.terminal = {
    title: '终端',
    mount(root, api) {
      let state = Object.assign({ sessionId: null }, api.state || {});
      const sessions = new Map();
      root.innerHTML = `
        <div class="cv-term">
          <div class="cv-tabs" data-role="sessions"></div>
          <div class="cv-term-out" data-role="out"></div>
          <form class="cv-term-input" data-role="form">
            <span class="cv-term-prompt">›</span>
            <input class="cv-input" data-role="cmd" type="text" placeholder="向当前会话输入，Enter 发送" spellcheck="false">
            <button class="cv-btn" type="button" data-role="new">新会话</button>
          </form>
        </div>`;
      const tabsEl = root.querySelector('[data-role=sessions]');
      const outEl = root.querySelector('[data-role=out]');
      const cmdEl = root.querySelector('[data-role=cmd]');
      const form = root.querySelector('[data-role=form]');

      function renderTabs() {
        const list = [...sessions.values()];
        tabsEl.hidden = list.length === 0;
        tabsEl.innerHTML = list
          .map(
            (s) => `<button class="cv-tab${s.id === state.sessionId ? ' is-active' : ''}" type="button" data-sid="${esc(s.id)}">
              ${esc(s.name || s.id)}<small> ${esc(s.status || '')}</small>
            </button>`
          )
          .join('');
      }

      function renderOut() {
        const cur = sessions.get(state.sessionId);
        outEl.innerHTML = `<pre class="cv-term-text">${esc(cur ? cur.buffer || '' : '（没有会话；发送命令时自动创建）')}</pre>`;
        outEl.scrollTop = outEl.scrollHeight;
      }

      function render() {
        renderTabs();
        renderOut();
      }

      async function load() {
        const res = await api.terminalList();
        (res?.sessions || []).forEach((s) => {
          const cur = sessions.get(s.id) || { id: s.id, name: s.name, buffer: '' };
          cur.name = s.name;
          cur.status = s.status;
          cur.exitCode = s.exitCode;
          cur.buffer = s.tail || cur.buffer || '';
          sessions.set(s.id, cur);
        });
        if (!state.sessionId && sessions.size) state.sessionId = [...sessions.keys()][0];
        render();
      }

      function onEvent(ev) {
        if (ev.type === 'terminal-output') {
          const cur = sessions.get(ev.sessionId) || { id: ev.sessionId, name: ev.sessionId, buffer: '' };
          cur.buffer = (cur.buffer || '') + (ev.chunk || '');
          if (cur.buffer.length > 200000) cur.buffer = cur.buffer.slice(-200000);
          sessions.set(ev.sessionId, cur);
          if (ev.sessionId === state.sessionId) renderOut();
        } else if (ev.type === 'terminal-status') {
          const cur = sessions.get(ev.sessionId) || { id: ev.sessionId, name: ev.sessionId, buffer: '' };
          cur.status = ev.status;
          cur.exitCode = ev.exitCode;
          sessions.set(ev.sessionId, cur);
          renderTabs();
        }
      }

      async function send(text) {
        const t = String(text || '').trim();
        if (!t) return;
        const cur = sessions.get(state.sessionId);
        const running = cur && cur.status === 'running';
        const res = running ? await api.terminalWrite(state.sessionId, t + '\n') : await api.terminalExec(state.sessionId, t);
        if (res && res.ok === false) api.toast(res.content || res.error || '执行失败');
        cmdEl.value = '';
      }

      root.addEventListener('click', async (e) => {
        const tab = e.target.closest('[data-sid]');
        if (tab) {
          state.sessionId = tab.dataset.sid;
          api.setState({ sessionId: state.sessionId });
          render();
          return;
        }
        if (e.target.closest('[data-role=new]')) {
          const r = await api.terminalOpen();
          await load();
          const id = r && r.content ? (JSON.parse(r.content).session || {}).id : '';
          if (id) {
            state.sessionId = id;
            api.setState({ sessionId: id });
            render();
          }
        }
      });
      form.addEventListener('submit', (e) => {
        e.preventDefault();
        send(cmdEl.value);
      });

      load();
      return {
        render(next) {
          state = Object.assign({}, state, next || {});
          render();
        },
        onEvent,
        onOp(op, args) {
          if (op === 'select' && args.sessionId) {
            state.sessionId = args.sessionId;
            api.setState({ sessionId: state.sessionId });
            render();
          }
          if (op === 'clear') {
            const cur = sessions.get(state.sessionId);
            if (cur) cur.buffer = '';
            renderOut();
          }
          if (op === 'scroll') {
            if (args.to === 'top') outEl.scrollTop = 0;
            else outEl.scrollTop = outEl.scrollHeight;
          }
          return {};
        },
        getState: () => state,
      };
    },
  };

  /* ---------------- diff ---------------- */

  registry.diff = {
    title: '差异',
    mount(root, api) {
      let state = Object.assign({}, api.state || {});
      let content = '';
      let kind = 'text';
      let seq = 0;
      root.innerHTML = `
        <div class="cv-diff">
          <div class="cv-files-bar">
            <input class="cv-input" data-role="path" type="text" placeholder="工作区内文件路径" spellcheck="false">
            <button class="cv-btn" type="button" data-role="open">打开</button>
            <button class="cv-btn" type="button" data-role="next">下一处</button>
          </div>
          <div class="cv-files-body"><div class="cv-empty">${state.patch ? '' : '没有内容'}</div></div>
          <div class="cv-files-foot" data-role="meta"></div>
        </div>`;
      const pathEl = root.querySelector('[data-role=path]');
      const body = root.querySelector('.cv-files-body');
      const meta = root.querySelector('[data-role=meta]');

      async function load(path) {
        const my = ++seq;
        const res = await api.preview(path);
        if (my !== seq || !res || res.error) {
          body.innerHTML = `<div class="cv-error">${esc(res?.error || '无法读取')}</div>`;
          return;
        }
        content = res.content || '';
        kind = res.kind;
        state.path = res.path;
        api.setState({ path: state.path });
        renderDiff();
      }

      function renderDiff() {
        if (state.patch) {
          const lines = String(state.patch)
            .split('\n')
            .map((l) => {
              const cls = l.startsWith('+') ? 'add' : l.startsWith('-') ? 'del' : l.startsWith('@@') ? 'hunk' : '';
              return `<span class="cv-dl ${cls}">${esc(l)}</span>`;
            })
            .join('');
          body.innerHTML = `<pre class="cv-pre cv-diff-text">${lines}</pre>`;
          meta.textContent = state.title || 'patch';
          return;
        }
        const lines = String(content || '')
          .split('\n')
          .map((l) => `<span class="cv-dl">${esc(l)}</span>`)
          .join('');
        body.innerHTML = `<pre class="cv-pre cv-diff-text">${lines}</pre>`;
        meta.textContent = `${state.path || ''}（${kind === 'diff' ? 'patch 文件' : '文件内容'}）`;
      }

      root.addEventListener('click', async (e) => {
        if (e.target.closest('[data-role=open]')) load(pathEl.value.trim());
        if (e.target.closest('[data-role=next]')) {
          const pre = body.querySelector('pre');
          if (pre) {
            const hunks = [...pre.querySelectorAll('.hunk')];
            if (hunks.length) {
              const top = pre.scrollTop;
              const next = hunks.find((h) => h.offsetTop > top + 4) || hunks[0];
              pre.scrollTop = Math.max(0, next.offsetTop - 8);
            }
          }
        }
      });
      pathEl.addEventListener('keydown', (e) => {
        if (e.key === 'Enter' && !e.isComposing) {
          e.preventDefault();
          load(pathEl.value.trim());
        }
      });

      if (state.patch) renderDiff();
      else if (state.path) {
        pathEl.value = state.path;
        load(state.path);
      } else body.innerHTML = '<div class="cv-empty">输入工作区内的文件路径，或让 agent 用 diff 画布展示 patch。</div>';

      return {
        render(next) {
          state = Object.assign({}, state, next || {});
          if (state.patch) renderDiff();
        },
        onOp(op, args) {
          if (op === 'nextHunk' || op === 'prevHunk') {
            const pre = body.querySelector('pre');
            if (pre) {
              const hunks = [...pre.querySelectorAll('.hunk')];
              if (hunks.length) {
                const top = pre.scrollTop;
                const target =
                  op === 'nextHunk'
                    ? hunks.find((h) => h.offsetTop > top + 4) || hunks[0]
                    : [...hunks].reverse().find((h) => h.offsetTop < top - 4) || hunks[hunks.length - 1];
                pre.scrollTop = Math.max(0, target.offsetTop - 8);
              }
            }
          }
          return {};
        },
        getState: () => state,
      };
    },
  };

  /* ---------------- doc ---------------- */

  registry.doc = {
    title: '文档',
    mount(root, api) {
      let state = Object.assign({ markdown: '', title: '文档' }, api.state || {});
      root.innerHTML = `<div class="cv-doc"><h2 class="cv-doc-title"></h2><div class="cv-doc-body"></div></div>`;
      const title = root.querySelector('.cv-doc-title');
      const body = root.querySelector('.cv-doc-body');
      function render() {
        title.textContent = state.title || '文档';
        body.innerHTML = md(state.markdown || '');
      }
      render();
      return {
        render(next) {
          state = Object.assign({}, state, next || {});
          render();
        },
        onOp() {
          return {};
        },
        getState: () => state,
      };
    },
  };

  /* ---------------- form ---------------- */

  registry.form = {
    title: '表单',
    mount(root, api) {
      let state = Object.assign({ questions: [], answers: null }, api.state || {});
      root.innerHTML = `<form class="cv-form"></form>`;
      const form = root.querySelector('.cv-form');

      function render() {
        const qs = state.questions || [];
        if (!qs.length) {
          form.innerHTML = '<div class="cv-empty">等待 agent 提问</div>';
          return;
        }
        const answered = state.answers;
        form.innerHTML =
          qs
            .map((q, i) => {
              const id = q.id || `q${i + 1}`;
              const label = q.label || q.question || q.title || `问题 ${i + 1}`;
              if (q.type === 'confirm' || q.type === 'boolean') {
                return `<div class="cv-form-row"><div class="cv-form-label">${esc(label)}</div>
                  <div class="cv-seg"><label><input type="radio" name="${esc(id)}" value="是"> 是</label>
                  <label><input type="radio" name="${esc(id)}" value="否"> 否</label></div></div>`;
              }
              if (q.type === 'single' || q.options) {
                const opts = (q.options || [])
                  .map((o) => `<label class="cv-option"><input type="radio" name="${esc(id)}" value="${esc(o)}"> ${esc(o)}</label>`)
                  .join('');
                return `<div class="cv-form-row"><div class="cv-form-label">${esc(label)}</div><div class="cv-options">${opts}</div></div>`;
              }
              return `<div class="cv-form-row"><div class="cv-form-label">${esc(label)}</div>
                <input class="cv-input" name="${esc(id)}" type="text" value="${esc(answered?.[id] || '')}" spellcheck="false"></div>`;
            })
            .join('') +
          `<div class="cv-form-foot"><button class="cv-btn primary" type="submit">提交</button></div>`;
      }

      form.addEventListener('submit', (e) => {
        e.preventDefault();
        const values = {};
        new FormData(form).forEach((v, k) => (values[k] = v));
        (state.questions || []).forEach((q, i) => {
          const id = q.id || `q${i + 1}`;
          if (values[id] == null) {
            const input = form.querySelector(`[name="${id}"]`);
            if (input) values[id] = input.value || '';
          }
        });
        state.answers = values;
        api.setState({ answers: values });
        api.userEvent('提交表单', JSON.stringify(values));
        try {
          window.dispatchEvent(new CustomEvent('silo:canvas-form', { detail: values }));
        } catch {}
        render();
      });
      render();
      return {
        render(next) {
          state = Object.assign({}, state, next || {});
          render();
        },
        onOp() {
          return {};
        },
        getState: () => state,
      };
    },
  };

  window.SiloCanvasTypes = registry;
})();
