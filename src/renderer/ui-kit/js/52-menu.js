/* =========================================================
   52 · Menu / Menubar
   结构约定：
     <div class="sui-menubar" role="menubar">
       <button role="menuitem" data-menu="file" aria-expanded="false">文件</button>
     </div>
     <div class="sui-menu" role="menu" data-sui-menu="file" hidden>
       <button role="menuitem">新建</button>
       <div role="separator" class="sui-menu-sep"></div>
       <button role="menuitem" aria-haspopup="true" data-menu="recent">最近打开</button>
     </div>
     <div class="sui-menu" role="menu" data-sui-menu="recent" hidden>…</div>
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;
  const ITEM_SEL = '[role="menuitem"]';
  const typeaheads = new WeakMap();

  function panelItems(menu) {
    return Array.prototype.slice.call(menu.querySelectorAll(ITEM_SEL)).filter(function (el) {
      return Sui.enabled(el) && Sui.visible(el);
    });
  }

  function focusItem(items, index) {
    if (!items.length) return;
    const n = items.length;
    const i = ((index % n) + n) % n;
    for (let k = 0; k < n; k++) items[k].tabIndex = k === i ? 0 : -1;
    Sui.focusEl(items[i]);
  }

  function positionMenu(menu, anchor, side) {
    menu.hidden = false;
    menu.style.position = 'fixed';
    menu.style.visibility = 'hidden';
    menu.style.left = '0px';
    menu.style.top = '0px';
    const mr = menu.getBoundingClientRect();
    const vw = window.innerWidth || 1024;
    const vh = window.innerHeight || 768;
    let left = side ? anchor.right - 2 : anchor.left;
    let top = side ? anchor.top : anchor.bottom + 2;
    if (left + mr.width > vw - 8) left = Math.max(8, anchor.left - mr.width + 2);
    if (top + mr.height > vh - 8) {
      const above = (side ? anchor.bottom : anchor.top) - mr.height;
      top = above >= 8 ? above : Math.max(8, vh - mr.height - 8);
    }
    menu.style.left = Math.round(left) + 'px';
    menu.style.top = Math.round(top) + 'px';
    menu.style.visibility = '';
  }

  function detach(menu) {
    if (!menu.__suiPlaceholder) {
      const ph = document.createComment('sui-menu-anchor');
      menu.parentNode.insertBefore(ph, menu);
      menu.__suiPlaceholder = ph;
    }
    document.body.appendChild(menu);
  }

  function reattach(menu) {
    const ph = menu.__suiPlaceholder;
    if (ph && ph.parentNode) ph.parentNode.insertBefore(menu, ph);
    menu.__suiPlaceholder = null;
  }

  function typeaheadFor(menu) {
    let ta = typeaheads.get(menu);
    if (!ta) {
      ta = Sui.typeahead({
        getText: function () {
          return panelItems(menu).map(function (el) { return el.textContent || ''; });
        },
        start: function () {
          return Math.max(0, panelItems(menu).indexOf(document.activeElement));
        },
        onMatch: function (i) { focusItem(panelItems(menu), i); }
      });
      typeaheads.set(menu, ta);
    }
    return ta;
  }

  function makeController(config) {
    const panels = []; // 0 = 根菜单，向后依次是子菜单

    const ctl = {
      panels: panels,
      openRoot: openRoot,
      closeAll: closeAll,
      closePanel: closePanel,
      openSub: openSub,
      bind: bind,
      destroy: function () { closeAll({ restoreFocus: false }); }
    };

    function bind(menu) {
      if (menu.__suiBoundController === ctl) return;
      if (menu.__suiPanelHandler) menu.removeEventListener('keydown', menu.__suiPanelHandler);
      const handler = function (e) { handleKey(e, menu); };
      menu.__suiPanelHandler = handler;
      menu.__suiBoundController = ctl;
      menu.addEventListener('keydown', handler);
    }

    function closePanel(index, restoreFocus) {
      const rec = panels[index];
      if (!rec) return;
      while (panels.length > index) {
        const top = panels.pop();
        top.menu.hidden = true;
        if (top.trigger) {
          top.trigger.setAttribute('aria-expanded', 'false');
          top.trigger.removeAttribute('data-active');
        }
        reattach(top.menu);
      }
      if (restoreFocus && rec.trigger) Sui.focusEl(rec.trigger);
    }

    function closeAll(opts) {
      const o = opts || {};
      const root = panels[0];
      while (panels.length) closePanel(panels.length - 1, false);
      document.removeEventListener('pointerdown', onDocPointer, true);
      window.removeEventListener('resize', onWindowChange);
      window.removeEventListener('scroll', onScroll, true);
      if (o.restoreFocus !== false && root && root.trigger) Sui.focusEl(root.trigger);
    }

    function openRoot(trigger, focusMode) {
      const menu = config.getMenu(trigger);
      if (!menu) return false;
      closeAll({ restoreFocus: false });
      detach(menu);
      panels.push({ menu: menu, trigger: trigger });
      trigger.setAttribute('aria-expanded', 'true');
      trigger.setAttribute('data-active', 'true');
      positionMenu(menu, trigger.getBoundingClientRect(), false);
      bind(menu);
      if (focusMode && focusMode !== 'none') {
        const items = panelItems(menu);
        focusItem(items, focusMode === 'last' ? items.length - 1 : 0);
      }
      document.addEventListener('pointerdown', onDocPointer, true);
      window.addEventListener('resize', onWindowChange);
      window.addEventListener('scroll', onScroll, true);
      return true;
    }

    function openSub(item, currentIndex) {
      const menu = config.getMenu(item);
      if (!menu) return false;
      while (panels.length > currentIndex + 1) closePanel(panels.length - 1, false);
      detach(menu);
      panels.push({ menu: menu, trigger: item });
      item.setAttribute('aria-expanded', 'true');
      item.setAttribute('data-active', 'true');
      positionMenu(menu, item.getBoundingClientRect(), true);
      bind(menu);
      focusItem(panelItems(menu), 0);
      return true;
    }

    function activate(item, e) {
      const root = panels[0];
      const trigger = root && root.trigger;
      closeAll({ restoreFocus: false });
      if (trigger) Sui.focusEl(trigger);
      item.dispatchEvent(new CustomEvent('sui:command', { bubbles: true, detail: { item: item } }));
      if (config.onCommand) config.onCommand(item, e);
      item.click();
    }

    function nextRoot(dir) {
      const list = config.triggers();
      if (!list.length) return;
      const cur = Math.max(0, list.indexOf(panels[0] && panels[0].trigger));
      const next = list[((cur + dir) % list.length + list.length) % list.length];
      openRoot(next, 'first');
    }

    function handleKey(e, menu) {
      const index = panels.findIndex(function (rec) { return rec.menu === menu; });
      if (index < 0) return;
      const items = panelItems(menu);
      const cur = items.indexOf(document.activeElement);

      switch (e.key) {
        case 'ArrowDown':
          e.preventDefault();
          focusItem(items, cur + 1);
          break;
        case 'ArrowUp':
          e.preventDefault();
          focusItem(items, cur - 1);
          break;
        case 'Home':
          e.preventDefault();
          focusItem(items, 0);
          break;
        case 'End':
          e.preventDefault();
          focusItem(items, items.length - 1);
          break;
        case 'ArrowRight': {
          const item = items[cur];
          if (item && item.getAttribute('aria-haspopup') === 'true') {
            e.preventDefault();
            openSub(item, index);
          } else if (index === 0) {
            e.preventDefault();
            nextRoot(1);
          }
          break;
        }
        case 'ArrowLeft':
          if (index > 0) {
            e.preventDefault();
            const trigger = panels[index].trigger;
            closePanel(index, false);
            if (trigger) Sui.focusEl(trigger);
          } else {
            e.preventDefault();
            nextRoot(-1);
          }
          break;
        case 'Escape':
          e.preventDefault();
          closeAll({ restoreFocus: true });
          break;
        case 'Tab':
          // 关闭菜单，但把 Tab 交还给浏览器继续移动焦点
          closeAll({ restoreFocus: true });
          break;
        case 'Enter':
        case ' ': {
          const item = items[cur];
          if (!item) break;
          e.preventDefault();
          if (item.getAttribute('aria-haspopup') === 'true') openSub(item, index);
          else activate(item, e);
          break;
        }
        default: {
          const ch = (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey && e.key !== ' ') ? e.key : '';
          if (ch) typeaheadFor(menu).feed(ch);
        }
      }
    }

    function onDocPointer(e) {
      for (let i = 0; i < panels.length; i++) {
        if (panels[i].menu.contains(e.target)) return;
        if (panels[i].trigger && panels[i].trigger.contains(e.target)) return;
      }
      closeAll({ restoreFocus: false });
    }

    function onScroll(e) {
      for (let i = 0; i < panels.length; i++) {
        if (panels[i].menu.contains(e.target)) return;
      }
      closeAll({ restoreFocus: false });
    }

    function onWindowChange() {
      closeAll({ restoreFocus: false });
    }

    return ctl;
  }

  /**
   * Sui.menubar(barEl, { onCommand(item, event) })
   */
  Sui.menubar = function (bar, opts) {
    const o = opts || {};
    const triggerSel = o.item || '[data-sui-item], [role="menuitem"]';

    bar.classList.add('sui-menubar');
    bar.setAttribute('role', 'menubar');

    const rv = Sui.roving({
      container: bar,
      item: triggerSel,
      orientation: 'horizontal',
      loop: o.loop !== false
    });

    const ctl = makeController({
      triggers: function () { return rv.getItems(); },
      getMenu: function (trigger) {
        const key = trigger.dataset ? trigger.dataset.menu : null;
        return key ? document.querySelector('[data-sui-menu="' + key + '"]') : null;
      },
      onCommand: o.onCommand
    });

    function onKeydown(e) {
      const trigger = e.target.closest ? e.target.closest(triggerSel) : null;
      if (!trigger || !bar.contains(trigger) || !trigger.dataset.menu) return;
      if (e.key === 'ArrowDown' || e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        ctl.openRoot(trigger, 'first');
      } else if (e.key === 'ArrowUp') {
        e.preventDefault();
        ctl.openRoot(trigger, 'last');
      }
    }

    function onClick(e) {
      const trigger = e.target.closest ? e.target.closest(triggerSel) : null;
      if (!trigger || !bar.contains(trigger) || !trigger.dataset.menu) return;
      e.preventDefault();
      if (ctl.panels.length && ctl.panels[0].trigger === trigger) ctl.closeAll({ restoreFocus: true });
      else ctl.openRoot(trigger, 'first');
    }

    function onMouseOver(e) {
      if (!ctl.panels.length) return;
      const trigger = e.target.closest ? e.target.closest(triggerSel) : null;
      if (!trigger || !trigger.dataset.menu || ctl.panels[0].trigger === trigger) return;
      ctl.openRoot(trigger, 'none');
    }

    const offs = [
      Sui.on(bar, 'keydown', onKeydown),
      Sui.on(bar, 'click', onClick),
      Sui.on(bar, 'mouseover', onMouseOver)
    ];

    return {
      el: bar,
      open: function (index) { ctl.openRoot(rv.getItems()[index || 0], 'first'); },
      close: function () { ctl.closeAll({ restoreFocus: true }); },
      get panels() { return ctl.panels; },
      destroy: function () {
        ctl.destroy();
        offs.forEach(function (off) { off(); });
        rv.destroy();
      }
    };
  };

  /**
   * Sui.menu(triggerEl, { menu: elementOrSelector, onCommand })
   * 按钮下拉菜单 / 右键菜单入口；trigger 内可用 data-menu 指向子菜单项。
   */
  Sui.menu = function (trigger, opts) {
    const o = opts || {};
    const menu = typeof o.menu === 'string' ? document.querySelector(o.menu) : o.menu;
    if (!menu) return { open: function () {}, close: function () {}, destroy: function () {} };

    trigger.setAttribute('aria-haspopup', 'true');
    trigger.setAttribute('aria-expanded', 'false');

    const ctl = makeController({
      triggers: function () { return [trigger]; },
      getMenu: function (el) {
        if (el === trigger) return menu;
        const key = el.dataset && el.dataset.menu;
        return key ? document.querySelector('[data-sui-menu="' + key + '"]') : null;
      },
      onCommand: o.onCommand
    });

    function onKeydown(e) {
      if (e.key === 'ArrowDown') { e.preventDefault(); ctl.openRoot(trigger, 'first'); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); ctl.openRoot(trigger, 'last'); }
    }

    function onClick(e) {
      e.preventDefault();
      if (ctl.panels.length) ctl.closeAll({ restoreFocus: true });
      else ctl.openRoot(trigger, 'first');
    }

    const offs = [Sui.on(trigger, 'keydown', onKeydown), Sui.on(trigger, 'click', onClick)];

    return {
      el: trigger,
      menu: menu,
      open: function () { ctl.openRoot(trigger, 'first'); },
      close: function () { ctl.closeAll({ restoreFocus: true }); },
      destroy: function () {
        ctl.destroy();
        offs.forEach(function (off) { off(); });
        trigger.removeAttribute('aria-expanded');
      }
    };
  };
})(window);
