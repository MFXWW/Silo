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
