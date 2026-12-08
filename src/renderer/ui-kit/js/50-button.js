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
