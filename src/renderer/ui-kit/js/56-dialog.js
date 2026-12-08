/* =========================================================
   56 · Dialog（模态 / 非模态，焦点陷阱 + Esc + 默认按钮）
   ========================================================= */
(function (global) {
  'use strict';

  const Sui = global.Sui;

  function buildBody(content) {
    const body = Sui.h('div', { class: 'sui-dialog-body' });
    if (content == null) return body;
    if (typeof content === 'string') body.textContent = content;
    else if (content.nodeType) body.appendChild(content);
    else if (typeof content === 'function') {
      const result = content(body);
      if (result && result.nodeType) body.appendChild(result);
    }
    return body;
  }

  /**
   * Sui.dialog(opts)  或  Sui.dialog(rootEl, opts)
   * opts: { title, content, buttons:[{text, kind, value, autofocus, onClick}],
   *         modal, initial, onOpen, onClose, onEscape, open }
   */
  Sui.dialog = function (a, b) {
    let root = null;
    let o;
    if (a && a.nodeType === 1) { root = a; o = b || {}; }
    else o = a || {};

    const created = !root;
    if (!root) {
      root = Sui.h('div', { class: 'sui-dialog', role: 'dialog', 'aria-modal': 'true' });
      const titleId = Sui.uid('sui-dialog-title');
      if (o.title) {
        root.appendChild(Sui.h('div', { class: 'sui-dialog-header' },
          Sui.h('span', { id: titleId, text: o.title }),
          Sui.h('button', {
            type: 'button',
            class: 'sui-btn sui-btn--ghost sui-btn--icon sui-dialog-close',
            'aria-label': '关闭',
            text: '✕'
          })
        ));
        root.setAttribute('aria-labelledby', titleId);
      }
      root.appendChild(buildBody(o.content));
      if (o.buttons && o.buttons.length) {
        const footer = Sui.h('div', { class: 'sui-dialog-footer' });
        for (let i = 0; i < o.buttons.length; i++) {
          const spec = o.buttons[i];
          const btn = Sui.h('button', {
            type: 'button',
            class: 'sui-btn' + (spec.kind === 'primary' ? ' sui-btn--primary' : ''),
            text: spec.text,
            'data-autofocus': spec.autofocus || i === 0 ? '' : false,
            onclick: function () {
              if (spec.onClick) spec.onClick();
              api.close(spec.value != null ? spec.value : spec.text);
            }
          });
          footer.appendChild(btn);
        }
        root.appendChild(footer);
      }
      const closeBtn = root.querySelector('.sui-dialog-close');
      if (closeBtn) {
        closeBtn.addEventListener('click', function () { api.close('close'); });
      }
    }

    const backdrop = Sui.h('div', { class: 'sui-backdrop' });
    let placeholder = null;
    let trap = null;
    let layer = null;
    let offEnter = null;
    let isOpen = false;

    function ensurePlaceholder() {
      if (root.__suiDialogPlaceholder) {
        placeholder = root.__suiDialogPlaceholder;
        return;
      }
      placeholder = document.createComment('sui-dialog-anchor');
      if (root.parentNode) root.parentNode.insertBefore(placeholder, root);
      else document.body.appendChild(placeholder);
      root.__suiDialogPlaceholder = placeholder;
    }

    function mountBackdrop() {
      ensurePlaceholder();
      if (backdrop.parentNode) backdrop.parentNode.removeChild(backdrop);
      if (root.parentNode !== backdrop) backdrop.appendChild(root);
      document.body.appendChild(backdrop);
    }

    function unmountBackdrop() {
      if (root.parentNode === backdrop) {
        if (placeholder && placeholder.parentNode) placeholder.parentNode.insertBefore(root, placeholder);
        else document.body.appendChild(root);
      }
      if (backdrop.parentNode) backdrop.parentNode.removeChild(backdrop);
      if (placeholder && placeholder.parentNode) placeholder.parentNode.removeChild(placeholder);
      root.__suiDialogPlaceholder = null;
      placeholder = null;
      root.hidden = true;
    }

    function onDefaultEnter(e) {
      if (e.key !== 'Enter' || e.shiftKey) return;
      if (Sui.isTyping(e.target) || e.target.tagName === 'TEXTAREA') return;
      if (e.target.tagName === 'BUTTON') return;
      const primary = root.querySelector('.sui-btn--primary, [data-sui-default]');
      if (primary) {
        e.preventDefault();
        primary.click();
      }
    }

    const api = {
      el: root,
      body: root.querySelector('.sui-dialog-body'),
      footer: root.querySelector('.sui-dialog-footer'),
      isOpen: function () { return isOpen; },

      setTitle: function (text) {
        const h = root.querySelector('.sui-dialog-header span');
        if (h) h.textContent = text;
      },

      open: function () {
        if (isOpen) return;
        isOpen = true;
        if (o.modal !== false) mountBackdrop();
        root.hidden = false;
        trap = Sui.focus.trap(root, {
          initial: o.initial,
          onEscape: function (e) {
            if (o.onEscape && o.onEscape(e) === false) return;
            api.close('escape');
          }
        });
        if (o.modal !== false) layer = Sui.keys.layer({ absorb: true });
        offEnter = Sui.on(root, 'keydown', onDefaultEnter);
        trap.focusInitial();
        if (o.onOpen) o.onOpen(api);
        return api;
      },

      close: function (value) {
        if (!isOpen) return api;
        isOpen = false;
        if (offEnter) { offEnter(); offEnter = null; }
        if (trap) { trap.destroy(); trap = null; }
        if (layer) { layer.dispose(); layer = null; }
        if (o.modal !== false) unmountBackdrop();
        else root.hidden = true;
        if (o.onClose) o.onClose(value, api);
        return api;
      },

      destroy: function () {
        api.close();
        if (created && root.parentNode) root.parentNode.removeChild(root);
        if (backdrop.parentNode) backdrop.parentNode.removeChild(backdrop);
      }
    };

    if (o.open) api.open();
    return api;
  };
})(window);
