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
