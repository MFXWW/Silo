/*! sui.js v0.1.0 | keyboard-first UI kit for Silo | generated, do not edit */
(function () {
'use strict';

/* ---------- 00-ns.js ---------- */
/* =========================================================
   00 · 命名空间与通用工具
   经典脚本（非 ESM），共享 window.Sui。符合 file:// + CSP script-src 'self'。
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui || (global.Sui = {});
  Sui.version = '0.1.0';

  let uidSeq = 0;
  Sui.uid = function (prefix) {
    return (prefix || 'sui') + '-' + (++uidSeq);
  };

  function appendChildren(el, kids) {
    const flat = kids.flat(Infinity);
    for (let i = 0; i < flat.length; i++) {
      const k = flat[i];
      if (k == null || k === false || k === true) continue;
      el.appendChild(k.nodeType ? k : document.createTextNode(String(k)));
    }
  }

  /**
   * h('button', { class:'sui-btn', text:'保存', onclick: fn, attrs:{...}, dataset:{...} }, ...children)
   * 所有以 on 开头且值为函数的键都会绑定为事件。
   */
  Sui.h = function (tag, props, ...kids) {
    const el = document.createElement(tag);
    if (props) {
      for (const key of Object.keys(props)) {
        const value = props[key];
        if (value == null || value === false) continue;
        if (key === 'class' || key === 'className') el.className = value;
        else if (key === 'text') el.textContent = value;
        else if (key === 'html') el.innerHTML = value;
        else if (key === 'dataset') Object.assign(el.dataset, value);
        else if (key === 'style' && typeof value === 'object') Object.assign(el.style, value);
        else if (key === 'attrs') { for (const a of Object.keys(value)) el.setAttribute(a, value[a]); }
        else if (key === 'ref' && typeof value === 'function') value(el);
        else if (key.slice(0, 2) === 'on' && typeof value === 'function') {
          el.addEventListener(key.slice(2).toLowerCase(), value);
        } else {
          el.setAttribute(key, value === true ? '' : value);
        }
      }
    }
    appendChildren(el, kids);
    return el;
  };

  Sui.frag = function (...kids) {
    const f = document.createDocumentFragment();
    appendChildren(f, kids);
    return f;
  };

  Sui.clamp = function (n, min, max) {
    return n < min ? min : n > max ? max : n;
  };

  Sui.on = function (target, type, fn, opts) {
    target.addEventListener(type, fn, opts);
    return function off() {
      target.removeEventListener(type, fn, opts);
    };
  };

  /** 焦点是否在文本输入环境里（此时方向键应归输入框） */
  Sui.isTyping = function (el) {
    if (!el || el.nodeType !== 1) return false;
    const tag = el.tagName;
    if (tag === 'INPUT') {
      const t = (el.type || 'text').toLowerCase();
      return /^(text|search|url|tel|email|password|number|date|time|datetime-local|month|week)$/.test(t);
    }
    if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
    if (el.isContentEditable) return true;
    return false;
  };

  /** 不依赖布局的可见性判断（hidden 属性 / 祖先 hidden） */
  Sui.visible = function (el) {
    if (!el || el.nodeType !== 1) return false;
    if (el.hidden) return false;
    if (el.closest('[hidden]')) return false;
    return true;
  };

  Sui.enabled = function (el) {
    return !el.disabled && el.getAttribute('aria-disabled') !== 'true';
  };

  /** 仅在需要时滚动容器，避免整页跳动 */
  Sui.scrollInto = function (el, container) {
    const c = container || el.parentElement;
    if (!c || typeof el.getBoundingClientRect !== 'function') return;
    const er = el.getBoundingClientRect();
    const cr = c.getBoundingClientRect();
    if (!er.height && !er.width) return;
    const top = er.top - cr.top;
    const bottom = er.bottom - cr.bottom;
    if (top < 0) c.scrollTop += top;
    else if (bottom > 0) c.scrollTop += bottom;
    const left = er.left - cr.left;
    const right = er.right - cr.right;
    if (left < 0) c.scrollLeft += left;
    else if (right > 0) c.scrollLeft += right;
  };

  Sui.focusEl = function (el) {
    if (!el || typeof el.focus !== 'function') return;
    try { el.focus({ preventScroll: true }); } catch (_) { el.focus(); }
    Sui.scrollInto(el);
  };

  // 同一元素上重复初始化时先销毁旧实例
  const registry = new WeakMap();
  Sui.mount = function (el, key, create) {
    let map = registry.get(el);
    if (!map) { map = Object.create(null); registry.set(el, map); }
    if (map[key]) { try { map[key].destroy(); } catch (_) { /* noop */ } }
    const instance = create();
    map[key] = instance;
    return instance;
  };

  Sui.empty = function (el) {
    while (el.firstChild) el.removeChild(el.firstChild);
  };
})(window);

/* ---------- 10-keys.js ---------- */
/* =========================================================
   10 · 组合键解析 + 全局快捷键作用域栈
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;
  const keys = Sui.keys = Sui.keys || {};

  const ALIAS = {
    esc: 'escape',
    spacebar: 'space',
    ' ': 'space',
    del: 'delete',
    ins: 'insert',
    return: 'enter',
    up: 'arrowup',
    down: 'arrowdown',
    left: 'arrowleft',
    right: 'arrowright',
    pgup: 'pageup',
    pgdn: 'pagedown',
    opt: 'alt',
    option: 'alt',
    cmd: 'meta',
    command: 'meta',
    win: 'meta',
    control: 'ctrl'
  };

  function normKey(raw) {
    if (!raw) return '';
    const k = String(raw).toLowerCase();
    if (k === ' ' || k === 'spacebar') return 'space';
    return ALIAS[k] || k;
  }
  keys.normKey = normKey;

  /** 把 'Ctrl+Shift+K' 解析为固定顺序的规范串 'ctrl+shift+k' */
  function normalizeSpec(spec) {
    const parts = String(spec).split('+').filter(Boolean);
    let ctrl = false, alt = false, shift = false, meta = false, key = '';
    for (const raw of parts) {
      const p = raw.trim().toLowerCase();
      if (!p) continue;
      if (p === 'ctrl' || p === 'control') ctrl = true;
      else if (p === 'alt' || p === 'option' || p === 'opt') alt = true;
      else if (p === 'shift') shift = true;
      else if (p === 'meta' || p === 'cmd' || p === 'win') meta = true;
      else key = normKey(p);
    }
    if (!key) key = '+';
    return join(ctrl, alt, shift, meta, key);
  }

  function join(ctrl, alt, shift, meta, key) {
    return [ctrl && 'ctrl', alt && 'alt', shift && 'shift', meta && 'meta', key]
      .filter(Boolean).join('+');
  }

  function specFromEvent(e) {
    const key = normKey(e.key);
    if (!key) return '';
    // 纯修饰键不产生有效组合
    if (key === 'control' || key === 'shift' || key === 'alt' || key === 'meta') return '';
    return join(e.ctrlKey, e.altKey, e.shiftKey, e.metaKey, key);
  }

  keys.normalizeSpec = normalizeSpec;
  keys.specFromEvent = specFromEvent;
  keys.matches = function (e, spec) {
    return specFromEvent(e) === normalizeSpec(spec);
  };

  function makeTable(map) {
    const table = new Map();
    for (const spec of Object.keys(map)) {
      const fn = map[spec];
      if (typeof fn !== 'function') continue;
      table.set(spec === '*' ? '*' : normalizeSpec(spec), fn);
    }
    return table;
  }

  // ---------------- 作用域栈 ----------------

  const layers = [];
  let listening = false;

  function ensureListener() {
    if (listening) return;
    listening = true;
    document.addEventListener('keydown', onKeydown, true);
  }

  function onKeydown(e) {
    const spec = specFromEvent(e);
    for (let i = layers.length - 1; i >= 0; i--) {
      const layer = layers[i];
      if (layer.disabled) continue;
      if (layer.root !== document && !layer.root.contains(e.target)) continue;
      if (layer.when && !layer.when(e)) continue;
      const fn = spec && (layer.table.get(spec) || layer.table.get('*'));
      if (fn) {
        if (fn(e) === false) return; // 显式放行
        e.preventDefault();
        e.stopPropagation();
        return;
      }
      if (layer.absorb) return; // 模态层吞掉按键，下层全局快捷键不触发
    }
  }

  /**
   * keys.layer({ map, root, when, absorb, disabled })
   * 返回 { dispose(), setEnabled(bool), isTop() }
   */
  keys.layer = function (opts) {
    const layer = {
      table: makeTable(opts.map || {}),
      root: opts.root || document,
      when: opts.when || null,
      absorb: !!opts.absorb,
      disabled: !!opts.disabled
    };
    layers.push(layer);
    ensureListener();
    return {
      dispose: function () {
        const i = layers.indexOf(layer);
        if (i >= 0) layers.splice(i, 1);
      },
      setEnabled: function (on) { layer.disabled = !on; },
      isTop: function () { return layers[layers.length - 1] === layer; }
    };
  };

  /**
   * keys.bind(root, map, { ignoreTyping })
   * 在指定元素作用域内绑定快捷键（元素级监听，不进入全局栈）。
   */
  keys.bind = function (root, map, opts) {
    const o = opts || {};
    const table = makeTable(map);
    const handler = function (e) {
      if (o.ignoreTyping !== false && Sui.isTyping(e.target) && !o.allowInInput) return;
      const spec = specFromEvent(e);
      if (!spec) return;
      const fn = table.get(spec) || table.get('*');
      if (!fn) return;
      if (fn(e) === false) return;
      e.preventDefault();
      e.stopPropagation();
    };
    root.addEventListener('keydown', handler);
    return function off() { root.removeEventListener('keydown', handler); };
  };
})(window);

/* ---------- 20-focus.js ---------- */
/* =========================================================
   20 · 焦点：键盘焦点环、可聚焦集合、焦点陷阱（Tab 循环 + Esc）
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;
  const focus = Sui.focus = Sui.focus || {};

  const FOCUSABLE_SELECTOR = [
    'a[href]',
    'area[href]',
    'button:not([disabled])',
    'input:not([disabled]):not([type="hidden"])',
    'select:not([disabled])',
    'textarea:not([disabled])',
    'summary',
    'iframe',
    'audio[controls]',
    'video[controls]',
    '[contenteditable="true"]',
    '[tabindex]'
  ].join(',');

  focus.selector = FOCUSABLE_SELECTOR;

  /** 容器内所有可用 Tab 到达的元素（按 DOM 顺序） */
  focus.focusables = function (root) {
    const list = Array.prototype.slice.call(root.querySelectorAll(FOCUSABLE_SELECTOR));
    return list.filter(function (el) {
      if (el.tabIndex < 0) return false;
      if (!Sui.visible(el)) return false;
      if (el.closest('[aria-hidden="true"]')) return false;
      return true;
    });
  };

  // ---------------- 键盘焦点环 ----------------

  function isNavKey(e) {
    const k = e.key;
    return !(k === 'Shift' || k === 'Control' || k === 'Alt' || k === 'Meta' || k === 'CapsLock' || k === 'Dead');
  }

  function setKeyboardMode(on) {
    document.documentElement.classList.toggle('sui-kb', !!on);
  }
  focus.setKeyboardMode = setKeyboardMode;
  focus.isKeyboardMode = function () {
    return document.documentElement.classList.contains('sui-kb');
  };

  document.addEventListener('keydown', function (e) {
    if (isNavKey(e)) setKeyboardMode(true);
  }, true);
  document.addEventListener('pointerdown', function () { setKeyboardMode(false); }, true);
  document.addEventListener('mousedown', function () { setKeyboardMode(false); }, true);

  // ---------------- 焦点陷阱栈 ----------------

  const traps = [];

  focus.stackDepth = function () { return traps.length; };

  /**
   * focus.trap(root, { initial, onEscape, escape, returnFocus })
   * Tab / Shift+Tab 在 root 内循环；Esc 交给 onEscape；关闭后焦点归还。
   */
  focus.trap = function (root, opts) {
    const o = opts || {};
    const previous = document.activeElement;
    const entry = { root: root };

    if (!root.hasAttribute('tabindex')) root.setAttribute('tabindex', '-1');
    traps.push(entry);

    function items() {
      return focus.focusables(root).filter(function (el) {
        return !el.hasAttribute('data-sui-no-trap');
      });
    }

    function firstOrLast(last) {
      const list = items();
      if (!list.length) { Sui.focusEl(root); return; }
      Sui.focusEl(last ? list[list.length - 1] : list[0]);
    }

    function onKey(e) {
      if (traps[traps.length - 1] !== entry) return;
      if (e.key === 'Escape') {
        if (o.escape === false) return;
        if (o.onEscape) {
          e.preventDefault();
          e.stopPropagation();
          o.onEscape(e);
        }
        return;
      }
      if (e.key !== 'Tab') return;
      const list = items();
      if (!list.length) {
        e.preventDefault();
        Sui.focusEl(root);
        return;
      }
      const first = list[0];
      const last = list[list.length - 1];
      const active = document.activeElement;
      if (!root.contains(active)) {
        e.preventDefault();
        Sui.focusEl(e.shiftKey ? last : first);
        return;
      }
      if (e.shiftKey && (active === first || active === root)) {
        e.preventDefault();
        Sui.focusEl(last);
      } else if (!e.shiftKey && active === last) {
        e.preventDefault();
        Sui.focusEl(first);
      }
    }

    // 焦点被程序化移出时拉回（只对栈顶陷阱生效）
    function onFocusIn(e) {
      if (traps[traps.length - 1] !== entry) return;
      if (root.contains(e.target)) return;
      queueMicrotask(function () {
        if (traps[traps.length - 1] !== entry) return;
        if (root.contains(document.activeElement)) return;
        firstOrLast(false);
      });
    }

    document.addEventListener('keydown', onKey, true);
    document.addEventListener('focusin', onFocusIn, true);

    function focusInitial() {
      let target = null;
      const spec = o.initial;
      if (typeof spec === 'string') target = root.querySelector(spec);
      else if (spec && spec.nodeType === 1) target = spec;
      else if (typeof spec === 'function') target = spec();
      if (!target) target = root.querySelector('[data-autofocus]');
      if (!target) target = items()[0];
      Sui.focusEl(target || root);
    }

    function destroy() {
      const i = traps.indexOf(entry);
      if (i >= 0) traps.splice(i, 1);
      document.removeEventListener('keydown', onKey, true);
      document.removeEventListener('focusin', onFocusIn, true);
      if (o.returnFocus !== false && previous && previous.isConnected) {
        try { previous.focus({ preventScroll: true }); } catch (_) { /* noop */ }
      }
    }

    return {
      focusInitial: focusInitial,
      destroy: destroy,
      root: root,
      items: items,
      isTop: function () { return traps[traps.length - 1] === entry; }
    };
  };

  /** 一次性：把焦点移到 root 的第一个/最后一个可聚焦元素 */
  focus.first = function (root) {
    const list = focus.focusables(root);
    if (list.length) Sui.focusEl(list[0]);
  };
  focus.last = function (root) {
    const list = focus.focusables(root);
    if (list.length) Sui.focusEl(list[list.length - 1]);
  };
})(window);

/* ---------- 30-roving.js ---------- */
/* =========================================================
   30 · roving tabindex（组内方向键导航）+ typeahead
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  /**
   * Sui.typeahead({ getText, onMatch, start })
   * 连续输入的字母在 800ms 内累积成前缀，匹配则跳转。
   */
  Sui.typeahead = function (opts) {
    const o = opts || {};
    let buffer = '';
    let timer = 0;

    function reset() {
      buffer = '';
      if (timer) { clearTimeout(timer); timer = 0; }
    }

    function feed(ch) {
      if (!ch) return false;
      reset();
      buffer = ch.toLowerCase();
      timer = setTimeout(reset, o.reset || 800);
      const texts = o.getText() || [];
      const n = texts.length;
      if (!n) return false;
      const start = typeof o.start === 'function' ? o.start() : (o.start || 0);
      for (let step = 1; step <= n; step++) {
        const i = ((start + step) % n + n) % n;
        const t = String(texts[i] || '').trim().toLowerCase();
        if (t.startsWith(buffer)) {
          if (o.onMatch) o.onMatch(i);
          return true;
        }
      }
      return false;
    }

    return {
      feed: feed,
      reset: reset,
      get buffer() { return buffer; }
    };
  };

  /**
   * Sui.roving({ container, item, orientation, loop, page, typeahead, filter, onMove })
   * - container：键盘监听挂在这里（事件从 item 冒泡上来）
   * - 记住当前项，并维护组内唯一的 tabindex=0
   * - orientation: 'vertical' | 'horizontal' | 'both'
   */
  Sui.roving = function (opts) {
    const o = opts || {};
    const container = o.container;
    const itemSel = o.item || '[data-sui-item]';
    let orientation = o.orientation || 'vertical';
    const loop = o.loop !== false;
    const pageSize = o.page || 5;
    const useTypeahead = o.typeahead !== false;

    let items = [];
    let current = -1;

    function collect() {
      let list = Array.prototype.slice.call(container.querySelectorAll(itemSel));
      if (o.filter) return list.filter(function (el) { return !!o.filter(el); });
      return list.filter(function (el) { return Sui.enabled(el) && Sui.visible(el); });
    }

    function applyTabstop(index) {
      for (let i = 0; i < items.length; i++) {
        items[i].tabIndex = i === index ? 0 : -1;
      }
    }

    function resolveIndex(preferredEl) {
      if (!items.length) return -1;
      if (preferredEl) {
        const i = items.indexOf(preferredEl);
        if (i >= 0) return i;
      }
      if (current >= 0 && current < items.length && o.sticky !== false) return current;
      for (let i = 0; i < items.length; i++) {
        if (items[i].tabIndex === 0) return i;
      }
      return 0;
    }

    function sync(preferredEl) {
      if (!items.length) { current = -1; return; }
      current = resolveIndex(preferredEl);
      applyTabstop(current);
    }

    function refresh() {
      items = collect();
      sync(document.activeElement);
      return items;
    }

    function focusAt(index, ev) {
      if (!items.length) return;
      const n = items.length;
      const next = loop ? ((index % n) + n) % n : Sui.clamp(index, 0, n - 1);
      const prev = current;
      current = next;
      applyTabstop(next);
      Sui.focusEl(items[next]);
      if (o.onMove) o.onMove(next, prev, ev);
    }

    const typeahead = Sui.typeahead({
      getText: function () { return items.map(function (el) { return el.textContent || ''; }); },
      start: function () { return current; },
      onMatch: function (i) { focusAt(i); }
    });

    function isEditableTarget(el) {
      return Sui.isTyping(el) && !o.allowTyping;
    }

    function onKeydown(e) {
      if (isEditableTarget(e.target)) return;
      const target = e.target.closest ? e.target.closest(itemSel) : null;
      if (!target || !container.contains(target)) return;
      const index = items.indexOf(target);
      if (index < 0) return;

      const mod = e.ctrlKey || e.metaKey || e.altKey;
      let handled = true;

      switch (e.key) {
        case 'ArrowUp':
          if (orientation === 'horizontal') handled = false; else focusAt(index - 1, e);
          break;
        case 'ArrowDown':
          if (orientation === 'horizontal') handled = false; else focusAt(index + 1, e);
          break;
        case 'ArrowLeft':
          if (orientation === 'vertical') handled = false; else focusAt(index - 1, e);
          break;
        case 'ArrowRight':
          if (orientation === 'vertical') handled = false; else focusAt(index + 1, e);
          break;
        case 'Home':
          focusAt(0, e);
          break;
        case 'End':
          focusAt(items.length - 1, e);
          break;
        case 'PageUp':
          focusAt(index - pageSize, e);
          break;
        case 'PageDown':
          focusAt(index + pageSize, e);
          break;
        default: {
          const ch = (!mod && e.key.length === 1 && e.key !== ' ') ? e.key : '';
          if (useTypeahead && ch) handled = typeahead.feed(ch);
          else handled = false;
        }
      }

      if (handled) {
        e.preventDefault();
        e.stopPropagation();
      }
    }

    function onFocusIn(e) {
      const el = e.target.closest ? e.target.closest(itemSel) : null;
      if (!el || items.indexOf(el) < 0) return;
      const i = items.indexOf(el);
      if (i !== current) {
        current = i;
        applyTabstop(i);
      }
    }

    container.addEventListener('keydown', onKeydown);
    container.addEventListener('focusin', onFocusIn);

    items = collect();
    sync(null);

    return {
      refresh: refresh,
      focus: focusAt,
      getItems: function () { return items.slice(); },
      getIndex: function () { return current; },
      setOrientation: function (v) { /* 由闭包外使用时请不要缓存 orient */ orientation = v; },
      typeahead: typeahead,
      destroy: function () {
        container.removeEventListener('keydown', onKeydown);
        container.removeEventListener('focusin', onFocusIn);
        typeahead.reset();
      }
    };
  };
})(window);

/* ---------- 50-button.js ---------- */
/* =========================================================
   50 · Button / Toolbar
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  function isNativeButton(el) {
    if (el.tagName === 'BUTTON') return true;
    if (el.tagName === 'INPUT') return /^(button|submit|reset)$/i.test(el.type);
    return false;
  }

  /**
   * Sui.button(el, { shortcut })
   * 原生 button 由浏览器处理 Space/Enter；非原生元素补齐 role / tabindex / 键盘激活。
   */
  Sui.button = function (el, opts) {
    const o = opts || {};
    if (o.shortcut) el.setAttribute('aria-keyshortcuts', o.shortcut);

    if (isNativeButton(el)) {
      if (!el.classList.contains('sui-btn')) el.classList.add('sui-btn');
      return { el: el, click: function () { el.click(); }, destroy: function () {} };
    }

    el.classList.add('sui-btn');
    el.setAttribute('role', 'button');
    if (!el.hasAttribute('tabindex')) el.tabIndex = 0;

    const off = Sui.on(el, 'keydown', function (e) {
      if (e.key !== ' ' && e.key !== 'Enter') return;
      if (e.repeat) { e.preventDefault(); return; }
      if (!Sui.enabled(el)) return;
      e.preventDefault();
      el.click();
    });

    return { el: el, click: function () { el.click(); }, destroy: off };
  };

  /**
   * Sui.toolbar(root, { label, orientation, loop })
   * ←→ 在按钮间移动（纵向工具栏用 ↑↓），Home/End 首尾，Tab 整组进出。
   */
  Sui.toolbar = function (root, opts) {
    const o = opts || {};
    const itemSel = o.item || '[data-sui-item]';

    root.classList.add('sui-toolbar');
    root.setAttribute('role', 'toolbar');
    if (o.orientation) root.setAttribute('aria-orientation', o.orientation);
    if (o.label && !root.hasAttribute('aria-label')) root.setAttribute('aria-label', o.label);

    const rv = Sui.roving({
      container: root,
      item: itemSel,
      orientation: o.orientation === 'vertical' ? 'vertical' : 'horizontal',
      loop: o.loop !== false,
      typeahead: o.typeahead !== false
    });

    // 非原生按钮的 Space/Enter 激活（原生 button 自己会处理）
    const off = Sui.on(root, 'keydown', function (e) {
      if (e.key !== ' ' && e.key !== 'Enter') return;
      const item = e.target.closest ? e.target.closest(itemSel) : null;
      if (!item || isNativeButton(item)) return;
      if (!Sui.enabled(item)) return;
      e.preventDefault();
      item.click();
    });

    return {
      el: root,
      refresh: rv.refresh,
      focus: rv.focus,
      getIndex: rv.getIndex,
      destroy: function () { off(); rv.destroy(); }
    };
  };
})(window);

/* ---------- 51-listbox.js ---------- */
/* =========================================================
   51 · Listbox（单选 / 多选 / 范围选择 / typeahead）
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  /**
   * Sui.listbox(root, { multi, label, onSelect(values, options, indices), onActivate(value, el, event) })
   * 约定子项：.sui-option 或 [role="option"]，可用 data-value 指定值。
   */
  Sui.listbox = function (root, opts) {
    const o = opts || {};
    return Sui.mount(root, 'listbox', function () {
      const itemSel = o.item || '.sui-option, [role="option"]';

      root.classList.add('sui-listbox');
      root.setAttribute('role', 'listbox');
      if (o.multi) root.setAttribute('aria-multiselectable', 'true');
      if (o.label && !root.hasAttribute('aria-label')) root.setAttribute('aria-label', o.label);

      let selected = new Set();
      let anchor = -1;

      const rv = Sui.roving({
        container: root,
        item: itemSel,
        orientation: 'vertical',
        loop: o.loop !== false,
        page: o.page || 6,
        typeahead: o.typeahead !== false,
        onMove: function (i, prev, ev) {
          if (o.multi && ev && ev.shiftKey) extendTo(i, prev);
          else anchor = i;
        }
      });

      function options() { return rv.getItems(); }

      function valueOf(el, i) {
        return el && el.dataset && el.dataset.value != null ? el.dataset.value : String(i);
      }

      function valuesOf(indices) {
        const list = options();
        return indices.map(function (i) { return valueOf(list[i], i); });
      }

      function paint() {
        options().forEach(function (el, i) {
          el.setAttribute('aria-selected', selected.has(i) ? 'true' : 'false');
        });
      }

      function emit() {
        if (!o.onSelect) return;
        const indices = Array.from(selected).sort(function (a, b) { return a - b; });
        o.onSelect(valuesOf(indices), indices.map(function (i) { return options()[i]; }), indices);
      }

      function setSelection(list, notify) {
        const n = options().length;
        selected = new Set(list.filter(function (i) { return i >= 0 && i < n; }));
        paint();
        if (notify !== false) emit();
      }

      function toggle(i) {
        if (selected.has(i)) selected.delete(i); else selected.add(i);
        anchor = i;
        paint();
        emit();
      }

      function extendTo(i, prev) {
        if (anchor < 0) anchor = prev >= 0 ? prev : i;
        const a = Math.min(anchor, i);
        const b = Math.max(anchor, i);
        const range = [];
        for (let k = a; k <= b; k++) range.push(k);
        setSelection(range);
      }

      function activate(i, ev, fromPointer) {
        const el = options()[i];
        if (!el) return;
        if (o.onActivate) o.onActivate(valueOf(el, i), el, ev);
        else if (!fromPointer) el.click();
      }

      function onKeydown(e) {
        const target = e.target.closest ? e.target.closest(itemSel) : null;
        if (!target) return;
        const list = options();
        const i = list.indexOf(target);
        if (i < 0) return;

        if (e.key === ' ') {
          e.preventDefault();
          if (o.multi) toggle(i);
          else { setSelection([i]); activate(i, e); }
          return;
        }
        if (e.key === 'Enter') {
          e.preventDefault();
          if (o.multi) toggle(i);
          else { setSelection([i]); activate(i, e); }
          return;
        }
        if (o.multi && (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'a') {
          e.preventDefault();
          setSelection(list.map(function (_, k) { return k; }));
          return;
        }
        if (o.multi && e.shiftKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
          // roving 已把焦点移到新项，按新位置扩展范围
          const active = list.indexOf(document.activeElement);
          if (active >= 0) {
            e.preventDefault();
            extendTo(active, i);
          }
        }
      }

      function onClick(e) {
        const el = e.target.closest ? e.target.closest(itemSel) : null;
        if (!el) return;
        const i = options().indexOf(el);
        if (i < 0) return;
        if (o.multi && (e.ctrlKey || e.metaKey)) {
          toggle(i);
        } else if (o.multi && e.shiftKey) {
          extendTo(i, i);
        } else if (o.multi) {
          setSelection([i]);
          anchor = i;
        } else {
          setSelection([i]);
          activate(i, e, true);
          anchor = i;
        }
      }

      const offKey = Sui.on(root, 'keydown', onKeydown);
      const offClick = Sui.on(root, 'click', onClick);

      // 读取 DOM 上的初始选中态
      options().forEach(function (el, i) {
        if (el.getAttribute('aria-selected') === 'true') selected.add(i);
      });
      paint();

      return {
        el: root,
        refresh: function () { const list = rv.refresh(); paint(); return list; },
        getSelection: function () { return Array.from(selected).sort(function (a, b) { return a - b; }); },
        getValues: function () { return valuesOf(Array.from(selected).sort(function (a, b) { return a - b; })); },
        select: function (arg) { setSelection(Array.isArray(arg) ? arg : [arg]); },
        setSelection: setSelection,
        getIndex: rv.getIndex,
        focus: rv.focus,
        destroy: function () { offKey(); offClick(); rv.destroy(); }
      };
    });
  };
})(window);

/* ---------- 52-menu.js ---------- */
/* =========================================================
   52 · Menu / Menubar
   结构约定：
     <div class="sui-menubar" role="menubar">
       <button role="menuitem" data-menu="file" aria-expanded="false">文件</button>
     </div>
     <div class="sui-menu" role="menu" data-sui-menu="file" hidden>
       <button role="menuitem">新建</button>
       <div role="separator" class="sui-menu-sep"></div>
       <button role="menuitem" aria-haspopup="true" data-menu="recent">最近打开</button>
     </div>
     <div class="sui-menu" role="menu" data-sui-menu="recent" hidden>…</div>
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;
  const ITEM_SEL = '[role="menuitem"]';
  const typeaheads = new WeakMap();

  function panelItems(menu) {
    return Array.prototype.slice.call(menu.querySelectorAll(ITEM_SEL)).filter(function (el) {
      return Sui.enabled(el) && Sui.visible(el);
    });
  }

  function focusItem(items, index) {
    if (!items.length) return;
    const n = items.length;
    const i = ((index % n) + n) % n;
    for (let k = 0; k < n; k++) items[k].tabIndex = k === i ? 0 : -1;
    Sui.focusEl(items[i]);
  }

  function positionMenu(menu, anchor, side) {
    menu.hidden = false;
    menu.style.position = 'fixed';
    menu.style.visibility = 'hidden';
    menu.style.left = '0px';
    menu.style.top = '0px';
    const mr = menu.getBoundingClientRect();
    const vw = window.innerWidth || 1024;
    const vh = window.innerHeight || 768;
    let left = side ? anchor.right - 2 : anchor.left;
    let top = side ? anchor.top : anchor.bottom + 2;
    if (left + mr.width > vw - 8) left = Math.max(8, anchor.left - mr.width + 2);
    if (top + mr.height > vh - 8) {
      const above = (side ? anchor.bottom : anchor.top) - mr.height;
      top = above >= 8 ? above : Math.max(8, vh - mr.height - 8);
    }
    menu.style.left = Math.round(left) + 'px';
    menu.style.top = Math.round(top) + 'px';
    menu.style.visibility = '';
  }

  function detach(menu) {
    if (!menu.__suiPlaceholder) {
      const ph = document.createComment('sui-menu-anchor');
      menu.parentNode.insertBefore(ph, menu);
      menu.__suiPlaceholder = ph;
    }
    document.body.appendChild(menu);
  }

  function reattach(menu) {
    const ph = menu.__suiPlaceholder;
    if (ph && ph.parentNode) ph.parentNode.insertBefore(menu, ph);
    menu.__suiPlaceholder = null;
  }

  function typeaheadFor(menu) {
    let ta = typeaheads.get(menu);
    if (!ta) {
      ta = Sui.typeahead({
        getText: function () {
          return panelItems(menu).map(function (el) { return el.textContent || ''; });
        },
        start: function () {
          return Math.max(0, panelItems(menu).indexOf(document.activeElement));
        },
        onMatch: function (i) { focusItem(panelItems(menu), i); }
      });
      typeaheads.set(menu, ta);
    }
    return ta;
  }

  function makeController(config) {
    const panels = []; // 0 = 根菜单，向后依次是子菜单

    const ctl = {
      panels: panels,
      openRoot: openRoot,
      closeAll: closeAll,
      closePanel: closePanel,
      openSub: openSub,
      bind: bind,
      destroy: function () { closeAll({ restoreFocus: false }); }
    };

    function bind(menu) {
      if (menu.__suiBoundController === ctl) return;
      if (menu.__suiPanelHandler) menu.removeEventListener('keydown', menu.__suiPanelHandler);
      const handler = function (e) { handleKey(e, menu); };
      menu.__suiPanelHandler = handler;
      menu.__suiBoundController = ctl;
      menu.addEventListener('keydown', handler);
    }

    function closePanel(index, restoreFocus) {
      const rec = panels[index];
      if (!rec) return;
      while (panels.length > index) {
        const top = panels.pop();
        top.menu.hidden = true;
        if (top.trigger) {
          top.trigger.setAttribute('aria-expanded', 'false');
          top.trigger.removeAttribute('data-active');
        }
        reattach(top.menu);
      }
      if (restoreFocus && rec.trigger) Sui.focusEl(rec.trigger);
    }

    function closeAll(opts) {
      const o = opts || {};
      const root = panels[0];
      while (panels.length) closePanel(panels.length - 1, false);
      document.removeEventListener('pointerdown', onDocPointer, true);
      window.removeEventListener('resize', onWindowChange);
      window.removeEventListener('scroll', onScroll, true);
      if (o.restoreFocus !== false && root && root.trigger) Sui.focusEl(root.trigger);
    }

    function openRoot(trigger, focusMode) {
      const menu = config.getMenu(trigger);
      if (!menu) return false;
      closeAll({ restoreFocus: false });
      detach(menu);
      panels.push({ menu: menu, trigger: trigger });
      trigger.setAttribute('aria-expanded', 'true');
      trigger.setAttribute('data-active', 'true');
      positionMenu(menu, trigger.getBoundingClientRect(), false);
      bind(menu);
      if (focusMode && focusMode !== 'none') {
        const items = panelItems(menu);
        focusItem(items, focusMode === 'last' ? items.length - 1 : 0);
      }
      document.addEventListener('pointerdown', onDocPointer, true);
      window.addEventListener('resize', onWindowChange);
      window.addEventListener('scroll', onScroll, true);
      return true;
    }

    function openSub(item, currentIndex) {
      const menu = config.getMenu(item);
      if (!menu) return false;
      while (panels.length > currentIndex + 1) closePanel(panels.length - 1, false);
      detach(menu);
      panels.push({ menu: menu, trigger: item });
      item.setAttribute('aria-expanded', 'true');
      item.setAttribute('data-active', 'true');
      positionMenu(menu, item.getBoundingClientRect(), true);
      bind(menu);
      focusItem(panelItems(menu), 0);
      return true;
    }

    function activate(item, e) {
      const root = panels[0];
      const trigger = root && root.trigger;
      closeAll({ restoreFocus: false });
      if (trigger) Sui.focusEl(trigger);
      item.dispatchEvent(new CustomEvent('sui:command', { bubbles: true, detail: { item: item } }));
      if (config.onCommand) config.onCommand(item, e);
      item.click();
    }

    function nextRoot(dir) {
      const list = config.triggers();
      if (!list.length) return;
      const cur = Math.max(0, list.indexOf(panels[0] && panels[0].trigger));
      const next = list[((cur + dir) % list.length + list.length) % list.length];
      openRoot(next, 'first');
    }

    function handleKey(e, menu) {
      const index = panels.findIndex(function (rec) { return rec.menu === menu; });
      if (index < 0) return;
      const items = panelItems(menu);
      const cur = items.indexOf(document.activeElement);

      switch (e.key) {
        case 'ArrowDown':
          e.preventDefault();
          focusItem(items, cur + 1);
          break;
        case 'ArrowUp':
          e.preventDefault();
          focusItem(items, cur - 1);
          break;
        case 'Home':
          e.preventDefault();
          focusItem(items, 0);
          break;
        case 'End':
          e.preventDefault();
          focusItem(items, items.length - 1);
          break;
        case 'ArrowRight': {
          const item = items[cur];
          if (item && item.getAttribute('aria-haspopup') === 'true') {
            e.preventDefault();
            openSub(item, index);
          } else if (index === 0) {
            e.preventDefault();
            nextRoot(1);
          }
          break;
        }
        case 'ArrowLeft':
          if (index > 0) {
            e.preventDefault();
            const trigger = panels[index].trigger;
            closePanel(index, false);
            if (trigger) Sui.focusEl(trigger);
          } else {
            e.preventDefault();
            nextRoot(-1);
          }
          break;
        case 'Escape':
          e.preventDefault();
          closeAll({ restoreFocus: true });
          break;
        case 'Tab':
          // 关闭菜单，但把 Tab 交还给浏览器继续移动焦点
          closeAll({ restoreFocus: true });
          break;
        case 'Enter':
        case ' ': {
          const item = items[cur];
          if (!item) break;
          e.preventDefault();
          if (item.getAttribute('aria-haspopup') === 'true') openSub(item, index);
          else activate(item, e);
          break;
        }
        default: {
          const ch = (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey && e.key !== ' ') ? e.key : '';
          if (ch) typeaheadFor(menu).feed(ch);
        }
      }
    }

    function onDocPointer(e) {
      for (let i = 0; i < panels.length; i++) {
        if (panels[i].menu.contains(e.target)) return;
        if (panels[i].trigger && panels[i].trigger.contains(e.target)) return;
      }
      closeAll({ restoreFocus: false });
    }

    function onScroll(e) {
      for (let i = 0; i < panels.length; i++) {
        if (panels[i].menu.contains(e.target)) return;
      }
      closeAll({ restoreFocus: false });
    }

    function onWindowChange() {
      closeAll({ restoreFocus: false });
    }

    return ctl;
  }

  /**
   * Sui.menubar(barEl, { onCommand(item, event) })
   */
  Sui.menubar = function (bar, opts) {
    const o = opts || {};
    const triggerSel = o.item || '[data-sui-item], [role="menuitem"]';

    bar.classList.add('sui-menubar');
    bar.setAttribute('role', 'menubar');

    const rv = Sui.roving({
      container: bar,
      item: triggerSel,
      orientation: 'horizontal',
      loop: o.loop !== false
    });

    const ctl = makeController({
      triggers: function () { return rv.getItems(); },
      getMenu: function (trigger) {
        const key = trigger.dataset ? trigger.dataset.menu : null;
        return key ? document.querySelector('[data-sui-menu="' + key + '"]') : null;
      },
      onCommand: o.onCommand
    });

    function onKeydown(e) {
      const trigger = e.target.closest ? e.target.closest(triggerSel) : null;
      if (!trigger || !bar.contains(trigger) || !trigger.dataset.menu) return;
      if (e.key === 'ArrowDown' || e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        ctl.openRoot(trigger, 'first');
      } else if (e.key === 'ArrowUp') {
        e.preventDefault();
        ctl.openRoot(trigger, 'last');
      }
    }

    function onClick(e) {
      const trigger = e.target.closest ? e.target.closest(triggerSel) : null;
      if (!trigger || !bar.contains(trigger) || !trigger.dataset.menu) return;
      e.preventDefault();
      if (ctl.panels.length && ctl.panels[0].trigger === trigger) ctl.closeAll({ restoreFocus: true });
      else ctl.openRoot(trigger, 'first');
    }

    function onMouseOver(e) {
      if (!ctl.panels.length) return;
      const trigger = e.target.closest ? e.target.closest(triggerSel) : null;
      if (!trigger || !trigger.dataset.menu || ctl.panels[0].trigger === trigger) return;
      ctl.openRoot(trigger, 'none');
    }

    const offs = [
      Sui.on(bar, 'keydown', onKeydown),
      Sui.on(bar, 'click', onClick),
      Sui.on(bar, 'mouseover', onMouseOver)
    ];

    return {
      el: bar,
      open: function (index) { ctl.openRoot(rv.getItems()[index || 0], 'first'); },
      close: function () { ctl.closeAll({ restoreFocus: true }); },
      get panels() { return ctl.panels; },
      destroy: function () {
        ctl.destroy();
        offs.forEach(function (off) { off(); });
        rv.destroy();
      }
    };
  };

  /**
   * Sui.menu(triggerEl, { menu: elementOrSelector, onCommand })
   * 按钮下拉菜单 / 右键菜单入口；trigger 内可用 data-menu 指向子菜单项。
   */
  Sui.menu = function (trigger, opts) {
    const o = opts || {};
    const menu = typeof o.menu === 'string' ? document.querySelector(o.menu) : o.menu;
    if (!menu) return { open: function () {}, close: function () {}, destroy: function () {} };

    trigger.setAttribute('aria-haspopup', 'true');
    trigger.setAttribute('aria-expanded', 'false');

    const ctl = makeController({
      triggers: function () { return [trigger]; },
      getMenu: function (el) {
        if (el === trigger) return menu;
        const key = el.dataset && el.dataset.menu;
        return key ? document.querySelector('[data-sui-menu="' + key + '"]') : null;
      },
      onCommand: o.onCommand
    });

    function onKeydown(e) {
      if (e.key === 'ArrowDown') { e.preventDefault(); ctl.openRoot(trigger, 'first'); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); ctl.openRoot(trigger, 'last'); }
    }

    function onClick(e) {
      e.preventDefault();
      if (ctl.panels.length) ctl.closeAll({ restoreFocus: true });
      else ctl.openRoot(trigger, 'first');
    }

    const offs = [Sui.on(trigger, 'keydown', onKeydown), Sui.on(trigger, 'click', onClick)];

    return {
      el: trigger,
      menu: menu,
      open: function () { ctl.openRoot(trigger, 'first'); },
      close: function () { ctl.closeAll({ restoreFocus: true }); },
      destroy: function () {
        ctl.destroy();
        offs.forEach(function (off) { off(); });
        trigger.removeAttribute('aria-expanded');
      }
    };
  };
})(window);

/* ---------- 53-tabs.js ---------- */
/* =========================================================
   53 · Tabs
   结构：
     <div class="sui-tabs" role="tablist">
       <button class="sui-tab" role="tab" id="t1" aria-controls="p1" aria-selected="true">一</button>
     </div>
     <div class="sui-tabpanel" role="tabpanel" id="p1" aria-labelledby="t1">…</div>
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  /**
   * Sui.tabs(tablist, { activation: 'auto'|'manual', orientation, label, onChange })
   */
  Sui.tabs = function (tablist, opts) {
    const o = opts || {};
    return Sui.mount(tablist, 'tabs', function () {
      const tabSel = o.item || '.sui-tab, [role="tab"]';
      const manual = o.activation === 'manual';
      const vertical = o.orientation === 'vertical';

      tablist.classList.add('sui-tabs');
      tablist.setAttribute('role', 'tablist');
      if (vertical) tablist.setAttribute('aria-orientation', 'vertical');
      if (o.label && !tablist.hasAttribute('aria-label')) tablist.setAttribute('aria-label', o.label);

      let current = 0;

      function tabs() { return Array.prototype.slice.call(tablist.querySelectorAll(tabSel)); }

      function panelOf(tab) {
        const id = tab.getAttribute('aria-controls');
        return id ? document.getElementById(id) : null;
      }

      function select(index, focus, notify) {
        const list = tabs();
        if (!list.length) return;
        const n = list.length;
        current = ((index % n) + n) % n;
        list.forEach(function (tab, i) {
          const on = i === current;
          tab.setAttribute('aria-selected', on ? 'true' : 'false');
          tab.tabIndex = on ? 0 : -1;
          const panel = panelOf(tab);
          if (panel) {
            panel.hidden = !on;
            panel.setAttribute('role', 'tabpanel');
            if (!panel.hasAttribute('aria-labelledby') && tab.id) {
              panel.setAttribute('aria-labelledby', tab.id);
            }
          }
        });
        if (focus) Sui.focusEl(list[current]);
        if (notify !== false && o.onChange) o.onChange(current, list[current]);
      }

      function onKeydown(e) {
        const tab = e.target.closest ? e.target.closest(tabSel) : null;
        if (!tab || !tablist.contains(tab)) return;
        const list = tabs();
        const i = list.indexOf(tab);
        if (i < 0) return;
        const n = list.length;
        const prevKey = vertical ? 'ArrowUp' : 'ArrowLeft';
        const nextKey = vertical ? 'ArrowDown' : 'ArrowRight';

        if (e.key === prevKey) {
          e.preventDefault();
          if (manual) Sui.focusEl(list[(i - 1 + n) % n]);
          else select(i - 1, true);
        } else if (e.key === nextKey) {
          e.preventDefault();
          if (manual) Sui.focusEl(list[(i + 1) % n]);
          else select(i + 1, true);
        } else if (e.key === 'Home') {
          e.preventDefault();
          if (manual) Sui.focusEl(list[0]); else select(0, true);
        } else if (e.key === 'End') {
          e.preventDefault();
          if (manual) Sui.focusEl(list[n - 1]); else select(n - 1, true);
        } else if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault();
          select(i, false);
        }
      }

      function onClick(e) {
        const tab = e.target.closest ? e.target.closest(tabSel) : null;
        if (!tab || !tablist.contains(tab)) return;
        const i = tabs().indexOf(tab);
        if (i >= 0) select(i, false);
      }

      const offs = [Sui.on(tablist, 'keydown', onKeydown), Sui.on(tablist, 'click', onClick)];

      const initial = tabs().findIndex(function (t) { return t.getAttribute('aria-selected') === 'true'; });
      select(initial >= 0 ? initial : 0, false, false);

      return {
        el: tablist,
        select: select,
        getIndex: function () { return current; },
        refresh: function () { select(current, false); return tabs(); },
        destroy: function () { offs.forEach(function (off) { off(); }); }
      };
    });
  };
})(window);

/* ---------- 54-tree.js ---------- */
/* =========================================================
   54 · Tree
   结构：
     <ul class="sui-tree" role="tree">
       <li role="treeitem" aria-expanded="true">
         <span class="sui-tree-toggle">▸</span> <span>目录</span>
         <ul role="group">…</ul>
       </li>
     </ul>
   键位：↑↓ 移动 · → 展开/进子级 · ← 折叠/回父级 · Space 勾选或展开 · Enter 激活 · * 展开同级
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  Sui.tree = function (root, opts) {
    const o = opts || {};
    return Sui.mount(root, 'tree', function () {
      const itemSel = o.item || '[role="treeitem"]';

      root.classList.add('sui-tree');
      root.setAttribute('role', 'tree');
      if (o.label && !root.hasAttribute('aria-label')) root.setAttribute('aria-label', o.label);

      function allItems() { return Array.prototype.slice.call(root.querySelectorAll(itemSel)); }

      function collapsedAncestor(li) {
        let p = li.parentElement ? li.parentElement.closest(itemSel) : null;
        while (p) {
          if (p.getAttribute('aria-expanded') === 'false') return true;
          p = p.parentElement ? p.parentElement.closest(itemSel) : null;
        }
        return false;
      }

      function groupOf(li) {
        for (let i = 0; i < li.children.length; i++) {
          if (li.children[i].getAttribute('role') === 'group') return li.children[i];
        }
        return null;
      }

      function setExpanded(li, on) {
        if (!li.hasAttribute('aria-expanded')) return;
        li.setAttribute('aria-expanded', on ? 'true' : 'false');
        const g = groupOf(li);
        if (g) g.hidden = !on;
      }

      function toggle(li) {
        if (!li.hasAttribute('aria-expanded')) return false;
        setExpanded(li, li.getAttribute('aria-expanded') !== 'true');
        rv.refresh();
        return true;
      }

      const rv = Sui.roving({
        container: root,
        item: itemSel,
        orientation: 'vertical',
        loop: o.loop !== false,
        typeahead: o.typeahead !== false,
        filter: function (li) {
          return Sui.enabled(li) && Sui.visible(li) && !collapsedAncestor(li);
        }
      });

      function focusItem(el) {
        if (!el) return;
        const index = rv.getItems().indexOf(el);
        if (index >= 0) rv.focus(index);
        else Sui.focusEl(el);
      }

      function onKeydown(e) {
        const li = e.target.closest ? e.target.closest(itemSel) : null;
        if (!li || !root.contains(li)) return;

        const hasChildren = li.hasAttribute('aria-expanded');
        const expanded = li.getAttribute('aria-expanded') === 'true';

        if (e.key === 'ArrowRight') {
          e.preventDefault();
          if (hasChildren && !expanded) {
            setExpanded(li, true);
            rv.refresh();
          } else {
            const group = groupOf(li);
            const first = group ? group.querySelector(itemSel) : null;
            if (first) { rv.refresh(); focusItem(first); }
          }
        } else if (e.key === 'ArrowLeft') {
          e.preventDefault();
          if (hasChildren && expanded) {
            setExpanded(li, false);
            rv.refresh();
          } else {
            const parent = li.parentElement ? li.parentElement.closest(itemSel) : null;
            if (parent) { rv.refresh(); focusItem(parent); }
          }
        } else if (e.key === '*') {
          e.preventDefault();
          const group = li.parentElement;
          if (group) {
            Array.prototype.forEach.call(group.children, function (child) {
              if (child.getAttribute('role') === 'treeitem') setExpanded(child, true);
            });
          }
          rv.refresh();
        } else if (e.key === ' ') {
          e.preventDefault();
          if (li.hasAttribute('aria-checked')) {
            li.setAttribute('aria-checked', li.getAttribute('aria-checked') === 'true' ? 'false' : 'true');
          } else {
            toggle(li);
          }
        } else if (e.key === 'Enter') {
          e.preventDefault();
          if (o.onActivate) o.onActivate(li, e);
          else li.click();
        }
      }

      function onClick(e) {
        const li = e.target.closest ? e.target.closest(itemSel) : null;
        if (!li || !root.contains(li)) return;
        if (e.target.closest('.sui-tree-toggle')) {
          e.preventDefault();
          toggle(li);
          return;
        }
        if (o.selectable !== false) {
          allItems().forEach(function (el) {
            el.setAttribute('aria-selected', el === li ? 'true' : 'false');
          });
        }
        if (o.onActivate) o.onActivate(li, e);
      }

      // 初始折叠状态与 group.hidden 对齐
      allItems().forEach(function (li) {
        const g = groupOf(li);
        if (g && li.getAttribute('aria-expanded') === 'false') g.hidden = true;
      });

      const offs = [Sui.on(root, 'keydown', onKeydown), Sui.on(root, 'click', onClick)];

      return {
        el: root,
        refresh: function () { return rv.refresh(); },
        expand: function (li) { setExpanded(li, true); rv.refresh(); },
        collapse: function (li) { setExpanded(li, false); rv.refresh(); },
        toggle: toggle,
        focus: focusItem,
        getIndex: rv.getIndex,
        destroy: function () { offs.forEach(function (off) { off(); }); rv.destroy(); }
      };
    });
  };
})(window);

/* ---------- 55-grid.js ---------- */
/* =========================================================
   55 · DataGrid（二维键盘导航）
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  /**
   * Sui.grid(table, { editable, pageSize, onActivate(cell, row, col, ev), onEdit(cell, value, row, col) })
   * 键位：方向键 / Shift+方向键扩选行 / Home End / Ctrl+Home End / PgUp PgDn /
   *       Space 切换行选 / Enter 激活或编辑 / F2 编辑 / Esc 取消 / Tab 逐单元格
   */
  Sui.grid = function (table, opts) {
    const o = opts || {};
    return Sui.mount(table, 'grid', function () {
      table.classList.add('sui-grid');
      table.setAttribute('role', 'grid');
      if (o.label && !table.hasAttribute('aria-label')) table.setAttribute('aria-label', o.label);

      let activeRow = 0;
      let activeCol = 0;
      let anchorRow = 0;
      let editing = null;

      function rows() {
        return Array.prototype.slice.call(table.querySelectorAll('tr')).filter(function (tr) {
          return tr.querySelector('td, th');
        });
      }

      function matrix() {
        return rows().map(function (tr) {
          return Array.prototype.slice.call(tr.children).filter(function (c) {
            return c.tagName === 'TD' || c.tagName === 'TH';
          });
        });
      }

      function paint() {
        const m = matrix();
        for (let r = 0; r < m.length; r++) {
          for (let c = 0; c < m[r].length; c++) {
            const cell = m[r][c];
            const active = r === activeRow && c === activeCol;
            cell.setAttribute('role', cell.tagName === 'TH' ? 'columnheader' : 'gridcell');
            cell.classList.add('sui-gridcell');
            cell.tabIndex = active ? 0 : -1;
            if (active) cell.setAttribute('data-active', 'true');
            else cell.removeAttribute('data-active');
          }
        }
      }

      function focusCell(r, c) {
        const m = matrix();
        if (!m.length) return;
        r = Sui.clamp(r, 0, m.length - 1);
        if (!m[r].length) return;
        c = Sui.clamp(c, 0, m[r].length - 1);
        activeRow = r;
        activeCol = c;
        paint();
        Sui.focusEl(m[r][c]);
      }

      function isDataRow(tr) {
        return !!tr && tr.parentElement && tr.parentElement.tagName === 'TBODY';
      }

      function selectRows(a, b) {
        const m = matrix();
        const from = Math.min(a, b);
        const to = Math.max(a, b);
        for (let r = 0; r < m.length; r++) {
          const tr = m[r][0] && m[r][0].parentElement;
          if (!isDataRow(tr)) continue; // 表头行不参与行选择
          const on = r >= from && r <= to;
          tr.setAttribute('aria-selected', on ? 'true' : 'false');
        }
      }

      function toggleRow(r) {
        const m = matrix();
        const tr = m[r] && m[r][0] && m[r][0].parentElement;
        if (!isDataRow(tr)) return;
        tr.setAttribute('aria-selected', tr.getAttribute('aria-selected') === 'true' ? 'false' : 'true');
      }

      function move(r, c, ev) {
        if (ev && ev.shiftKey) {
          if (anchorRow < 0) anchorRow = activeRow;
        } else {
          anchorRow = r;
        }
        focusCell(r, c);
        if (ev && ev.shiftKey) selectRows(anchorRow, activeRow);
      }

      // ---------------- 编辑 ----------------

      function startEdit(cell) {
        if (editing || !cell) return;
        if (cell.tagName === 'TH') return; // 表头只用于读列名
        if (!o.editable && !cell.hasAttribute('data-sui-editable')) return;
        const oldValue = cell.textContent;
        const input = document.createElement('input');
        input.type = 'text';
        input.value = oldValue;
        input.setAttribute('aria-label', '编辑单元格');
        cell.textContent = '';
        cell.appendChild(input);
        cell.setAttribute('data-editing', 'true');
        editing = { cell: cell, input: input, oldValue: oldValue };
        input.focus();
        input.select();

        input.addEventListener('keydown', function (e) {
          if (e.key === 'Enter') { e.preventDefault(); finishEdit(true); }
          else if (e.key === 'Escape') { e.preventDefault(); cancelEdit(); }
          else if (e.key === 'Tab') { finishEdit(true); }
        });
        input.addEventListener('blur', function () { finishEdit(false); });
      }

      function finishEdit(refocus) {
        if (!editing) return;
        const rec = editing;
        editing = null;
        const value = rec.input.value;
        rec.cell.removeAttribute('data-editing');
        rec.cell.textContent = value;
        if (o.onEdit) o.onEdit(rec.cell, value, activeRow, activeCol);
        if (refocus) Sui.focusEl(rec.cell);
      }

      function cancelEdit() {
        if (!editing) return;
        const rec = editing;
        editing = null;
        rec.cell.removeAttribute('data-editing');
        rec.cell.textContent = rec.oldValue;
        Sui.focusEl(rec.cell);
      }

      // ---------------- 键鼠 ----------------

      function onKeydown(e) {
        if (editing) return; // 编辑框自己处理
        const cell = e.target.closest ? e.target.closest('td, th') : null;
        if (!cell || !table.contains(cell)) return;
        const m = matrix();
        if (!m.length) return;
        const r = activeRow;
        const c = activeCol;
        const rowLen = m[r] ? m[r].length : 0;

        switch (e.key) {
          case 'ArrowUp':
            e.preventDefault();
            move(r - 1, c, e);
            break;
          case 'ArrowDown':
            e.preventDefault();
            move(r + 1, c, e);
            break;
          case 'ArrowLeft':
            e.preventDefault();
            move(r, c - 1, e);
            break;
          case 'ArrowRight':
            e.preventDefault();
            move(r, c + 1, e);
            break;
          case 'Home':
            e.preventDefault();
            if (e.ctrlKey || e.metaKey) move(0, 0, e);
            else move(r, 0, e);
            break;
          case 'End':
            e.preventDefault();
            if (e.ctrlKey || e.metaKey) move(m.length - 1, m[m.length - 1].length - 1, e);
            else move(r, rowLen - 1, e);
            break;
          case 'PageUp':
            e.preventDefault();
            move(r - (o.pageSize || 10), c, e);
            break;
          case 'PageDown':
            e.preventDefault();
            move(r + (o.pageSize || 10), c, e);
            break;
          case ' ':
            e.preventDefault();
            toggleRow(r);
            break;
          case 'Enter':
          case 'F2':
            e.preventDefault();
            if (cell.tagName !== 'TH' && (o.editable || cell.hasAttribute('data-sui-editable'))) startEdit(cell);
            else if (o.onActivate) o.onActivate(cell, r, c, e);
            break;
          case 'Escape':
            break;
          case 'Tab': {
            const flat = [];
            for (let i = 0; i < m.length; i++) {
              for (let k = 0; k < m[i].length; k++) flat.push([i, k]);
            }
            const pos = flat.findIndex(function (p) { return p[0] === r && p[1] === c; });
            const next = pos + (e.shiftKey ? -1 : 1);
            if (next < 0 || next >= flat.length) return; // 让 Tab 正常离开表格
            e.preventDefault();
            move(flat[next][0], flat[next][1]);
            break;
          }
          default:
            break;
        }
      }

      function cellCoords(cell) {
        const m = matrix();
        for (let r = 0; r < m.length; r++) {
          const c = m[r].indexOf(cell);
          if (c >= 0) return { r: r, c: c };
        }
        return null;
      }

      function onClick(e) {
        const cell = e.target.closest ? e.target.closest('td, th') : null;
        if (!cell || !table.contains(cell)) return;
        const pos = cellCoords(cell);
        if (!pos) return;
        activeRow = pos.r;
        activeCol = pos.c;
        anchorRow = pos.r;
        paint();
        Sui.focusEl(cell);
      }

      function onDblClick(e) {
        const cell = e.target.closest ? e.target.closest('td, th') : null;
        if (!cell) return;
        startEdit(cell);
      }

      const offs = [
        Sui.on(table, 'keydown', onKeydown),
        Sui.on(table, 'click', onClick),
        Sui.on(table, 'dblclick', onDblClick)
      ];

      // 初始活动单元格
      const initial = table.querySelector('[data-active="true"], [tabindex="0"]');
      if (initial) {
        const pos = cellCoords(initial);
        if (pos) { activeRow = pos.r; activeCol = pos.c; }
      }
      anchorRow = activeRow;
      paint();

      return {
        el: table,
        focusCell: focusCell,
        getActive: function () { return { row: activeRow, col: activeCol }; },
        refresh: function () { paint(); },
        edit: function () { startEdit(matrix()[activeRow] && matrix()[activeRow][activeCol]); },
        destroy: function () {
          if (editing) finishEdit(false);
          offs.forEach(function (off) { off(); });
        }
      };
    });
  };
})(window);

/* ---------- 56-dialog.js ---------- */
/* =========================================================
   56 · Dialog（模态 / 非模态，焦点陷阱 + Esc + 默认按钮）
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  function buildBody(content) {
    const body = Sui.h('div', { class: 'sui-dialog-body' });
    if (content == null) return body;
    if (typeof content === 'string') body.textContent = content;
    else if (content.nodeType) body.appendChild(content);
    else if (typeof content === 'function') {
      const result = content(body);
      if (result && result.nodeType) body.appendChild(result);
    }
    return body;
  }

  /**
   * Sui.dialog(opts)  或  Sui.dialog(rootEl, opts)
   * opts: { title, content, buttons:[{text, kind, value, autofocus, onClick}],
   *         modal, initial, onOpen, onClose, onEscape, open }
   */
  Sui.dialog = function (a, b) {
    let root = null;
    let o;
    if (a && a.nodeType === 1) { root = a; o = b || {}; }
    else o = a || {};

    const created = !root;
    if (!root) {
      root = Sui.h('div', { class: 'sui-dialog', role: 'dialog', 'aria-modal': 'true' });
      const titleId = Sui.uid('sui-dialog-title');
      if (o.title) {
        root.appendChild(Sui.h('div', { class: 'sui-dialog-header' },
          Sui.h('span', { id: titleId, text: o.title }),
          Sui.h('button', {
            type: 'button',
            class: 'sui-btn sui-btn--ghost sui-btn--icon sui-dialog-close',
            'aria-label': '关闭',
            text: '✕'
          })
        ));
        root.setAttribute('aria-labelledby', titleId);
      }
      root.appendChild(buildBody(o.content));
      if (o.buttons && o.buttons.length) {
        const footer = Sui.h('div', { class: 'sui-dialog-footer' });
        for (let i = 0; i < o.buttons.length; i++) {
          const spec = o.buttons[i];
          const btn = Sui.h('button', {
            type: 'button',
            class: 'sui-btn' + (spec.kind === 'primary' ? ' sui-btn--primary' : ''),
            text: spec.text,
            'data-autofocus': spec.autofocus || i === 0 ? '' : false,
            onclick: function () {
              if (spec.onClick) spec.onClick();
              api.close(spec.value != null ? spec.value : spec.text);
            }
          });
          footer.appendChild(btn);
        }
        root.appendChild(footer);
      }
      const closeBtn = root.querySelector('.sui-dialog-close');
      if (closeBtn) {
        closeBtn.addEventListener('click', function () { api.close('close'); });
      }
    }

    const backdrop = Sui.h('div', { class: 'sui-backdrop' });
    let placeholder = null;
    let trap = null;
    let layer = null;
    let offEnter = null;
    let isOpen = false;

    function ensurePlaceholder() {
      if (root.__suiDialogPlaceholder) {
        placeholder = root.__suiDialogPlaceholder;
        return;
      }
      placeholder = document.createComment('sui-dialog-anchor');
      if (root.parentNode) root.parentNode.insertBefore(placeholder, root);
      else document.body.appendChild(placeholder);
      root.__suiDialogPlaceholder = placeholder;
    }

    function mountBackdrop() {
      ensurePlaceholder();
      if (backdrop.parentNode) backdrop.parentNode.removeChild(backdrop);
      if (root.parentNode !== backdrop) backdrop.appendChild(root);
      document.body.appendChild(backdrop);
    }

    function unmountBackdrop() {
      if (root.parentNode === backdrop) {
        if (placeholder && placeholder.parentNode) placeholder.parentNode.insertBefore(root, placeholder);
        else document.body.appendChild(root);
      }
      if (backdrop.parentNode) backdrop.parentNode.removeChild(backdrop);
      if (placeholder && placeholder.parentNode) placeholder.parentNode.removeChild(placeholder);
      root.__suiDialogPlaceholder = null;
      placeholder = null;
      root.hidden = true;
    }

    function onDefaultEnter(e) {
      if (e.key !== 'Enter' || e.shiftKey) return;
      if (Sui.isTyping(e.target) || e.target.tagName === 'TEXTAREA') return;
      if (e.target.tagName === 'BUTTON') return;
      const primary = root.querySelector('.sui-btn--primary, [data-sui-default]');
      if (primary) {
        e.preventDefault();
        primary.click();
      }
    }

    const api = {
      el: root,
      body: root.querySelector('.sui-dialog-body'),
      footer: root.querySelector('.sui-dialog-footer'),
      isOpen: function () { return isOpen; },

      setTitle: function (text) {
        const h = root.querySelector('.sui-dialog-header span');
        if (h) h.textContent = text;
      },

      open: function () {
        if (isOpen) return;
        isOpen = true;
        if (o.modal !== false) mountBackdrop();
        root.hidden = false;
        trap = Sui.focus.trap(root, {
          initial: o.initial,
          onEscape: function (e) {
            if (o.onEscape && o.onEscape(e) === false) return;
            api.close('escape');
          }
        });
        if (o.modal !== false) layer = Sui.keys.layer({ absorb: true });
        offEnter = Sui.on(root, 'keydown', onDefaultEnter);
        trap.focusInitial();
        if (o.onOpen) o.onOpen(api);
        return api;
      },

      close: function (value) {
        if (!isOpen) return api;
        isOpen = false;
        if (offEnter) { offEnter(); offEnter = null; }
        if (trap) { trap.destroy(); trap = null; }
        if (layer) { layer.dispose(); layer = null; }
        if (o.modal !== false) unmountBackdrop();
        else root.hidden = true;
        if (o.onClose) o.onClose(value, api);
        return api;
      },

      destroy: function () {
        api.close();
        if (created && root.parentNode) root.parentNode.removeChild(root);
        if (backdrop.parentNode) backdrop.parentNode.removeChild(backdrop);
      }
    };

    if (o.open) api.open();
    return api;
  };
})(window);

/* ---------- 57-combobox.js ---------- */
/* =========================================================
   57 · Combobox（输入过滤 + 方向键高亮 + Enter 选中 + Esc 关闭）
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  /**
   * Sui.combobox(input, { list, item, label, onSelect(value, option), filter })
   * list 可以是元素或选择器；也支持 input[aria-controls] 指向已有 listbox。
   */
  Sui.combobox = function (input, opts) {
    const o = opts || {};
    return Sui.mount(input, 'combobox', function () {
      const list = typeof o.list === 'string'
        ? document.querySelector(o.list)
        : o.list || document.getElementById(input.getAttribute('aria-controls'));
      if (!list) return { el: input, destroy: function () {} };

      const itemSel = o.item || '.sui-option, [role="option"]';

      input.classList.add('sui-input');
      input.setAttribute('role', 'combobox');
      input.setAttribute('autocomplete', 'off');
      input.setAttribute('aria-autocomplete', 'list');
      input.setAttribute('aria-expanded', 'false');
      if (!list.id) list.id = Sui.uid('sui-list');
      input.setAttribute('aria-controls', list.id);

      list.classList.add('sui-listbox');
      list.setAttribute('role', 'listbox');
      if (o.label) list.setAttribute('aria-label', o.label);
      list.hidden = true;

      let activeIndex = -1;

      function allOptions() {
        return Array.prototype.slice.call(list.querySelectorAll(itemSel));
      }

      function visibleOptions() {
        return allOptions().filter(function (el) {
          return !el.hidden && Sui.enabled(el);
        });
      }

      function textOf(el) {
        return (el.dataset && el.dataset.label != null ? el.dataset.label : el.textContent || '').trim();
      }

      function filter() {
        const q = (o.filter ? '' : input.value).trim().toLowerCase();
        let any = false;
        allOptions().forEach(function (el) {
          let keep;
          if (o.filter) {
            keep = o.filter(el, input.value);
          } else {
            keep = !q || textOf(el).toLowerCase().indexOf(q) >= 0;
          }
          el.hidden = !keep;
          if (keep) any = true;
        });
        return any;
      }

      function setActive(index) {
        const items = visibleOptions();
        if (!items.length) {
          activeIndex = -1;
          input.removeAttribute('aria-activedescendant');
          return;
        }
        const n = items.length;
        activeIndex = ((index % n) + n) % n;
        items.forEach(function (el, k) {
          if (!el.id) el.id = Sui.uid('sui-opt');
          if (k === activeIndex) el.setAttribute('data-active', 'true');
          else el.removeAttribute('data-active');
        });
        input.setAttribute('aria-activedescendant', items[activeIndex].id);
        Sui.scrollInto(items[activeIndex], list);
      }

      function open() {
        const any = filter();
        if (!any) { close(); return; }
        list.hidden = false;
        input.setAttribute('aria-expanded', 'true');
        setActive(0);
      }

      function close() {
        list.hidden = true;
        input.setAttribute('aria-expanded', 'false');
        input.removeAttribute('aria-activedescendant');
        activeIndex = -1;
        allOptions().forEach(function (el) { el.removeAttribute('data-active'); });
      }

      function choose(el) {
        if (!el) return;
        const value = el.dataset && el.dataset.value != null ? el.dataset.value : textOf(el);
        input.value = textOf(el);
        close();
        if (o.onSelect) o.onSelect(value, el);
        input.dispatchEvent(new Event('change', { bubbles: true }));
        input.dispatchEvent(new CustomEvent('sui:select', { bubbles: true, detail: { value: value, option: el } }));
      }

      function onKeydown(e) {
        const expanded = !list.hidden;
        const items = visibleOptions();

        switch (e.key) {
          case 'ArrowDown':
            e.preventDefault();
            if (!expanded) open();
            else setActive(activeIndex + 1);
            break;
          case 'ArrowUp':
            e.preventDefault();
            if (!expanded) open();
            else setActive(activeIndex - 1);
            break;
          case 'Home':
            if (expanded) { e.preventDefault(); setActive(0); }
            break;
          case 'End':
            if (expanded) { e.preventDefault(); setActive(items.length - 1); }
            break;
          case 'PageDown':
            if (expanded) { e.preventDefault(); setActive(activeIndex + 6); }
            break;
          case 'PageUp':
            if (expanded) { e.preventDefault(); setActive(activeIndex - 6); }
            break;
          case 'Enter':
            if (expanded) {
              e.preventDefault();
              choose(items[activeIndex >= 0 ? activeIndex : 0]);
            }
            break;
          case 'Escape':
            if (expanded) { e.preventDefault(); close(); }
            break;
          case 'Tab':
            if (expanded && activeIndex >= 0 && items[activeIndex]) choose(items[activeIndex]);
            else close();
            break;
          default:
            break; // Space 等字符正常输入
        }
      }

      function onInput() { open(); }

      function onListPointer(e) {
        const el = e.target.closest ? e.target.closest(itemSel) : null;
        if (!el) return;
        e.preventDefault(); // 保持输入框焦点
        choose(el);
      }

      function onBlur() {
        setTimeout(function () {
          if (document.activeElement !== input && !list.contains(document.activeElement)) close();
        }, 0);
      }

      const offs = [
        Sui.on(input, 'keydown', onKeydown),
        Sui.on(input, 'input', onInput),
        Sui.on(input, 'blur', onBlur),
        Sui.on(list, 'mousedown', onListPointer)
      ];

      return {
        el: input,
        open: open,
        close: close,
        choose: choose,
        refresh: function () { if (!list.hidden) open(); },
        getActive: function () { return visibleOptions()[activeIndex] || null; },
        destroy: function () {
          offs.forEach(function (off) { off(); });
          close();
        }
      };
    });
  };
})(window);

/* ---------- 58-controls.js ---------- */
/* =========================================================
   58 · Checkbox / Switch / RadioGroup / Slider
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  function toggleFactory(role, baseClass) {
    return function (el, opts) {
      const o = opts || {};
      return Sui.mount(el, role, function () {
        el.classList.add(baseClass);
        el.setAttribute('role', role);
        if (!el.hasAttribute('tabindex')) el.tabIndex = 0;
        if (!el.hasAttribute('aria-checked')) el.setAttribute('aria-checked', 'false');

        function set(on, notify) {
          el.setAttribute('aria-checked', on ? 'true' : 'false');
          if (notify !== false && o.onChange) o.onChange(on, el);
        }

        function toggle() {
          if (!Sui.enabled(el)) return;
          set(el.getAttribute('aria-checked') !== 'true');
        }

        function onKeydown(e) {
          if (e.key !== ' ' && e.key !== 'Enter') return;
          e.preventDefault();
          toggle();
        }

        function onClick() { toggle(); }

        const offs = [Sui.on(el, 'keydown', onKeydown), Sui.on(el, 'click', onClick)];

        return {
          el: el,
          set: set,
          toggle: toggle,
          getChecked: function () { return el.getAttribute('aria-checked') === 'true'; },
          destroy: function () { offs.forEach(function (off) { off(); }); }
        };
      });
    };
  }

  Sui.checkbox = toggleFactory('checkbox', 'sui-check');
  Sui.switch = toggleFactory('switch', 'sui-switch');

  /**
   * Sui.radiogroup(root, { orientation, onChange(radio, index) })
   * 方向键移动并选中，整组一个 Tab 停靠点。
   */
  Sui.radiogroup = function (root, opts) {
    const o = opts || {};
    return Sui.mount(root, 'radiogroup', function () {
      const itemSel = o.item || '.sui-radio, [role="radio"]';
      const vertical = o.orientation !== 'horizontal';

      root.setAttribute('role', 'radiogroup');
      if (o.label && !root.hasAttribute('aria-label')) root.setAttribute('aria-label', o.label);

      function radios() { return Array.prototype.slice.call(root.querySelectorAll(itemSel)); }

      function select(index, focus, notify) {
        const list = radios();
        if (!list.length) return;
        const n = list.length;
        const i = ((index % n) + n) % n;
        list.forEach(function (el, k) {
          el.setAttribute('role', 'radio');
          if (!el.classList.contains('sui-radio')) el.classList.add('sui-radio');
          el.setAttribute('aria-checked', k === i ? 'true' : 'false');
          el.tabIndex = k === i ? 0 : -1;
        });
        if (focus) Sui.focusEl(list[i]);
        if (notify !== false && o.onChange) o.onChange(list[i], i);
      }

      function current() {
        return Math.max(0, radios().findIndex(function (el) {
          return el.getAttribute('aria-checked') === 'true';
        }));
      }

      function onKeydown(e) {
        const el = e.target.closest ? e.target.closest(itemSel) : null;
        if (!el || !root.contains(el)) return;
        const i = radios().indexOf(el);
        if (i < 0) return;
        const prevKey = vertical ? 'ArrowUp' : 'ArrowLeft';
        const nextKey = vertical ? 'ArrowDown' : 'ArrowRight';

        if (e.key === prevKey || e.key === (vertical ? 'ArrowLeft' : 'ArrowUp')) {
          e.preventDefault();
          select(i - 1, true);
        } else if (e.key === nextKey || e.key === (vertical ? 'ArrowRight' : 'ArrowDown')) {
          e.preventDefault();
          select(i + 1, true);
        } else if (e.key === ' ' || e.key === 'Enter') {
          e.preventDefault();
          select(i, true);
        }
      }

      function onClick(e) {
        const el = e.target.closest ? e.target.closest(itemSel) : null;
        if (!el || !root.contains(el)) return;
        select(radios().indexOf(el), false);
      }

      const offs = [Sui.on(root, 'keydown', onKeydown), Sui.on(root, 'click', onClick)];
      select(current(), false, false);

      return {
        el: root,
        select: select,
        getIndex: current,
        destroy: function () { offs.forEach(function (off) { off(); }); }
      };
    });
  };

  /**
   * Sui.slider(el, { min, max, value, step, page, format, onChange })
   * 鼠标点击/拖动 + 键盘（←→↑↓ / PgUp PgDn / Home End / Shift 大步）
   */
  Sui.slider = function (el, opts) {
    const o = Object.assign({ min: 0, max: 100, value: 50, step: 1, page: 10 }, opts || {});
    return Sui.mount(el, 'slider', function () {
      el.classList.add('sui-slider');
      el.setAttribute('role', 'slider');
      el.setAttribute('aria-valuemin', String(o.min));
      el.setAttribute('aria-valuemax', String(o.max));
      if (!el.hasAttribute('tabindex')) el.tabIndex = 0;

      let track = el.querySelector('.sui-slider-track');
      if (!track) track = Sui.h('div', { class: 'sui-slider-track' });
      if (!track.parentNode) el.appendChild(track);
      let fill = track.querySelector('.sui-slider-fill');
      if (!fill) {
        fill = Sui.h('div', { class: 'sui-slider-fill' });
        track.appendChild(fill);
      }
      let thumb = el.querySelector('.sui-slider-thumb');
      if (!thumb) {
        thumb = Sui.h('div', { class: 'sui-slider-thumb' });
        el.appendChild(thumb);
      }

      let value = Sui.clamp(o.value != null ? o.value : o.min, o.min, o.max);

      function snap(v) {
        const step = o.step || 1;
        return Math.round((v - o.min) / step) * step + o.min;
      }

      function setValue(v, notify, ev) {
        const next = Sui.clamp(snap(v), o.min, o.max);
        value = next;
        const pct = o.max === o.min ? 0 : ((next - o.min) / (o.max - o.min)) * 100;
        fill.style.width = pct + '%';
        thumb.style.left = pct + '%';
        el.setAttribute('aria-valuenow', String(next));
        el.setAttribute('aria-valuetext', o.format ? o.format(next) : String(next));
        if (notify !== false && o.onChange) o.onChange(next, ev);
      }

      function onKeydown(e) {
        const big = e.shiftKey ? 10 : 1;
        let next = value;
        switch (e.key) {
          case 'ArrowRight':
          case 'ArrowUp':
            next += o.step * big;
            break;
          case 'ArrowLeft':
          case 'ArrowDown':
            next -= o.step * big;
            break;
          case 'PageUp':
            next += o.step * (o.page || 10);
            break;
          case 'PageDown':
            next -= o.step * (o.page || 10);
            break;
          case 'Home':
            next = o.min;
            break;
          case 'End':
            next = o.max;
            break;
          default:
            return;
        }
        e.preventDefault();
        setValue(next, true, e);
      }

      function valueFromPointer(clientX) {
        const rect = track.getBoundingClientRect();
        if (!rect.width) return value;
        const pct = Sui.clamp((clientX - rect.left) / rect.width, 0, 1);
        return o.min + pct * (o.max - o.min);
      }

      function onPointerDown(e) {
        if (el.getAttribute('aria-disabled') === 'true') return;
        e.preventDefault();
        Sui.focusEl(el);
        el.setAttribute('data-dragging', 'true');
        setValue(valueFromPointer(e.clientX), true, e);
        if (el.setPointerCapture) {
          try { el.setPointerCapture(e.pointerId); } catch (_) { /* noop */ }
        }
      }

      function onPointerMove(e) {
        if (el.getAttribute('data-dragging') !== 'true') return;
        setValue(valueFromPointer(e.clientX), true, e);
      }

      function onPointerUp() {
        el.removeAttribute('data-dragging');
      }

      const offs = [
        Sui.on(el, 'keydown', onKeydown),
        Sui.on(el, 'pointerdown', onPointerDown),
        Sui.on(el, 'pointermove', onPointerMove),
        Sui.on(el, 'pointerup', onPointerUp),
        Sui.on(el, 'pointercancel', onPointerUp)
      ];

      setValue(value, false);

      return {
        el: el,
        setValue: function (v, notify) { setValue(v, notify !== false); },
        getValue: function () { return value; },
        destroy: function () { offs.forEach(function (off) { off(); }); }
      };
    });
  };
})(window);

/* ---------- 59-extra.js ---------- */
/* =========================================================
   59 · Accordion / Splitter / Command Palette
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  // ---------------- Accordion ----------------

  /**
   * Sui.accordion(root, { single, onChange(headerEl) })
   * 结构：.sui-accordion > .sui-acc-item > (button.sui-acc-header[aria-controls] + .sui-acc-panel[id])
   */
  Sui.accordion = function (root, opts) {
    const o = opts || {};
    return Sui.mount(root, 'accordion', function () {
      const headerSel = o.item || '.sui-acc-header';

      root.classList.add('sui-accordion');

      function headers() { return Array.prototype.slice.call(root.querySelectorAll(headerSel)); }

      function panelOf(header) {
        const id = header.getAttribute('aria-controls');
        return id ? document.getElementById(id) : null;
      }

      function setExpanded(header, on) {
        header.setAttribute('aria-expanded', on ? 'true' : 'false');
        const panel = panelOf(header);
        if (panel) panel.hidden = !on;
      }

      function toggle(header) {
        const expanded = header.getAttribute('aria-expanded') === 'true';
        if (o.single && !expanded) {
          headers().forEach(function (h) {
            if (h !== header) setExpanded(h, false);
          });
        }
        setExpanded(header, !expanded);
        if (!expanded && o.onChange) o.onChange(header);
      }

      const rv = Sui.roving({
        container: root,
        item: headerSel,
        orientation: 'vertical',
        loop: o.loop !== false
      });

      function onClick(e) {
        const header = e.target.closest ? e.target.closest(headerSel) : null;
        if (!header || !root.contains(header)) return;
        toggle(header);
      }

      // 显式处理 Space/Enter：不依赖原生 button 的 click 时序，合成键盘事件也能工作
      function onKeydown(e) {
        if (e.key !== ' ' && e.key !== 'Enter') return;
        const header = e.target.closest ? e.target.closest(headerSel) : null;
        if (!header || !root.contains(header)) return;
        e.preventDefault();
        toggle(header);
      }

      const offs = [Sui.on(root, 'click', onClick), Sui.on(root, 'keydown', onKeydown)];

      // 同步初始状态
      headers().forEach(function (h) {
        if (!h.hasAttribute('aria-expanded')) h.setAttribute('aria-expanded', 'false');
        const panel = panelOf(h);
        if (panel) panel.hidden = h.getAttribute('aria-expanded') !== 'true';
      });

      return {
        el: root,
        refresh: rv.refresh,
        toggle: toggle,
        destroy: function () { offs.forEach(function (off) { off(); }); rv.destroy(); }
      };
    });
  };

  // ---------------- Splitter ----------------

  /**
   * Sui.splitter(el, { orientation:'vertical'|'horizontal', pane, min, max, value, step, onChange })
   * vertical = 竖直分隔条（左右调整）；horizontal = 横向分隔条（上下调整）。
   */
  Sui.splitter = function (el, opts) {
    const o = Object.assign({ orientation: 'vertical', min: 120, max: 0, value: 240, step: 12, shiftStep: 4 }, opts || {});
    return Sui.mount(el, 'splitter', function () {
      const pane = typeof o.pane === 'string' ? document.querySelector(o.pane) : o.pane;
      if (!pane) return { destroy: function () {} };

      const horizontal = o.orientation === 'horizontal';
      let size = o.value;
      let drag = null;

      el.classList.add('sui-splitter');
      el.setAttribute('role', 'separator');
      el.setAttribute('aria-orientation', o.orientation);
      el.tabIndex = 0;

      function limits() {
        const parent = el.parentElement;
        const total = horizontal ? parent.clientHeight : parent.clientWidth;
        const min = o.min;
        const max = o.max > 0
          ? o.max
          : Math.max(min, total - min - (horizontal ? el.offsetHeight : el.offsetWidth));
        return { min: min, max: max };
      }

      function apply(next, notify, ev) {
        const lim = limits();
        size = Sui.clamp(next, lim.min, lim.max);
        if (horizontal) pane.style.height = size + 'px';
        else pane.style.width = size + 'px';
        el.setAttribute('aria-valuemin', String(Math.round(lim.min)));
        el.setAttribute('aria-valuemax', String(Math.round(lim.max)));
        el.setAttribute('aria-valuenow', String(Math.round(size)));
        if (notify !== false && o.onChange) o.onChange(size, ev);
      }

      function onKeydown(e) {
        const step = o.step * (e.shiftKey ? o.shiftStep : 1);
        let next = size;
        switch (e.key) {
          case 'ArrowLeft':
            if (horizontal) return;
            next -= step;
            break;
          case 'ArrowRight':
            if (horizontal) return;
            next += step;
            break;
          case 'ArrowUp':
            if (!horizontal) return;
            next -= step;
            break;
          case 'ArrowDown':
            if (!horizontal) return;
            next += step;
            break;
          case 'Home':
            next = limits().min;
            break;
          case 'End':
            next = limits().max;
            break;
          default:
            return;
        }
        e.preventDefault();
        apply(next, true, e);
      }

      function onPointerDown(e) {
        e.preventDefault();
        drag = {
          start: horizontal ? e.clientY : e.clientX,
          size: size
        };
        el.setAttribute('data-dragging', 'true');
        if (el.setPointerCapture) {
          try { el.setPointerCapture(e.pointerId); } catch (_) { /* noop */ }
        }
      }

      function onPointerMove(e) {
        if (!drag) return;
        const pos = horizontal ? e.clientY : e.clientX;
        apply(drag.size + (pos - drag.start), true, e);
      }

      function onPointerUp() {
        drag = null;
        el.removeAttribute('data-dragging');
      }

      const offs = [
        Sui.on(el, 'keydown', onKeydown),
        Sui.on(el, 'pointerdown', onPointerDown),
        Sui.on(el, 'pointermove', onPointerMove),
        Sui.on(el, 'pointerup', onPointerUp),
        Sui.on(el, 'pointercancel', onPointerUp)
      ];

      apply(size, false);

      return {
        el: el,
        getSize: function () { return size; },
        setSize: function (v) { apply(v, true); },
        reset: function () { apply(o.value, true); },
        destroy: function () { offs.forEach(function (off) { off(); }); }
      };
    });
  };

  // ---------------- Command Palette ----------------

  /**
   * Sui.palette({ hotkey:'ctrl+k', items, placeholder, label, onRun(item), filter(item, q) })
   * items: [{ id, label, hint, icon, keywords, run() }]
   */
  Sui.palette = function (opts) {
    const o = opts || {};
    const listId = Sui.uid('sui-palette-list');

    const input = Sui.h('input', {
      class: 'sui-palette-input',
      type: 'text',
      role: 'combobox',
      'aria-expanded': 'false',
      'aria-controls': listId,
      'aria-autocomplete': 'list',
      placeholder: o.placeholder || '输入命令…',
      spellcheck: 'false',
      autocomplete: 'off'
    });

    const list = Sui.h('ul', { id: listId, class: 'sui-palette-list', role: 'listbox' });

    const foot = Sui.h('div', { class: 'sui-palette-foot' },
      Sui.h('span', null, Sui.h('kbd', { text: '↑↓' }), ' 选择'),
      Sui.h('span', null, Sui.h('kbd', { text: 'Enter' }), ' 执行'),
      Sui.h('span', null, Sui.h('kbd', { text: 'Esc' }), ' 关闭')
    );

    const panel = Sui.h('div', {
      class: 'sui-palette',
      role: 'dialog',
      'aria-modal': 'true',
      'aria-label': o.label || '命令面板'
    }, input, list, foot);

    const backdrop = Sui.h('div', { class: 'sui-backdrop sui-backdrop--palette', hidden: true }, panel);

    let visible = [];
    let active = 0;
    let isOpen = false;
    let trap = null;
    let layer = null;

    function allItems() {
      return typeof o.items === 'function' ? o.items() : (o.items || []);
    }

    function matches(item, q) {
      if (!q) return true;
      if (o.filter) return !!o.filter(item, q);
      const hay = [item.label, item.hint, item.keywords].filter(Boolean).join(' ').toLowerCase();
      return hay.indexOf(q) >= 0;
    }

    function syncActive() {
      const nodes = Array.prototype.slice.call(list.querySelectorAll('[role="option"]'));
      if (!nodes.length) {
        active = -1;
        input.removeAttribute('aria-activedescendant');
        return;
      }
      active = Sui.clamp(active, 0, nodes.length - 1);
      nodes.forEach(function (el, i) {
        const on = i === active;
        el.setAttribute('aria-selected', on ? 'true' : 'false');
        if (on) el.setAttribute('data-active', 'true');
        else el.removeAttribute('data-active');
      });
      input.setAttribute('aria-activedescendant', nodes[active].id);
      Sui.scrollInto(nodes[active], list);
    }

    function render() {
      const q = input.value.trim().toLowerCase();
      visible = allItems().filter(function (item) { return matches(item, q); });
      Sui.empty(list);
      if (!visible.length) {
        list.appendChild(Sui.h('li', { class: 'sui-palette-empty', text: o.emptyText || '没有匹配项' }));
      } else {
        visible.forEach(function (item, i) {
          list.appendChild(Sui.h('li', {
            class: 'sui-option',
            role: 'option',
            id: listId + '-' + i,
            'data-index': String(i),
            onclick: function () { run(i); }
          },
            item.icon ? Sui.h('span', { 'aria-hidden': 'true', text: item.icon }) : null,
            Sui.h('span', { text: item.label }),
            item.hint ? Sui.h('span', { class: 'sui-option-hint', text: item.hint }) : null
          ));
        });
      }
      input.setAttribute('aria-expanded', 'true');
      syncActive();
    }

    function move(delta) {
      if (!visible.length) return;
      active = ((active + delta) % visible.length + visible.length) % visible.length;
      syncActive();
    }

    function run(index) {
      const item = visible[index];
      if (!item) return;
      close();
      if (item.run) item.run(item);
      if (o.onRun) o.onRun(item);
    }

    function open() {
      if (isOpen) return;
      isOpen = true;
      input.value = '';
      active = 0;
      backdrop.hidden = false;
      document.body.appendChild(backdrop);
      render();
      trap = Sui.focus.trap(panel, { initial: input, onEscape: function () { close(); } });
      layer = Sui.keys.layer({ absorb: true });
      trap.focusInitial();
    }

    function close() {
      if (!isOpen) return;
      isOpen = false;
      if (trap) { trap.destroy(); trap = null; }
      if (layer) { layer.dispose(); layer = null; }
      backdrop.hidden = true;
      if (backdrop.parentNode) backdrop.parentNode.removeChild(backdrop);
      if (o.onClose) o.onClose();
    }

    function onKeydown(e) {
      switch (e.key) {
        case 'ArrowDown':
          e.preventDefault();
          move(1);
          break;
        case 'ArrowUp':
          e.preventDefault();
          move(-1);
          break;
        case 'Home':
          e.preventDefault();
          active = 0;
          syncActive();
          break;
        case 'End':
          e.preventDefault();
          active = visible.length - 1;
          syncActive();
          break;
        case 'PageDown':
          e.preventDefault();
          move(6);
          break;
        case 'PageUp':
          e.preventDefault();
          move(-6);
          break;
        case 'Enter':
          e.preventDefault();
          run(active);
          break;
        case 'Escape':
          e.preventDefault();
          close();
          break;
        case 'Tab':
          close();
          break;
        default:
          break; // Space 等正常输入
      }
    }

    const offs = [
      Sui.on(input, 'keydown', onKeydown),
      Sui.on(input, 'input', function () { active = 0; render(); })
    ];

    let hotkeyLayer = null;
    if (o.hotkey !== false) {
      const map = {};
      map[o.hotkey || 'ctrl+k'] = function (e) {
        e.preventDefault();
        if (isOpen) close(); else open();
      };
      hotkeyLayer = Sui.keys.layer({ map: map });
    }

    return {
      open: open,
      close: close,
      toggle: function () { if (isOpen) close(); else open(); },
      isOpen: function () { return isOpen; },
      el: panel,
      destroy: function () {
        close();
        offs.forEach(function (off) { off(); });
        if (hotkeyLayer) hotkeyLayer.dispose();
        if (backdrop.parentNode) backdrop.parentNode.removeChild(backdrop);
      }
    };
  };
})(window);

/* ---------- 60-group.js ---------- */
/* =========================================================
   60 · ControlGroup（垂直控件组）
   职责：
     1. 把条目按 DOM 顺序上下依次排布（flex column + gap）
     2. ↑↓ 在条目间移动焦点；selectable（默认开）时同步“选中”
     3. Tab / Shift+Tab 整组进出，组内只保留一个停靠点
   结构：
     <div class="sui-group" aria-label="…">
       <button data-sui-item>…</button>
       <div class="sui-check" data-sui-item>…</div>
     </div>
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  /**
   * Sui.group(root, {
   *   item, label, role, multi, selectable, loop, typeahead, page,
   *   onChange(indices, elements), onMove(index, prev, event)
   * })
   *
   * - selectable（默认 true）：↑↓ 换焦点时把新条目设为选中
   * - multi：Shift+↑↓ 范围选择，Ctrl/Cmd+↑↓ 只移焦点不改选择，Ctrl+Space 切换
   * - role='listbox' 时自动给条目补 role="option" 与 aria-selected
   */
  Sui.group = function (root, opts) {
    const o = opts || {};
    return Sui.mount(root, 'group', function () {
      const itemSel = o.item || '[data-sui-item]';
      const selectable = o.selectable !== false;
      const multi = !!o.multi;

      root.classList.add('sui-group');
      if (!root.hasAttribute('role')) root.setAttribute('role', o.role || 'group');
      if (o.role) root.setAttribute('role', o.role);
      if (selectable && multi && root.getAttribute('role') === 'listbox') {
        root.setAttribute('aria-multiselectable', 'true');
      }
      if (o.label && !root.hasAttribute('aria-label')) root.setAttribute('aria-label', o.label);

      let selected = new Set();
      let anchor = -1;
      let suppressMove = false;

      const rv = Sui.roving({
        container: root,
        item: itemSel,
        orientation: 'vertical',
        loop: o.loop !== false,
        page: o.page || 6,
        typeahead: o.typeahead !== false,
        onMove: function (index, prev, ev) {
          if (suppressMove) return;
          if (o.onMove) o.onMove(index, prev, ev);
          if (!selectable) return;
          if (multi) {
            if (ev && ev.shiftKey) { extendTo(index, prev); return; }
            if (ev && (ev.ctrlKey || ev.metaKey)) return; // 只移焦点
            setSelection([index]);
            anchor = index;
            return;
          }
          setSelection([index]);
        }
      });

      function items() { return rv.getItems(); }

      function stateOf(el, on) {
        el.setAttribute('data-sui-selected', on ? 'true' : 'false');
        if (root.getAttribute('role') === 'listbox') {
          if (!el.hasAttribute('role')) el.setAttribute('role', 'option');
          el.setAttribute('aria-selected', on ? 'true' : 'false');
        }
        if (o.ariaCurrent) {
          if (on) el.setAttribute('aria-current', o.ariaCurrent === true ? 'true' : o.ariaCurrent);
          else el.removeAttribute('aria-current');
        }
      }

      function paint() {
        const list = items();
        for (let i = 0; i < list.length; i++) {
          list[i].classList.add('sui-group-item');
          if (selectable) stateOf(list[i], selected.has(i));
        }
      }

      function emit() {
        if (!o.onChange) return;
        const indices = Array.from(selected).sort(function (a, b) { return a - b; });
        o.onChange(indices, indices.map(function (i) { return items()[i]; }));
      }

      function setSelection(list, notify) {
        const n = items().length;
        const next = new Set();
        const arr = Array.isArray(list) ? list : [list];
        for (let k = 0; k < arr.length; k++) {
          const i = arr[k];
          if (i >= 0 && i < n) next.add(i);
        }
        selected = next;
        paint();
        if (notify !== false) emit();
      }

      function extendTo(index, prev) {
        if (anchor < 0) anchor = prev >= 0 ? prev : index;
        const a = Math.min(anchor, index);
        const b = Math.max(anchor, index);
        const range = [];
        for (let i = a; i <= b; i++) range.push(i);
        setSelection(range);
      }

      function toggle(index) {
        if (selected.has(index)) selected.delete(index);
        else selected.add(index);
        anchor = index;
        paint();
        emit();
      }

      function onClick(e) {
        const el = e.target.closest ? e.target.closest(itemSel) : null;
        if (!el || !root.contains(el)) return;
        if (!selectable) return;
        const i = items().indexOf(el);
        if (i < 0) return;
        if (multi && (e.ctrlKey || e.metaKey)) toggle(i);
        else if (multi && e.shiftKey) extendTo(i, i);
        else setSelection([i]);
        anchor = i;

        // 让 Tab 停靠点跟到点击的条目；含输入控件的条目交给 focusin 同步
        const hasField = el.querySelector && el.querySelector('input, textarea, select');
        if (!hasField) {
          suppressMove = true;
          try { rv.focus(i); } finally { suppressMove = false; }
        }
      }

      // Ctrl+Space 切换（只对非原生控件生效，避免和内部控件自己的 Space 打架）
      function onKeydown(e) {
        if (!multi || e.key !== ' ' || !(e.ctrlKey || e.metaKey)) return;
        const el = e.target.closest ? e.target.closest(itemSel) : null;
        if (!el) return;
        const tag = el.tagName;
        if (tag === 'BUTTON' || tag === 'INPUT' || tag === 'LABEL' || e.target.isContentEditable) return;
        e.preventDefault();
        const i = items().indexOf(el);
        if (i >= 0) toggle(i);
      }

      const offClick = Sui.on(root, 'click', onClick);
      const offKey = Sui.on(root, 'keydown', onKeydown);

      // 读取 DOM 上的初始选中态
      const initial = [];
      items().forEach(function (el, i) {
        el.classList.add('sui-group-item');
        if (el.getAttribute('data-sui-selected') === 'true' ||
            el.getAttribute('aria-selected') === 'true') {
          initial.push(i);
        }
      });
      if (initial.length) setSelection(initial, false);
      else paint();

      return {
        el: root,
        refresh: function () { const list = rv.refresh(); paint(); return list; },
        focus: rv.focus,
        move: function (delta) {
          const i = rv.getIndex();
          rv.focus((i < 0 ? 0 : i) + delta);
        },
        select: function (index) { setSelection(Array.isArray(index) ? index : [index]); },
        toggle: toggle,
        getSelection: function () { return Array.from(selected).sort(function (a, b) { return a - b; }); },
        getSelected: function () {
          const list = items();
          return Array.from(selected).sort(function (a, b) { return a - b; })
            .map(function (i) { return list[i]; });
        },
        getIndex: rv.getIndex,
        destroy: function () { offClick(); offKey(); rv.destroy(); }
      };
    });
  };
})(window);

})();
