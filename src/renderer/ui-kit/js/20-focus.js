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
