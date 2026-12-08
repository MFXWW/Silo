/* =========================================================
   59 · Accordion / Splitter / Command Palette
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  // ---------------- Accordion ----------------

  /**
   * Sui.accordion(root, { single, onChange(headerEl) })
   * 结构：.sui-accordion > .sui-acc-item > (button.sui-acc-header[aria-controls] + .sui-acc-panel[id])
   */
  Sui.accordion = function (root, opts) {
    const o = opts || {};
    return Sui.mount(root, 'accordion', function () {
      const headerSel = o.item || '.sui-acc-header';

      root.classList.add('sui-accordion');

      function headers() { return Array.prototype.slice.call(root.querySelectorAll(headerSel)); }

      function panelOf(header) {
        const id = header.getAttribute('aria-controls');
        return id ? document.getElementById(id) : null;
      }

      function setExpanded(header, on) {
        header.setAttribute('aria-expanded', on ? 'true' : 'false');
        const panel = panelOf(header);
        if (panel) panel.hidden = !on;
      }

      function toggle(header) {
        const expanded = header.getAttribute('aria-expanded') === 'true';
        if (o.single && !expanded) {
          headers().forEach(function (h) {
            if (h !== header) setExpanded(h, false);
          });
        }
        setExpanded(header, !expanded);
        if (!expanded && o.onChange) o.onChange(header);
      }

      const rv = Sui.roving({
        container: root,
        item: headerSel,
        orientation: 'vertical',
        loop: o.loop !== false
      });

      function onClick(e) {
        const header = e.target.closest ? e.target.closest(headerSel) : null;
        if (!header || !root.contains(header)) return;
        toggle(header);
      }

      // 显式处理 Space/Enter：不依赖原生 button 的 click 时序，合成键盘事件也能工作
      function onKeydown(e) {
        if (e.key !== ' ' && e.key !== 'Enter') return;
        const header = e.target.closest ? e.target.closest(headerSel) : null;
        if (!header || !root.contains(header)) return;
        e.preventDefault();
        toggle(header);
      }

      const offs = [Sui.on(root, 'click', onClick), Sui.on(root, 'keydown', onKeydown)];

      // 同步初始状态
      headers().forEach(function (h) {
        if (!h.hasAttribute('aria-expanded')) h.setAttribute('aria-expanded', 'false');
        const panel = panelOf(h);
        if (panel) panel.hidden = h.getAttribute('aria-expanded') !== 'true';
      });

      return {
        el: root,
        refresh: rv.refresh,
        toggle: toggle,
        destroy: function () { offs.forEach(function (off) { off(); }); rv.destroy(); }
      };
    });
  };

  // ---------------- Splitter ----------------

  /**
   * Sui.splitter(el, { orientation:'vertical'|'horizontal', pane, min, max, value, step, onChange })
   * vertical = 竖直分隔条（左右调整）；horizontal = 横向分隔条（上下调整）。
   */
  Sui.splitter = function (el, opts) {
    const o = Object.assign({ orientation: 'vertical', min: 120, max: 0, value: 240, step: 12, shiftStep: 4 }, opts || {});
    return Sui.mount(el, 'splitter', function () {
      const pane = typeof o.pane === 'string' ? document.querySelector(o.pane) : o.pane;
      if (!pane) return { destroy: function () {} };

      const horizontal = o.orientation === 'horizontal';
      let size = o.value;
      let drag = null;

      el.classList.add('sui-splitter');
      el.setAttribute('role', 'separator');
      el.setAttribute('aria-orientation', o.orientation);
      el.tabIndex = 0;

      function limits() {
        const parent = el.parentElement;
        const total = horizontal ? parent.clientHeight : parent.clientWidth;
        const min = o.min;
        const max = o.max > 0
          ? o.max
          : Math.max(min, total - min - (horizontal ? el.offsetHeight : el.offsetWidth));
        return { min: min, max: max };
      }

      function apply(next, notify, ev) {
        const lim = limits();
        size = Sui.clamp(next, lim.min, lim.max);
        if (horizontal) pane.style.height = size + 'px';
        else pane.style.width = size + 'px';
        el.setAttribute('aria-valuemin', String(Math.round(lim.min)));
        el.setAttribute('aria-valuemax', String(Math.round(lim.max)));
        el.setAttribute('aria-valuenow', String(Math.round(size)));
        if (notify !== false && o.onChange) o.onChange(size, ev);
      }

      function onKeydown(e) {
        const step = o.step * (e.shiftKey ? o.shiftStep : 1);
        let next = size;
        switch (e.key) {
          case 'ArrowLeft':
            if (horizontal) return;
            next -= step;
            break;
          case 'ArrowRight':
            if (horizontal) return;
            next += step;
            break;
          case 'ArrowUp':
            if (!horizontal) return;
            next -= step;
            break;
          case 'ArrowDown':
            if (!horizontal) return;
            next += step;
            break;
          case 'Home':
            next = limits().min;
            break;
          case 'End':
            next = limits().max;
            break;
          default:
            return;
        }
        e.preventDefault();
        apply(next, true, e);
      }

      function onPointerDown(e) {
        e.preventDefault();
        drag = {
          start: horizontal ? e.clientY : e.clientX,
          size: size
        };
        el.setAttribute('data-dragging', 'true');
        if (el.setPointerCapture) {
          try { el.setPointerCapture(e.pointerId); } catch (_) { /* noop */ }
        }
      }

      function onPointerMove(e) {
        if (!drag) return;
        const pos = horizontal ? e.clientY : e.clientX;
        apply(drag.size + (pos - drag.start), true, e);
      }

      function onPointerUp() {
        drag = null;
        el.removeAttribute('data-dragging');
      }

      const offs = [
        Sui.on(el, 'keydown', onKeydown),
        Sui.on(el, 'pointerdown', onPointerDown),
        Sui.on(el, 'pointermove', onPointerMove),
        Sui.on(el, 'pointerup', onPointerUp),
        Sui.on(el, 'pointercancel', onPointerUp)
      ];

      apply(size, false);

      return {
        el: el,
        getSize: function () { return size; },
        setSize: function (v) { apply(v, true); },
        reset: function () { apply(o.value, true); },
        destroy: function () { offs.forEach(function (off) { off(); }); }
      };
    });
  };

  // ---------------- Command Palette ----------------

  /**
   * Sui.palette({ hotkey:'ctrl+k', items, placeholder, label, onRun(item), filter(item, q) })
   * items: [{ id, label, hint, icon, keywords, run() }]
   */
  Sui.palette = function (opts) {
    const o = opts || {};
    const listId = Sui.uid('sui-palette-list');

    const input = Sui.h('input', {
      class: 'sui-palette-input',
      type: 'text',
      role: 'combobox',
      'aria-expanded': 'false',
      'aria-controls': listId,
      'aria-autocomplete': 'list',
      placeholder: o.placeholder || '输入命令…',
      spellcheck: 'false',
      autocomplete: 'off'
    });

    const list = Sui.h('ul', { id: listId, class: 'sui-palette-list', role: 'listbox' });

    const foot = Sui.h('div', { class: 'sui-palette-foot' },
      Sui.h('span', null, Sui.h('kbd', { text: '↑↓' }), ' 选择'),
      Sui.h('span', null, Sui.h('kbd', { text: 'Enter' }), ' 执行'),
      Sui.h('span', null, Sui.h('kbd', { text: 'Esc' }), ' 关闭')
    );

    const panel = Sui.h('div', {
      class: 'sui-palette',
      role: 'dialog',
      'aria-modal': 'true',
      'aria-label': o.label || '命令面板'
    }, input, list, foot);

    const backdrop = Sui.h('div', { class: 'sui-backdrop sui-backdrop--palette', hidden: true }, panel);

    let visible = [];
    let active = 0;
    let isOpen = false;
    let trap = null;
    let layer = null;

    function allItems() {
      return typeof o.items === 'function' ? o.items() : (o.items || []);
    }

    function matches(item, q) {
      if (!q) return true;
      if (o.filter) return !!o.filter(item, q);
      const hay = [item.label, item.hint, item.keywords].filter(Boolean).join(' ').toLowerCase();
      return hay.indexOf(q) >= 0;
    }

    function syncActive() {
      const nodes = Array.prototype.slice.call(list.querySelectorAll('[role="option"]'));
      if (!nodes.length) {
        active = -1;
        input.removeAttribute('aria-activedescendant');
        return;
      }
      active = Sui.clamp(active, 0, nodes.length - 1);
      nodes.forEach(function (el, i) {
        const on = i === active;
        el.setAttribute('aria-selected', on ? 'true' : 'false');
        if (on) el.setAttribute('data-active', 'true');
        else el.removeAttribute('data-active');
      });
      input.setAttribute('aria-activedescendant', nodes[active].id);
      Sui.scrollInto(nodes[active], list);
    }

    function render() {
      const q = input.value.trim().toLowerCase();
      visible = allItems().filter(function (item) { return matches(item, q); });
      Sui.empty(list);
      if (!visible.length) {
        list.appendChild(Sui.h('li', { class: 'sui-palette-empty', text: o.emptyText || '没有匹配项' }));
      } else {
        visible.forEach(function (item, i) {
          list.appendChild(Sui.h('li', {
            class: 'sui-option',
            role: 'option',
            id: listId + '-' + i,
            'data-index': String(i),
            onclick: function () { run(i); }
          },
            item.icon ? Sui.h('span', { 'aria-hidden': 'true', text: item.icon }) : null,
            Sui.h('span', { text: item.label }),
            item.hint ? Sui.h('span', { class: 'sui-option-hint', text: item.hint }) : null
          ));
        });
      }
      input.setAttribute('aria-expanded', 'true');
      syncActive();
    }

    function move(delta) {
      if (!visible.length) return;
      active = ((active + delta) % visible.length + visible.length) % visible.length;
      syncActive();
    }

    function run(index) {
      const item = visible[index];
      if (!item) return;
      close();
      if (item.run) item.run(item);
      if (o.onRun) o.onRun(item);
    }

    function open() {
      if (isOpen) return;
      isOpen = true;
      input.value = '';
      active = 0;
      backdrop.hidden = false;
      document.body.appendChild(backdrop);
      render();
      trap = Sui.focus.trap(panel, { initial: input, onEscape: function () { close(); } });
      layer = Sui.keys.layer({ absorb: true });
      trap.focusInitial();
    }

    function close() {
      if (!isOpen) return;
      isOpen = false;
      if (trap) { trap.destroy(); trap = null; }
      if (layer) { layer.dispose(); layer = null; }
      backdrop.hidden = true;
      if (backdrop.parentNode) backdrop.parentNode.removeChild(backdrop);
      if (o.onClose) o.onClose();
    }

    function onKeydown(e) {
      switch (e.key) {
        case 'ArrowDown':
          e.preventDefault();
          move(1);
          break;
        case 'ArrowUp':
          e.preventDefault();
          move(-1);
          break;
        case 'Home':
          e.preventDefault();
          active = 0;
          syncActive();
          break;
        case 'End':
          e.preventDefault();
          active = visible.length - 1;
          syncActive();
          break;
        case 'PageDown':
          e.preventDefault();
          move(6);
          break;
        case 'PageUp':
          e.preventDefault();
          move(-6);
          break;
        case 'Enter':
          e.preventDefault();
          run(active);
          break;
        case 'Escape':
          e.preventDefault();
          close();
          break;
        case 'Tab':
          close();
          break;
        default:
          break; // Space 等正常输入
      }
    }

    const offs = [
      Sui.on(input, 'keydown', onKeydown),
      Sui.on(input, 'input', function () { active = 0; render(); })
    ];

    let hotkeyLayer = null;
    if (o.hotkey !== false) {
      const map = {};
      map[o.hotkey || 'ctrl+k'] = function (e) {
        e.preventDefault();
        if (isOpen) close(); else open();
      };
      hotkeyLayer = Sui.keys.layer({ map: map });
    }

    return {
      open: open,
      close: close,
      toggle: function () { if (isOpen) close(); else open(); },
      isOpen: function () { return isOpen; },
      el: panel,
      destroy: function () {
        close();
        offs.forEach(function (off) { off(); });
        if (hotkeyLayer) hotkeyLayer.dispose();
        if (backdrop.parentNode) backdrop.parentNode.removeChild(backdrop);
      }
    };
  };
})(window);
