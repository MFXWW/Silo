/* =========================================================
   58 · Checkbox / Switch / RadioGroup / Slider
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  function toggleFactory(role, baseClass) {
    return function (el, opts) {
      const o = opts || {};
      return Sui.mount(el, role, function () {
        el.classList.add(baseClass);
        el.setAttribute('role', role);
        if (!el.hasAttribute('tabindex')) el.tabIndex = 0;
        if (!el.hasAttribute('aria-checked')) el.setAttribute('aria-checked', 'false');

        function set(on, notify) {
          el.setAttribute('aria-checked', on ? 'true' : 'false');
          if (notify !== false && o.onChange) o.onChange(on, el);
        }

        function toggle() {
          if (!Sui.enabled(el)) return;
          set(el.getAttribute('aria-checked') !== 'true');
        }

        function onKeydown(e) {
          if (e.key !== ' ' && e.key !== 'Enter') return;
          e.preventDefault();
          toggle();
        }

        function onClick() { toggle(); }

        const offs = [Sui.on(el, 'keydown', onKeydown), Sui.on(el, 'click', onClick)];

        return {
          el: el,
          set: set,
          toggle: toggle,
          getChecked: function () { return el.getAttribute('aria-checked') === 'true'; },
          destroy: function () { offs.forEach(function (off) { off(); }); }
        };
      });
    };
  }

  Sui.checkbox = toggleFactory('checkbox', 'sui-check');
  Sui.switch = toggleFactory('switch', 'sui-switch');

  /**
   * Sui.radiogroup(root, { orientation, onChange(radio, index) })
   * 方向键移动并选中，整组一个 Tab 停靠点。
   */
  Sui.radiogroup = function (root, opts) {
    const o = opts || {};
    return Sui.mount(root, 'radiogroup', function () {
      const itemSel = o.item || '.sui-radio, [role="radio"]';
      const vertical = o.orientation !== 'horizontal';

      root.setAttribute('role', 'radiogroup');
      if (o.label && !root.hasAttribute('aria-label')) root.setAttribute('aria-label', o.label);

      function radios() { return Array.prototype.slice.call(root.querySelectorAll(itemSel)); }

      function select(index, focus, notify) {
        const list = radios();
        if (!list.length) return;
        const n = list.length;
        const i = ((index % n) + n) % n;
        list.forEach(function (el, k) {
          el.setAttribute('role', 'radio');
          if (!el.classList.contains('sui-radio')) el.classList.add('sui-radio');
          el.setAttribute('aria-checked', k === i ? 'true' : 'false');
          el.tabIndex = k === i ? 0 : -1;
        });
        if (focus) Sui.focusEl(list[i]);
        if (notify !== false && o.onChange) o.onChange(list[i], i);
      }

      function current() {
        return Math.max(0, radios().findIndex(function (el) {
          return el.getAttribute('aria-checked') === 'true';
        }));
      }

      function onKeydown(e) {
        const el = e.target.closest ? e.target.closest(itemSel) : null;
        if (!el || !root.contains(el)) return;
        const i = radios().indexOf(el);
        if (i < 0) return;
        const prevKey = vertical ? 'ArrowUp' : 'ArrowLeft';
        const nextKey = vertical ? 'ArrowDown' : 'ArrowRight';

        if (e.key === prevKey || e.key === (vertical ? 'ArrowLeft' : 'ArrowUp')) {
          e.preventDefault();
          select(i - 1, true);
        } else if (e.key === nextKey || e.key === (vertical ? 'ArrowRight' : 'ArrowDown')) {
          e.preventDefault();
          select(i + 1, true);
        } else if (e.key === ' ' || e.key === 'Enter') {
          e.preventDefault();
          select(i, true);
        }
      }

      function onClick(e) {
        const el = e.target.closest ? e.target.closest(itemSel) : null;
        if (!el || !root.contains(el)) return;
        select(radios().indexOf(el), false);
      }

      const offs = [Sui.on(root, 'keydown', onKeydown), Sui.on(root, 'click', onClick)];
      select(current(), false, false);

      return {
        el: root,
        select: select,
        getIndex: current,
        destroy: function () { offs.forEach(function (off) { off(); }); }
      };
    });
  };

  /**
   * Sui.slider(el, { min, max, value, step, page, format, onChange })
   * 鼠标点击/拖动 + 键盘（←→↑↓ / PgUp PgDn / Home End / Shift 大步）
   */
  Sui.slider = function (el, opts) {
    const o = Object.assign({ min: 0, max: 100, value: 50, step: 1, page: 10 }, opts || {});
    return Sui.mount(el, 'slider', function () {
      el.classList.add('sui-slider');
      el.setAttribute('role', 'slider');
      el.setAttribute('aria-valuemin', String(o.min));
      el.setAttribute('aria-valuemax', String(o.max));
      if (!el.hasAttribute('tabindex')) el.tabIndex = 0;

      let track = el.querySelector('.sui-slider-track');
      if (!track) track = Sui.h('div', { class: 'sui-slider-track' });
      if (!track.parentNode) el.appendChild(track);
      let fill = track.querySelector('.sui-slider-fill');
      if (!fill) {
        fill = Sui.h('div', { class: 'sui-slider-fill' });
        track.appendChild(fill);
      }
      let thumb = el.querySelector('.sui-slider-thumb');
      if (!thumb) {
        thumb = Sui.h('div', { class: 'sui-slider-thumb' });
        el.appendChild(thumb);
      }

      let value = Sui.clamp(o.value != null ? o.value : o.min, o.min, o.max);

      function snap(v) {
        const step = o.step || 1;
        return Math.round((v - o.min) / step) * step + o.min;
      }

      function setValue(v, notify, ev) {
        const next = Sui.clamp(snap(v), o.min, o.max);
        value = next;
        const pct = o.max === o.min ? 0 : ((next - o.min) / (o.max - o.min)) * 100;
        fill.style.width = pct + '%';
        thumb.style.left = pct + '%';
        el.setAttribute('aria-valuenow', String(next));
        el.setAttribute('aria-valuetext', o.format ? o.format(next) : String(next));
        if (notify !== false && o.onChange) o.onChange(next, ev);
      }

      function onKeydown(e) {
        const big = e.shiftKey ? 10 : 1;
        let next = value;
        switch (e.key) {
          case 'ArrowRight':
          case 'ArrowUp':
            next += o.step * big;
            break;
          case 'ArrowLeft':
          case 'ArrowDown':
            next -= o.step * big;
            break;
          case 'PageUp':
            next += o.step * (o.page || 10);
            break;
          case 'PageDown':
            next -= o.step * (o.page || 10);
            break;
          case 'Home':
            next = o.min;
            break;
          case 'End':
            next = o.max;
            break;
          default:
            return;
        }
        e.preventDefault();
        setValue(next, true, e);
      }

      function valueFromPointer(clientX) {
        const rect = track.getBoundingClientRect();
        if (!rect.width) return value;
        const pct = Sui.clamp((clientX - rect.left) / rect.width, 0, 1);
        return o.min + pct * (o.max - o.min);
      }

      function onPointerDown(e) {
        if (el.getAttribute('aria-disabled') === 'true') return;
        e.preventDefault();
        Sui.focusEl(el);
        el.setAttribute('data-dragging', 'true');
        setValue(valueFromPointer(e.clientX), true, e);
        if (el.setPointerCapture) {
          try { el.setPointerCapture(e.pointerId); } catch (_) { /* noop */ }
        }
      }

      function onPointerMove(e) {
        if (el.getAttribute('data-dragging') !== 'true') return;
        setValue(valueFromPointer(e.clientX), true, e);
      }

      function onPointerUp() {
        el.removeAttribute('data-dragging');
      }

      const offs = [
        Sui.on(el, 'keydown', onKeydown),
        Sui.on(el, 'pointerdown', onPointerDown),
        Sui.on(el, 'pointermove', onPointerMove),
        Sui.on(el, 'pointerup', onPointerUp),
        Sui.on(el, 'pointercancel', onPointerUp)
      ];

      setValue(value, false);

      return {
        el: el,
        setValue: function (v, notify) { setValue(v, notify !== false); },
        getValue: function () { return value; },
        destroy: function () { offs.forEach(function (off) { off(); }); }
      };
    });
  };
})(window);
