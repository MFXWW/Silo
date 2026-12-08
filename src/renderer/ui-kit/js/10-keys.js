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
