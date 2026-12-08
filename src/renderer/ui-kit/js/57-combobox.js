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
