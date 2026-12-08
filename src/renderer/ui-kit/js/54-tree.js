/* =========================================================
   54 · Tree
   结构：
     <ul class="sui-tree" role="tree">
       <li role="treeitem" aria-expanded="true">
         <span class="sui-tree-toggle">▸</span> <span>目录</span>
         <ul role="group">…</ul>
       </li>
     </ul>
   键位：↑↓ 移动 · → 展开/进子级 · ← 折叠/回父级 · Space 勾选或展开 · Enter 激活 · * 展开同级
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  Sui.tree = function (root, opts) {
    const o = opts || {};
    return Sui.mount(root, 'tree', function () {
      const itemSel = o.item || '[role="treeitem"]';

      root.classList.add('sui-tree');
      root.setAttribute('role', 'tree');
      if (o.label && !root.hasAttribute('aria-label')) root.setAttribute('aria-label', o.label);

      function allItems() { return Array.prototype.slice.call(root.querySelectorAll(itemSel)); }

      function collapsedAncestor(li) {
        let p = li.parentElement ? li.parentElement.closest(itemSel) : null;
        while (p) {
          if (p.getAttribute('aria-expanded') === 'false') return true;
          p = p.parentElement ? p.parentElement.closest(itemSel) : null;
        }
        return false;
      }

      function groupOf(li) {
        for (let i = 0; i < li.children.length; i++) {
          if (li.children[i].getAttribute('role') === 'group') return li.children[i];
        }
        return null;
      }

      function setExpanded(li, on) {
        if (!li.hasAttribute('aria-expanded')) return;
        li.setAttribute('aria-expanded', on ? 'true' : 'false');
        const g = groupOf(li);
        if (g) g.hidden = !on;
      }

      function toggle(li) {
        if (!li.hasAttribute('aria-expanded')) return false;
        setExpanded(li, li.getAttribute('aria-expanded') !== 'true');
        rv.refresh();
        return true;
      }

      const rv = Sui.roving({
        container: root,
        item: itemSel,
        orientation: 'vertical',
        loop: o.loop !== false,
        typeahead: o.typeahead !== false,
        filter: function (li) {
          return Sui.enabled(li) && Sui.visible(li) && !collapsedAncestor(li);
        }
      });

      function focusItem(el) {
        if (!el) return;
        const index = rv.getItems().indexOf(el);
        if (index >= 0) rv.focus(index);
        else Sui.focusEl(el);
      }

      function onKeydown(e) {
        const li = e.target.closest ? e.target.closest(itemSel) : null;
        if (!li || !root.contains(li)) return;

        const hasChildren = li.hasAttribute('aria-expanded');
        const expanded = li.getAttribute('aria-expanded') === 'true';

        if (e.key === 'ArrowRight') {
          e.preventDefault();
          if (hasChildren && !expanded) {
            setExpanded(li, true);
            rv.refresh();
          } else {
            const group = groupOf(li);
            const first = group ? group.querySelector(itemSel) : null;
            if (first) { rv.refresh(); focusItem(first); }
          }
        } else if (e.key === 'ArrowLeft') {
          e.preventDefault();
          if (hasChildren && expanded) {
            setExpanded(li, false);
            rv.refresh();
          } else {
            const parent = li.parentElement ? li.parentElement.closest(itemSel) : null;
            if (parent) { rv.refresh(); focusItem(parent); }
          }
        } else if (e.key === '*') {
          e.preventDefault();
          const group = li.parentElement;
          if (group) {
            Array.prototype.forEach.call(group.children, function (child) {
              if (child.getAttribute('role') === 'treeitem') setExpanded(child, true);
            });
          }
          rv.refresh();
        } else if (e.key === ' ') {
          e.preventDefault();
          if (li.hasAttribute('aria-checked')) {
            li.setAttribute('aria-checked', li.getAttribute('aria-checked') === 'true' ? 'false' : 'true');
          } else {
            toggle(li);
          }
        } else if (e.key === 'Enter') {
          e.preventDefault();
          if (o.onActivate) o.onActivate(li, e);
          else li.click();
        }
      }

      function onClick(e) {
        const li = e.target.closest ? e.target.closest(itemSel) : null;
        if (!li || !root.contains(li)) return;
        if (e.target.closest('.sui-tree-toggle')) {
          e.preventDefault();
          toggle(li);
          return;
        }
        if (o.selectable !== false) {
          allItems().forEach(function (el) {
            el.setAttribute('aria-selected', el === li ? 'true' : 'false');
          });
        }
        if (o.onActivate) o.onActivate(li, e);
      }

      // 初始折叠状态与 group.hidden 对齐
      allItems().forEach(function (li) {
        const g = groupOf(li);
        if (g && li.getAttribute('aria-expanded') === 'false') g.hidden = true;
      });

      const offs = [Sui.on(root, 'keydown', onKeydown), Sui.on(root, 'click', onClick)];

      return {
        el: root,
        refresh: function () { return rv.refresh(); },
        expand: function (li) { setExpanded(li, true); rv.refresh(); },
        collapse: function (li) { setExpanded(li, false); rv.refresh(); },
        toggle: toggle,
        focus: focusItem,
        getIndex: rv.getIndex,
        destroy: function () { offs.forEach(function (off) { off(); }); rv.destroy(); }
      };
    });
  };
})(window);
