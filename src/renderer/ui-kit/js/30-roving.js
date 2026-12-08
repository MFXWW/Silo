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
