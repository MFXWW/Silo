'use strict';

/**
 * 自定义画布：sandbox iframe + postMessage 桥。
 *
 * iframe 内页面引入 `<script src="/sdk.js">`（同源，由 silo-canvas 协议提供），
 * 通过 `Canvas.on(op, fn)` 注册句柄；host 把 agent 的 canvas-op 转发进去，
 * 再把 iframe 的 state/emit 事件写回 Rust。
 */
(function () {
  function mount(root, api, inst) {
    const frame = document.createElement('iframe');
    frame.className = 'cv-custom-frame';
    frame.setAttribute('sandbox', 'allow-scripts');
    frame.setAttribute('referrerpolicy', 'no-referrer');
    frame.src = `http://silo-canvas.localhost/${encodeURIComponent(inst.type)}/index.html?cv=${encodeURIComponent(inst.id)}`;
    root.innerHTML = '';
    root.appendChild(frame);

    let ready = false;
    let state = Object.assign({}, inst.state || {});
    const pending = new Map();
    const queue = [];

    function post(msg) {
      try {
        frame.contentWindow.postMessage(msg, '*');
      } catch {
        /* iframe 尚未就绪 */
      }
    }

    function sendInit() {
      post({ type: 'canvas:init', canvasId: inst.id, state });
    }

    const onMessage = (e) => {
      if (!frame.contentWindow || e.source !== frame.contentWindow) return;
      const d = e.data || {};
      if (d.type === 'canvas:ready') {
        ready = true;
        if (d.state && typeof d.state === 'object') state = Object.assign({}, state, d.state);
        sendInit();
        while (queue.length) post(queue.shift());
        return;
      }
      if (d.type === 'canvas:state' && d.state && typeof d.state === 'object') {
        state = d.state;
        api.setState(state);
        return;
      }
      if (d.type === 'canvas:emit') {
        const ev = d.event || {};
        api.userEvent(ev.action || '事件', JSON.stringify(ev).slice(0, 300));
        return;
      }
      if (d.type === 'canvas:result') {
        const p = pending.get(d.reqId);
        if (!p) return;
        pending.delete(d.reqId);
        clearTimeout(p.timer);
        if (d.state && typeof d.state === 'object') {
          state = d.state;
          api.setState(state);
        }
        if (d.ok) p.resolve({ data: d.data ?? null });
        else p.reject(new Error(d.error || '自定义画布操作失败'));
      }
    };
    window.addEventListener('message', onMessage);

    return {
      render(next) {
        state = Object.assign({}, state, next || {});
        if (ready) sendInit();
      },
      onOp(op, args) {
        return new Promise((resolve, reject) => {
          const reqId = 'c_' + Math.random().toString(36).slice(2, 10);
          const timer = setTimeout(() => {
            pending.delete(reqId);
            reject(new Error('自定义画布超时'));
          }, 9000);
          pending.set(reqId, { resolve, reject, timer });
          const msg = { type: 'canvas:op', reqId, op, args: args || {} };
          if (ready) post(msg);
          else queue.push(msg);
        });
      },
      getState: () => state,
      destroy() {
        window.removeEventListener('message', onMessage);
        pending.forEach((p) => clearTimeout(p.timer));
        pending.clear();
        frame.remove();
      },
    };
  }

  window.SiloCanvasCustom = { mount };
})();
