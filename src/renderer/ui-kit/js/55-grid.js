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
