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
