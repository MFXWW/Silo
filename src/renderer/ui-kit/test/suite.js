/* sui 键盘回归测试：在真实 DOM 上派发 KeyboardEvent */
(function () {
  'use strict';

  const Sui = window.Sui;
  const sandbox = document.getElementById('sandbox');
  const results = [];
  const tests = [];

  function test(name, fn) { tests.push({ name: name, fn: fn }); }

  function assert(cond, msg) {
    if (!cond) throw new Error(msg || '断言失败');
  }

  function assertEq(actual, expected, msg) {
    if (actual !== expected) {
      throw new Error((msg ? msg + '：' : '') + '期望 ' + JSON.stringify(expected) + '，实际 ' + JSON.stringify(actual));
    }
  }

  function key(el, k, mods) {
    const init = Object.assign({ key: k, bubbles: true, cancelable: true }, mods || {});
    const target = el || document.activeElement || document.body;
    target.dispatchEvent(new KeyboardEvent('keydown', init));
  }

  function mount(html) {
    sandbox.innerHTML = html;
    return sandbox.firstElementChild;
  }

  function cleanup() {
    if (document.activeElement && document.activeElement.blur) {
      try { document.activeElement.blur(); } catch (_) { /* noop */ }
    }
    Array.prototype.forEach.call(document.querySelectorAll('.sui-backdrop, .sui-toasts'), function (el) {
      el.parentNode && el.parentNode.removeChild(el);
    });
    sandbox.innerHTML = '';
  }

  // ---------------- 组合键 ----------------

  test('keys：组合键规范化与事件匹配', function () {
    assertEq(Sui.keys.normalizeSpec('Ctrl+Shift+K'), 'ctrl+shift+k');
    assertEq(Sui.keys.normalizeSpec('Shift+Ctrl+K'), 'ctrl+shift+k');
    assertEq(Sui.keys.normalizeSpec('Esc'), 'escape');
    assertEq(Sui.keys.normalizeSpec('Space'), 'space');
    assertEq(Sui.keys.normalizeSpec('Ctrl+ArrowDown'), 'ctrl+arrowdown');

    const e = new KeyboardEvent('keydown', { key: 'K', ctrlKey: true, shiftKey: true });
    assertEq(Sui.keys.specFromEvent(e), 'ctrl+shift+k');
    assert(Sui.keys.matches(e, 'ctrl+shift+k'), 'matches 应命中');
    assert(!Sui.keys.matches(e, 'ctrl+k'), '缺 Shift 不应命中');
  });

  test('keys：吸收层遮蔽下层快捷键', function () {
    const hits = [];
    const bottom = Sui.keys.layer({ map: { x: function () { hits.push('bottom'); } } });
    const top = Sui.keys.layer({ absorb: true });

    key(document.body, 'x');
    assertEq(hits.length, 0, '被吸收层挡住');

    top.dispose();
    key(document.body, 'x');
    assertEq(hits.length, 1, '放行后触发');

    bottom.dispose();
  });

  // ---------------- roving ----------------

  test('roving：方向键移动、循环、唯一 Tab 停靠点', function () {
    const ul = mount('<ul id="rv"><li data-sui-item tabindex="0">Apple</li><li data-sui-item>Banana</li><li data-sui-item>Cherry</li></ul>');
    const rv = Sui.roving({ container: ul, item: '[data-sui-item]' });
    const items = rv.getItems();

    assertEq(items.length, 3);
    assertEq(items.filter(function (el) { return el.tabIndex === 0; }).length, 1, '只有一个 tabindex=0');

    items[0].focus();
    key(items[0], 'ArrowDown');
    assertEq(document.activeElement, items[1], '↓ 到第二项');

    key(items[1], 'End');
    assertEq(document.activeElement, items[2], 'End 到末项');

    key(items[2], 'ArrowDown');
    assertEq(document.activeElement, items[0], '循环回第一项');

    key(items[0], 'ArrowUp');
    assertEq(document.activeElement, items[2], '↑ 从第一项绕到末项');

    rv.destroy();
  });

  test('roving：typeahead 按字母跳转', function () {
    const ul = mount('<ul id="rv2"><li data-sui-item tabindex="0">Apple</li><li data-sui-item>Banana</li><li data-sui-item>Cherry</li></ul>');
    const rv = Sui.roving({ container: ul, item: '[data-sui-item]' });
    const items = rv.getItems();

    items[0].focus();
    key(items[0], 'c');
    assertEq(document.activeElement, items[2], '按 c 跳到 Cherry');

    key(items[2], 'a');
    assertEq(document.activeElement, items[0], '按 a 绕回 Apple');

    rv.destroy();
  });

  // ---------------- Listbox ----------------

  test('listbox：Space 多选、Shift+↓ 范围、Ctrl+A 全选', function () {
    const ul = mount(
      '<ul id="lb">' +
        '<li class="sui-option" data-value="a">Apple</li>' +
        '<li class="sui-option" data-value="b">Banana</li>' +
        '<li class="sui-option" data-value="c">Cherry</li>' +
      '</ul>'
    );
    let last = null;
    const lb = Sui.listbox(ul, { multi: true, onSelect: function (values) { last = values; } });

    lb.focus(0);
    key(document.activeElement, ' ');
    assertEq(lb.getValues().join(), 'a', 'Space 选中第一项');

    key(document.activeElement, 'ArrowDown', { shiftKey: true });
    assertEq(lb.getValues().join(), 'a,b', 'Shift+↓ 扩选');

    key(document.activeElement, 'a', { ctrlKey: true });
    assertEq(lb.getValues().join(), 'a,b,c', 'Ctrl+A 全选');
    assertEq(last.length, 3, 'onSelect 收到全部值');

    lb.destroy();
  });

  test('listbox：单选 Enter 激活', function () {
    const ul = mount('<ul id="lb2"><li class="sui-option" data-value="x">One</li><li class="sui-option" data-value="y">Two</li></ul>');
    let activated = '';
    const lb = Sui.listbox(ul, {
      onSelect: function () {},
      onActivate: function (value) { activated = value; }
    });
    lb.focus(1);
    key(document.activeElement, 'Enter');
    assertEq(activated, 'y', 'Enter 激活第二项');
    assertEq(lb.getValues().join(), 'y', '并同步选中');
    lb.destroy();
  });

  test('listbox：鼠标点击单选不递归、选中正确', function () {
    const ul = mount('<ul id="lb3"><li class="sui-option">One</li><li class="sui-option">Two</li></ul>');
    const lb = Sui.listbox(ul);
    ul.children[1].click();
    assertEq(lb.getSelection().join(), '1', '点击第二项后选中索引为 1');
    assertEq(ul.children[1].getAttribute('aria-selected'), 'true');
    lb.destroy();
  });

  // ---------------- Tabs ----------------

  test('tabs：←→ 自动激活并同步面板', function () {
    mount(
      '<div id="tl">' +
        '<button class="sui-tab" id="ta" aria-controls="pa" aria-selected="true">A</button>' +
        '<button class="sui-tab" id="tb" aria-controls="pb" aria-selected="false">B</button>' +
      '</div><div id="pa">pa</div><div id="pb" hidden>pb</div>'
    );
    const tl = document.getElementById('tl');
    const tabs = Sui.tabs(tl);
    const ta = document.getElementById('ta');

    ta.focus();
    key(ta, 'ArrowRight');
    assertEq(tabs.getIndex(), 1, '索引到 1');
    assertEq(document.getElementById('tb').getAttribute('aria-selected'), 'true');
    assertEq(document.getElementById('pb').hidden, false, '面板 B 显示');
    assertEq(document.getElementById('pa').hidden, true, '面板 A 隐藏');
    assertEq(document.activeElement, document.getElementById('tb'), '焦点跟随');

    key(document.activeElement, 'Home');
    assertEq(tabs.getIndex(), 0, 'Home 回第一个');
    tabs.destroy();
  });

  // ---------------- Tree ----------------

  test('tree：← 折叠、→ 展开、↑↓ 只在可见项间移动', function () {
    const root = mount(
      '<ul id="tr" role="tree">' +
        '<li role="treeitem" aria-expanded="true"><span class="sui-tree-label">src</span>' +
          '<ul role="group"><li role="treeitem"><span class="sui-tree-label">a.js</span></li></ul>' +
        '</li>' +
        '<li role="treeitem"><span class="sui-tree-label">README</span></li>' +
      '</ul>'
    );
    const tree = Sui.tree(root);
    const src = root.querySelector('[role="treeitem"]');
    const readme = root.querySelectorAll('[role="treeitem"]')[2];

    src.focus();
    key(src, 'ArrowLeft');
    assertEq(src.getAttribute('aria-expanded'), 'false', '← 折叠');

    key(src, 'ArrowDown');
    assertEq(document.activeElement, readme, '折叠后 ↓ 直达 README');

    key(document.activeElement, 'ArrowUp');
    assertEq(document.activeElement, src, '↑ 回到 src');

    key(src, 'ArrowRight');
    assertEq(src.getAttribute('aria-expanded'), 'true', '→ 展开');

    tree.destroy();
  });

  test('tree：* 展开同级全部', function () {
    const root = mount(
      '<ul id="tr2" role="tree">' +
        '<li role="treeitem" aria-expanded="false"><span>a</span><ul role="group"><li role="treeitem"><span>a1</span></li></ul></li>' +
        '<li role="treeitem" aria-expanded="false"><span>b</span><ul role="group"><li role="treeitem"><span>b1</span></li></ul></li>' +
      '</ul>'
    );
    const tree = Sui.tree(root);
    const first = root.querySelector('[role="treeitem"]');
    first.focus();
    key(first, '*');
    assertEq(first.getAttribute('aria-expanded'), 'true');
    assertEq(root.querySelectorAll('[role="treeitem"]')[2].getAttribute('aria-expanded'), 'true');
    tree.destroy();
  });

  // ---------------- Grid ----------------

  test('grid：二维移动、Home/End、Tab 逐单元格', function () {
    const table = mount(
      '<table id="g"><thead><tr><th>H1</th><th>H2</th></tr></thead>' +
      '<tbody><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></tbody></table>'
    );
    const grid = Sui.grid(table);

    grid.focusCell(0, 0);
    assertEq(document.activeElement.textContent, 'H1');

    key(document.activeElement, 'ArrowRight');
    assertEq(document.activeElement.textContent, 'H2', '→ 到第二列');

    key(document.activeElement, 'ArrowDown');
    assertEq(document.activeElement.textContent, 'b', '↓ 到第二行');

    key(document.activeElement, 'End');
    assertEq(document.activeElement.textContent, 'b', 'End 停在行末');

    key(document.activeElement, 'Tab');
    assertEq(document.activeElement.textContent, 'c', 'Tab 到下一行首单元格');

    key(document.activeElement, 'ArrowLeft');
    key(document.activeElement, 'ArrowLeft');
    assertEq(document.activeElement.textContent, 'c', '左边界不越界');

    key(document.activeElement, ' ');
    assertEq(document.querySelectorAll('tbody tr')[1].getAttribute('aria-selected'), 'true', 'Space 选中整行');

    grid.destroy();
  });

  test('grid：Enter 进入编辑，Esc 取消', function () {
    const table = mount(
      '<table id="g2"><tbody><tr><td data-sui-editable>旧值</td><td>固定</td></tr></tbody></table>'
    );
    const grid = Sui.grid(table, { editable: true });
    grid.focusCell(0, 0);
    key(document.activeElement, 'Enter');

    const input = table.querySelector('td input');
    assert(input, '出现编辑框');
    input.value = '新值';
    key(input, 'Escape');
    assertEq(table.querySelector('td').textContent, '旧值', 'Esc 还原');

    grid.focusCell(0, 0);
    key(document.activeElement, 'Enter');
    const input2 = table.querySelector('td input');
    input2.value = '新值';
    key(input2, 'Enter');
    assertEq(table.querySelector('td').textContent, '新值', 'Enter 提交');
    grid.destroy();
  });

  // ---------------- Dialog ----------------

  test('dialog：焦点进入、Tab 循环、Esc 关闭并归还焦点', function () {
    const opener = document.createElement('button');
    opener.textContent = 'opener';
    sandbox.appendChild(opener);
    opener.focus();

    const d = Sui.dialog({
      title: '确认',
      content: '内容',
      buttons: [{ text: '取消', value: 'cancel' }, { text: '确定', kind: 'primary', value: 'ok' }],
      onClose: null
    });
    try {
      d.open();

      assert(d.el.contains(document.activeElement), '焦点进入对话框');
      assertEq(document.body.querySelectorAll('.sui-backdrop').length, 1, '存在遮罩');

      const focusables = Sui.focus.focusables(d.el);
      assert(focusables.length >= 3, '至少三个可聚焦元素');

      focusables[focusables.length - 1].focus();
      key(document.activeElement, 'Tab');
      assertEq(document.activeElement, focusables[0], 'Tab 从末项回到首项');

      key(document.activeElement, 'Escape');
      assertEq(d.isOpen(), false, 'Esc 关闭');
      assertEq(document.body.querySelectorAll('.sui-backdrop').length, 0, '遮罩移除');
      assertEq(document.activeElement, opener, '焦点归还 opener');
    } finally {
      d.destroy();
    }
  });

  test('dialog：Enter 触发默认按钮', function () {
    let closed = '';
    const d = Sui.dialog({
      title: 'T',
      content: 'C',
      buttons: [{ text: '取消', value: 'cancel' }, { text: '确定', kind: 'primary', value: 'ok' }],
      onClose: function (v) { closed = v; }
    });
    try {
      d.open();
      d.el.focus();
      key(d.el, 'Enter');
      assertEq(closed, 'ok', 'Enter 命中主按钮并关闭');
    } finally {
      d.destroy();
    }
  });

  // ---------------- Combobox ----------------

  test('combobox：输入过滤、Enter 选中、Esc 关闭', function () {
    mount(
      '<div><input id="ci"><ul id="cl" hidden>' +
        '<li class="sui-option" data-value="rust">Rust</li>' +
        '<li class="sui-option" data-value="python">Python</li>' +
      '</ul></div>'
    );
    const input = document.getElementById('ci');
    const combo = Sui.combobox(input, { list: '#cl' });
    const list = document.getElementById('cl');

    input.focus();
    input.value = 'ru';
    input.dispatchEvent(new Event('input', { bubbles: true }));
    assertEq(list.hidden, false, '输入后展开');
    assertEq(input.getAttribute('aria-expanded'), 'true');

    const visible = Array.prototype.slice.call(list.querySelectorAll('.sui-option')).filter(function (el) { return !el.hidden; });
    assertEq(visible.length, 1, '只剩 Rust');

    key(input, 'Enter');
    assertEq(input.value, 'Rust', 'Enter 选中');
    assertEq(list.hidden, true, '选中后收起');

    input.value = '';
    input.dispatchEvent(new Event('input', { bubbles: true }));
    key(input, 'Escape');
    assertEq(list.hidden, true, 'Esc 收起');

    combo.destroy();
  });

  // ---------------- Controls ----------------

  test('checkbox / switch：Space 与 Enter 都能切换', function () {
    const box = mount('<div id="cb" class="sui-check" role="checkbox" aria-checked="false" tabindex="0"><span class="sui-box"></span>勾选</div>');
    const cb = Sui.checkbox(box);
    box.focus();
    key(box, ' ');
    assertEq(cb.getChecked(), true, 'Space 打开');
    key(box, 'Enter');
    assertEq(cb.getChecked(), false, 'Enter 关闭');
    cb.destroy();

    sandbox.innerHTML = '<div id="sw" class="sui-switch" role="switch" aria-checked="false" tabindex="0"><span class="sui-track"></span>开关</div>';
    const swEl = document.getElementById('sw');
    const sw = Sui.switch(swEl);
    swEl.focus();
    key(swEl, ' ');
    assertEq(sw.getChecked(), true, 'Space 打开开关');
    sw.destroy();
  });

  test('radiogroup：方向键移动并选中，Tab 停靠点唯一', function () {
    const root = mount(
      '<div id="rg" role="radiogroup">' +
        '<div class="sui-radio" role="radio" aria-checked="true">紧凑</div>' +
        '<div class="sui-radio" role="radio" aria-checked="false">标准</div>' +
        '<div class="sui-radio" role="radio" aria-checked="false">宽松</div>' +
      '</div>'
    );
    const rg = Sui.radiogroup(root);
    const radios = Array.prototype.slice.call(root.querySelectorAll('[role="radio"]'));

    assertEq(radios.filter(function (el) { return el.tabIndex === 0; }).length, 1, '唯一 Tab 停靠点');

    radios[0].focus();
    key(radios[0], 'ArrowDown');
    assertEq(rg.getIndex(), 1, '↓ 选中第二项');
    assertEq(document.activeElement, radios[1]);
    assertEq(radios[1].getAttribute('aria-checked'), 'true');

    key(radios[1], 'ArrowUp');
    assertEq(rg.getIndex(), 0, '↑ 回到第一项');
    rg.destroy();
  });

  test('slider：Home/End/方向键/Shift 大步', function () {
    const el = mount('<div id="sl"></div>');
    const sl = Sui.slider(el, { min: 0, max: 100, value: 50, step: 5 });

    el.focus();
    key(el, 'Home');
    assertEq(sl.getValue(), 0, 'Home 到最小');

    key(el, 'End');
    assertEq(sl.getValue(), 100, 'End 到最大');

    key(el, 'ArrowLeft');
    assertEq(sl.getValue(), 95, '← 减一步');

    key(el, 'ArrowLeft', { shiftKey: true });
    assertEq(sl.getValue(), 45, 'Shift+← 减十步');

    key(el, 'PageDown');
    assertEq(sl.getValue(), 0, 'PageDown 夹到下限');

    assertEq(el.getAttribute('aria-valuenow'), '0');
    sl.destroy();
  });

  // ---------------- Accordion / Splitter ----------------

  test('accordion：↑↓ 换标题、Space 切换、single 模式互斥', function () {
    const root = mount(
      '<div id="ac">' +
        '<button class="sui-acc-header" aria-expanded="true" aria-controls="p1">一</button>' +
        '<div id="p1">p1</div>' +
        '<button class="sui-acc-header" aria-expanded="false" aria-controls="p2">二</button>' +
        '<div id="p2" hidden>p2</div>' +
      '</div>'
    );
    const headers = root.querySelectorAll('.sui-acc-header');
    Sui.accordion(root, { single: true });

    headers[0].focus();
    key(headers[0], 'ArrowDown');
    assertEq(document.activeElement, headers[1], '↓ 到第二个标题');

    key(headers[1], ' ');
    assertEq(headers[1].getAttribute('aria-expanded'), 'true', 'Space 展开');
    assertEq(headers[0].getAttribute('aria-expanded'), 'false', 'single 模式关闭其他');
    assertEq(document.getElementById('p2').hidden, false);
  });

  test('splitter：←→ 调整、Home/End 极值', function () {
    const host = mount(
      '<div class="sui-split" style="width:600px;height:120px">' +
        '<div id="paneA" data-pane style="width:240px"></div>' +
        '<div id="sp" class="sui-splitter"></div>' +
        '<div data-pane></div>' +
      '</div>'
    );
    const el = document.getElementById('sp');
    const pane = document.getElementById('paneA');
    const sp = Sui.splitter(el, { pane: pane, min: 120, value: 240, step: 12 });

    el.focus();
    key(el, 'ArrowRight');
    assertEq(sp.getSize(), 252, '→ 变宽 12px');

    key(el, 'Home');
    assertEq(sp.getSize(), 120, 'Home 到最小');

    key(el, 'End');
    assert(sp.getSize() > 300, 'End 到最大');

    sp.destroy();
  });

  test('palette：过滤、Enter 执行、Esc 关闭', function () {
    let ran = '';
    const p = Sui.palette({
      hotkey: false,
      items: [
        { id: 'a', label: '新任务' },
        { id: 'b', label: '打开设置' },
        { id: 'c', label: '切换主题' }
      ],
      onRun: function (item) { ran = item.id; }
    });

    p.open();
    const input = p.el.querySelector('.sui-palette-input');
    input.value = '设置';
    input.dispatchEvent(new Event('input', { bubbles: true }));

    const opt = p.el.querySelectorAll('[role="option"]');
    assertEq(opt.length, 1, '只剩一项');

    key(input, 'Enter');
    assertEq(ran, 'b', 'Enter 执行过滤后的项');
    assertEq(p.isOpen(), false, '执行后关闭');

    p.open();
    key(p.el.querySelector('.sui-palette-input'), 'Escape');
    assertEq(p.isOpen(), false, 'Esc 关闭');

    p.destroy();
    assertEq(document.querySelectorAll('.sui-backdrop').length, 0, '遮罩清理干净');
  });

  // ---------------- ControlGroup ----------------

  test('group：↑↓ 依次移动并选中，Tab 停靠点唯一', function () {
    const root = mount(
      '<div id="gr">' +
        '<div data-sui-item>一</div>' +
        '<div data-sui-item>二</div>' +
        '<div data-sui-item>三</div>' +
      '</div>'
    );
    const gr = Sui.group(root);
    const items = Array.prototype.slice.call(root.querySelectorAll('[data-sui-item]'));

    assert(root.classList.contains('sui-group'), '补上排布类名');
    assertEq(items.filter(function (el) { return el.tabIndex === 0; }).length, 1, '唯一 Tab 停靠点');

    items[0].focus();
    key(items[0], 'ArrowDown');
    assertEq(document.activeElement, items[1], '↓ 到第二项');
    assertEq(gr.getSelection().join(), '1', '选中跟随焦点');
    assertEq(items[1].getAttribute('data-sui-selected'), 'true');

    key(items[1], 'End');
    assertEq(gr.getSelection().join(), '2', 'End 选中末项');

    key(items[2], 'ArrowDown');
    assertEq(document.activeElement, items[0], '循环回第一项');
    assertEq(gr.getSelection().join(), '0', '选中随循环更新');

    gr.destroy();
  });

  test('group：多选 Shift 范围、Ctrl 只移焦点', function () {
    const root = mount(
      '<div id="gr2">' +
        '<div data-sui-item>A</div>' +
        '<div data-sui-item>B</div>' +
        '<div data-sui-item>C</div>' +
        '<div data-sui-item>D</div>' +
      '</div>'
    );
    const gr = Sui.group(root, { multi: true });
    const items = Array.prototype.slice.call(root.querySelectorAll('[data-sui-item]'));

    items[0].focus();
    key(items[0], 'ArrowDown');
    assertEq(gr.getSelection().join(), '1', '普通 ↓ 单选式移动');

    key(items[1], 'ArrowDown', { shiftKey: true });
    assertEq(gr.getSelection().join(), '1,2', 'Shift+↓ 扩选');

    key(items[2], 'ArrowDown', { shiftKey: true });
    assertEq(gr.getSelection().join(), '1,2,3', '范围继续扩展');

    key(items[3], 'ArrowUp', { ctrlKey: true });
    assertEq(gr.getSelection().join(), '1,2,3', 'Ctrl+↑ 只移焦点');
    assertEq(document.activeElement, items[2], '焦点已到第三项');

    gr.destroy();
  });

  test('group：点击选中、输入框内方向键不被拦截', function () {
    const root = mount(
      '<div id="gr3">' +
        '<div data-sui-item id="g31">A</div>' +
        '<div data-sui-item><input id="g3n" value="x"></div>' +
        '<div data-sui-item id="g33">C</div>' +
      '</div>'
    );
    const gr = Sui.group(root, { selectable: true });

    document.getElementById('g33').click();
    assertEq(gr.getSelection().join(), '2', '点击第三项后选中');

    const input = document.getElementById('g3n');
    input.focus();
    key(input, 'ArrowDown');
    assertEq(document.activeElement, input, '输入框内 ↓ 保留给输入框');
    assertEq(gr.getSelection().join(), '2', '选择不变');

    gr.destroy();
  });

  // ---------------- 运行 ----------------

  function render() {
    const failed = results.filter(function (r) { return !r.ok; });
    const summary = document.getElementById('summary');
    summary.textContent = '通过 ' + (results.length - failed.length) + ' / ' + results.length +
      (failed.length ? '（失败 ' + failed.length + '）' : ' · 全部通过');
    summary.className = failed.length ? 'bad' : 'ok';

    const ul = document.getElementById('results');
    ul.innerHTML = '';
    results.forEach(function (r) {
      const li = document.createElement('li');
      li.className = r.ok ? 'pass' : 'fail';
      const tag = document.createElement('span');
      tag.className = 'tag';
      tag.textContent = r.ok ? 'PASS' : 'FAIL';
      const name = document.createElement('span');
      name.textContent = r.name;
      li.appendChild(tag);
      li.appendChild(name);
      if (!r.ok) {
        const err = document.createElement('span');
        err.className = 'err';
        err.textContent = '— ' + r.error;
        li.appendChild(err);
      }
      ul.appendChild(li);
    });
  }

  (async function run() {
    for (let i = 0; i < tests.length; i++) {
      cleanup();
      try {
        await tests[i].fn();
        results.push({ name: tests[i].name, ok: true });
      } catch (e) {
        results.push({ name: tests[i].name, ok: false, error: e && e.message ? e.message : String(e) });
      }
      render();
    }
    cleanup();
    const failed = results.filter(function (r) { return !r.ok; });
    window.__suiTest = {
      total: results.length,
      passed: results.length - failed.length,
      failed: failed.length,
      results: results
    };
  })();
})();
