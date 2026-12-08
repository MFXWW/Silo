(function () {
  'use strict';

  const Sui = window.Sui;
  const $ = function (sel, root) { return (root || document).querySelector(sel); };
  const $$ = function (sel, root) { return Array.prototype.slice.call((root || document).querySelectorAll(sel)); };

  const logEl = $('#demoLog');
  function log(msg) {
    const line = document.createElement('div');
    line.textContent = new Date().toLocaleTimeString() + ' · ' + msg;
    logEl.prepend(line);
    while (logEl.children.length > 8) logEl.lastChild.remove();
  }

  // ---------- 键盘模式徽标 ----------
  document.addEventListener('keydown', function () {
    $('#kbBadge').textContent = '键盘模式：是';
    $('#kbBadge').style.color = 'var(--primary)';
  }, true);
  document.addEventListener('mousedown', function () {
    $('#kbBadge').textContent = '键盘模式：否';
    $('#kbBadge').style.color = '';
  }, true);

  $('#btnTheme').addEventListener('click', function () {
    const html = document.documentElement;
    html.dataset.theme = html.dataset.theme === 'dark' ? 'light' : 'dark';
    log('主题 → ' + html.dataset.theme);
  });

  // ---------- Toolbar ----------
  $('#demoToolbar').innerHTML =
    '<div class="sui-toolbar" role="toolbar" aria-label="编辑工具">' +
      '<button type="button" data-sui-item>加粗</button>' +
      '<button type="button" data-sui-item>斜体</button>' +
      '<button type="button" data-sui-item>下划线</button>' +
      '<span class="sui-toolbar-sep" role="separator"></span>' +
      '<button type="button" data-sui-item>左对齐</button>' +
      '<button type="button" data-sui-item>居中</button>' +
      '<button type="button" data-sui-item>右对齐</button>' +
    '</div>';

  Sui.toolbar($('#demoToolbar .sui-toolbar'), { label: '编辑工具' });
  $$('#demoToolbar [data-sui-item]').forEach(function (btn) {
    btn.addEventListener('click', function () {
      const on = btn.getAttribute('aria-pressed') === 'true';
      btn.setAttribute('aria-pressed', on ? 'false' : 'true');
      log('toolbar：' + btn.textContent + ' → ' + (!on ? '开' : '关'));
    });
  });

  // ---------- Listbox ----------
  const fruits = ['Apple', 'Banana', 'Cherry', 'Date', 'Elderberry', 'Fig'];
  $('#demoList').innerHTML = fruits.map(function (f) {
    return '<li class="sui-option" data-value="' + f.toLowerCase() + '">' + f + '</li>';
  }).join('');
  $('#demoMulti').innerHTML = fruits.map(function (f) {
    return '<li class="sui-option" data-value="' + f.toLowerCase() + '">' + f + '</li>';
  }).join('');

  Sui.listbox($('#demoList'), {
    label: '单选水果',
    onSelect: function (values) {
      $('#demoListOut').textContent = '单选：' + (values[0] || '—');
      log('listbox 单选：' + values.join(','));
    },
    onActivate: function (value) { log('listbox 激活：' + value); }
  });

  Sui.listbox($('#demoMulti'), {
    multi: true,
    label: '多选水果',
    onSelect: function (values) {
      $('#demoMultiOut').textContent = '多选：' + (values.join(', ') || '—');
      log('listbox 多选：' + values.join(','));
    }
  });

  // ---------- ControlGroup ----------
  $('#demoGroup').innerHTML =
    '<button type="button" class="sui-btn" data-sui-item>新建任务<span class="sui-menu-hint">Ctrl N</span></button>' +
    '<button type="button" class="sui-btn" data-sui-item>搜索会话<span class="sui-menu-hint">Ctrl F</span></button>' +
    '<button type="button" class="sui-btn" data-sui-item>打开设置<span class="sui-menu-hint">Ctrl ,</span></button>' +
    '<div class="sui-switch" role="switch" aria-checked="false" data-sui-item>' +
      '<span class="sui-track" aria-hidden="true"></span>自动批准' +
    '</div>';

  $('#demoGroupMulti').innerHTML =
    ['计划', '进度', '日志', '预览'].map(function (label) {
      return '<div class="sui-group-item" data-sui-item style="padding:4px 8px">' + label + '</div>';
    }).join('');

  Sui.switch($('#demoGroup [role="switch"]'), {
    onChange: function (on) { log('group 内 switch → ' + on); }
  });

  Sui.group($('#demoGroup'), {
    label: '快速操作',
    onChange: function (indices, els) {
      $('#demoGroupOut').textContent = '单选：' + (els.map(function (el) { return el.textContent.trim(); }).join(' / ') || '—');
      log('group 单选：' + indices.join(','));
    }
  });

  Sui.group($('#demoGroupMulti'), {
    label: '多选视图',
    multi: true,
    onChange: function (indices, els) {
      log('group 多选：' + indices.join(',') + '（' + els.length + ' 项）');
    }
  });

  // ---------- Menubar ----------
  $('#demoMenubar').innerHTML =
    '<div class="sui-menubar" role="menubar" aria-label="主菜单">' +
      '<button type="button" role="menuitem" data-menu="file" aria-expanded="false">文件</button>' +
      '<button type="button" role="menuitem" data-menu="edit" aria-expanded="false">编辑</button>' +
    '</div>';

  $('#demoMenus').innerHTML =
    '<div class="sui-menu" role="menu" data-sui-menu="file" hidden>' +
      '<button type="button" role="menuitem" class="sui-menu-item">新建任务<span class="sui-menu-hint">Ctrl N</span></button>' +
      '<button type="button" role="menuitem" class="sui-menu-item">打开…<span class="sui-menu-hint">Ctrl O</span></button>' +
      '<div role="separator" class="sui-menu-sep"></div>' +
      '<button type="button" role="menuitem" class="sui-menu-item" aria-haspopup="true" data-menu="recent">最近打开<span class="sui-menu-arrow">›</span></button>' +
      '<button type="button" role="menuitem" class="sui-menu-item">退出</button>' +
    '</div>' +
    '<div class="sui-menu" role="menu" data-sui-menu="edit" hidden>' +
      '<button type="button" role="menuitem" class="sui-menu-item">撤销<span class="sui-menu-hint">Ctrl Z</span></button>' +
      '<button type="button" role="menuitem" class="sui-menu-item">重做<span class="sui-menu-hint">Ctrl Y</span></button>' +
      '<div role="separator" class="sui-menu-sep"></div>' +
      '<button type="button" role="menuitem" class="sui-menu-item" aria-disabled="true">查找（不可用）</button>' +
    '</div>' +
    '<div class="sui-menu" role="menu" data-sui-menu="recent" hidden>' +
      '<button type="button" role="menuitem" class="sui-menu-item">docs/next-phase-plan.md</button>' +
      '<button type="button" role="menuitem" class="sui-menu-item">src/renderer/app.js</button>' +
      '<button type="button" role="menuitem" class="sui-menu-item">src/ui-kit/README.md</button>' +
    '</div>';

  const menubar = Sui.menubar($('#demoMenubar .sui-menubar'), {
    onCommand: function (item) { log('菜单命令：' + item.textContent.trim()); }
  });

  // ---------- Tabs ----------
  $('#demoTabs').innerHTML =
    '<div class="sui-tabs" role="tablist" aria-label="视图">' +
      '<button type="button" class="sui-tab" id="tab1" aria-controls="panel1" aria-selected="true">概览</button>' +
      '<button type="button" class="sui-tab" id="tab2" aria-controls="panel2" aria-selected="false">日志</button>' +
      '<button type="button" class="sui-tab" id="tab3" aria-controls="panel3" aria-selected="false">设置</button>' +
    '</div>';

  $('#demoTabPanels').innerHTML =
    '<div class="sui-tabpanel" id="panel1" role="tabpanel">概览面板：方向键切换标签页，面板显隐自动同步。</div>' +
    '<div class="sui-tabpanel" id="panel2" role="tabpanel" hidden>日志面板：Home / End 可跳到首尾标签。</div>' +
    '<div class="sui-tabpanel" id="panel3" role="tabpanel" hidden>设置面板：激活状态写入 aria-selected。</div>';

  Sui.tabs($('#demoTabs .sui-tabs'), {
    label: '视图',
    onChange: function (i) { log('tab → ' + i); }
  });

  // ---------- Tree ----------
  $('#demoTreeHost').innerHTML =
    '<ul class="sui-tree" role="tree" aria-label="项目文件">' +
      '<li role="treeitem" aria-expanded="true">' +
        '<span class="sui-tree-toggle" aria-hidden="true">▸</span><span class="sui-tree-label">src</span>' +
        '<ul role="group">' +
          '<li role="treeitem" aria-expanded="false">' +
            '<span class="sui-tree-toggle" aria-hidden="true">▸</span><span class="sui-tree-label">renderer</span>' +
            '<ul role="group">' +
              '<li role="treeitem"><span class="sui-tree-leaf"></span><span class="sui-tree-label">app.js</span></li>' +
              '<li role="treeitem"><span class="sui-tree-leaf"></span><span class="sui-tree-label">styles.css</span></li>' +
            '</ul>' +
          '</li>' +
          '<li role="treeitem" aria-expanded="false">' +
            '<span class="sui-tree-toggle" aria-hidden="true">▸</span><span class="sui-tree-label">ui-kit</span>' +
            '<ul role="group">' +
              '<li role="treeitem"><span class="sui-tree-leaf"></span><span class="sui-tree-label">sui.css</span></li>' +
              '<li role="treeitem"><span class="sui-tree-leaf"></span><span class="sui-tree-label">dist</span></li>' +
            '</ul>' +
          '</li>' +
        '</ul>' +
      '</li>' +
      '<li role="treeitem" aria-expanded="false">' +
        '<span class="sui-tree-toggle" aria-hidden="true">▸</span><span class="sui-tree-label">docs</span>' +
        '<ul role="group">' +
          '<li role="treeitem"><span class="sui-tree-leaf"></span><span class="sui-tree-label">next-phase-plan.md</span></li>' +
        '</ul>' +
      '</li>' +
      '<li role="treeitem"><span class="sui-tree-leaf"></span><span class="sui-tree-label">README.md</span></li>' +
    '</ul>';

  Sui.tree($('#demoTreeHost .sui-tree'), {
    label: '项目文件',
    onActivate: function (li) {
      const label = li.querySelector('.sui-tree-label');
      log('tree：' + (label ? label.textContent : li.textContent.trim()));
    }
  });

  // ---------- DataGrid ----------
  const rowsData = [
    ['修复启动闪烁', '进行中', 'MFXWW', '12-08 10:20'],
    ['键盘导航库', '进行中', 'MFXWW', '12-08 11:02'],
    ['预览面板', '完成', 'MFXWW', '12-07 18:40'],
    ['审批闸门', '完成', 'MFXWW', '12-07 15:12'],
    ['会话搜索', '待办', 'MFXWW', '12-06 09:31']
  ];
  $('#demoGridHost').innerHTML =
    '<table class="sui-grid" aria-label="任务表">' +
      '<thead><tr><th>任务</th><th>状态</th><th>负责人</th><th>更新时间</th></tr></thead>' +
      '<tbody>' +
        rowsData.map(function (row) {
          return '<tr>' + row.map(function (cell, i) {
            return '<td' + (i === 0 ? ' data-sui-editable' : '') + '>' + cell + '</td>';
          }).join('') + '</tr>';
        }).join('') +
      '</tbody>' +
    '</table>';

  Sui.grid($('#demoGridHost .sui-grid'), {
    editable: true,
    pageSize: 3,
    onActivate: function (cell, r, c) { log('grid 激活：(' + r + ',' + c + ') ' + cell.textContent); },
    onEdit: function (cell, value, r, c) { log('grid 编辑：(' + r + ',' + c + ') → ' + value); }
  });

  // ---------- Dialog ----------
  const dlg = Sui.dialog({
    title: '删除这个任务？',
    content: '此操作不可撤销。焦点已进入对话框：Tab 在按钮间循环，Enter 触发默认按钮，Esc 取消。',
    buttons: [
      { text: '取消', value: 'cancel' },
      { text: '删除', kind: 'primary', value: 'ok', onClick: function () { log('dialog 确认删除'); } }
    ],
    onClose: function (value) { log('dialog 关闭：' + value); }
  });
  $('#btnDialog').addEventListener('click', function () { dlg.open(); });

  // ---------- Combobox ----------
  $('#demoComboHost').innerHTML =
    '<div class="sui-combobox">' +
      '<input id="demoCombo" class="sui-input" placeholder="选择语言…" aria-expanded="false">' +
      '<ul id="demoComboList" hidden>' +
        ['JavaScript', 'TypeScript', 'Rust', 'Python', 'Go', 'C#', 'C++', 'Swift', 'Kotlin']
          .map(function (name) {
            return '<li class="sui-option" data-value="' + name.toLowerCase() + '">' + name + '</li>';
          }).join('') +
      '</ul>' +
    '</div>';

  Sui.combobox($('#demoCombo'), {
    list: '#demoComboList',
    label: '语言',
    onSelect: function (value, option) {
      $('#demoComboOut').textContent = '选中：' + value;
      log('combobox：' + option.textContent);
    }
  });

  // ---------- Controls ----------
  $('#demoControls').innerHTML =
    '<div class="sui-check" role="checkbox" aria-checked="false" tabindex="0" id="demoCheck">' +
      '<span class="sui-box" aria-hidden="true"></span>启用自动批准' +
    '</div>' +
    '<div class="sui-switch" role="switch" aria-checked="true" tabindex="0" id="demoSwitch">' +
      '<span class="sui-track" aria-hidden="true"></span>思考模式' +
    '</div>' +
    '<div class="sui-radiogroup" role="radiogroup" aria-label="界面密度" id="demoRadio">' +
      '<div class="sui-radio" role="radio" aria-checked="true" tabindex="0"><span class="sui-dot" aria-hidden="true"></span>紧凑</div>' +
      '<div class="sui-radio" role="radio" aria-checked="false" tabindex="-1"><span class="sui-dot" aria-hidden="true"></span>标准</div>' +
      '<div class="sui-radio" role="radio" aria-checked="false" tabindex="-1"><span class="sui-dot" aria-hidden="true"></span>宽松</div>' +
    '</div>';

  Sui.checkbox($('#demoCheck'), { onChange: function (on) { log('checkbox → ' + on); } });
  Sui.switch($('#demoSwitch'), { onChange: function (on) { log('switch → ' + on); } });
  Sui.radiogroup($('#demoRadio'), {
    onChange: function (el) { log('radio → ' + el.textContent.trim()); }
  });

  // ---------- Slider ----------
  $('#demoSliderHost').innerHTML = '<div id="demoSlider"></div>';
  Sui.slider($('#demoSlider'), {
    min: 0, max: 100, value: 40, step: 5, page: 20,
    format: function (v) { return v + '%'; },
    onChange: function (v) { $('#demoSliderOut').textContent = '值：' + v; }
  });
  $('#demoSliderOut').textContent = '值：40';

  // ---------- Accordion ----------
  $('#demoAccordionHost').innerHTML =
    '<div class="sui-accordion" id="demoAccordion">' +
      '<div class="sui-acc-item">' +
        '<button type="button" class="sui-acc-header" aria-expanded="true" aria-controls="acc1">快速开始<span class="sui-acc-chev">▸</span></button>' +
        '<div class="sui-acc-panel" id="acc1">Tab 进入标题组，↑↓ 换标题，Space 展开或收起。</div>' +
      '</div>' +
      '<div class="sui-acc-item">' +
        '<button type="button" class="sui-acc-header" aria-expanded="false" aria-controls="acc2">键盘约定<span class="sui-acc-chev">▸</span></button>' +
        '<div class="sui-acc-panel" id="acc2" hidden>方向键只在组内移动，Tab 负责离开整组。</div>' +
      '</div>' +
      '<div class="sui-acc-item">' +
        '<button type="button" class="sui-acc-header" aria-expanded="false" aria-controls="acc3">组合使用<span class="sui-acc-chev">▸</span></button>' +
        '<div class="sui-acc-panel" id="acc3" hidden>嵌套组件各自维护 roving tabindex，互不抢键。</div>' +
      '</div>' +
    '</div>';

  Sui.accordion($('#demoAccordion'), {
    single: true,
    onChange: function (header) { log('accordion 展开：' + header.textContent.trim()); }
  });

  // ---------- Splitter ----------
  $('#demoSplitHost').innerHTML =
    '<div data-pane id="demoPaneA">左侧面板（可调宽度）</div>' +
    '<div id="demoSplitter" class="sui-splitter" role="separator" aria-orientation="vertical" tabindex="0"></div>' +
    '<div data-pane>右侧面板</div>';

  Sui.splitter($('#demoSplitter'), {
    pane: '#demoPaneA',
    min: 120,
    value: 240,
    onChange: function (size) { log('splitter → ' + Math.round(size) + 'px'); }
  });

  // ---------- Command palette ----------
  const palette = Sui.palette({
    hotkey: 'ctrl+k',
    items: [
      { id: 'new', label: '新任务', hint: 'Ctrl N', keywords: 'new task' },
      { id: 'settings', label: '打开设置', hint: 'Ctrl ,', keywords: 'settings' },
      { id: 'theme', label: '切换主题', hint: 'Ctrl K L', keywords: 'theme dark light' },
      { id: 'preview', label: '打开预览面板', hint: 'Ctrl K C', keywords: 'preview' },
      { id: 'allowall', label: '切换 Allow All', keywords: 'approval' },
      { id: 'quit', label: '退出 Silo', keywords: 'quit exit' }
    ],
    onRun: function (item) { log('palette → ' + item.label); }
  });
  $('#btnPalette').addEventListener('click', function () { palette.open(); });

  // ---------- Toast ----------
  $('#btnToast').addEventListener('click', function () {
    Sui.toast('已保存到 data/sessions.json', { kind: 'success' });
    log('toast：已保存');
  });
  $('#btnAnnounce').addEventListener('click', function () {
    Sui.announce('已播报：任务已加入队列');
    log('announce：任务已加入队列');
  });

  log('sui v' + Sui.version + ' 初始化完成，共 ' + $$('.demo-card').length + ' 个演示区');
  window.__suiDemo = { menubar: menubar, palette: palette, dialog: dlg };
})();
