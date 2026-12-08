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
