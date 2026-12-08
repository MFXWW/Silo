# sui —— Silo 键盘优先 UI 库

零依赖、无构建必需、可直接用 `file://` 加载的前端组件库，专门为 Silo 渲染层
（`file://` 协议 + CSP `script-src 'self'`，无打包工具）设计。

设计目标：**不用鼠标也能完成全部交互**。每个组件都明确了
`方向键 / Space / Enter / Tab / Shift+Tab / Home / End / Esc` 的语义，
并且组合起来时互不打架（对话框内 Tab 循环、快捷键作用域栈）。

---

## 1. 接入

Silo 的 `index.html` 里追加两行即可：

```html
<link rel="stylesheet" href="ui-kit/sui.css">
<script src="ui-kit/dist/sui.js"></script>
```

`sui.js` 是经典脚本（非 ESM），挂载 `window.Sui`，符合现有 CSP，不需要改 `script-src`。

独立页面 / demo 需要主题变量时再引入 `sui.tokens.css`（Silo 本体已有自己的 token，不用引）。

```html
<link rel="stylesheet" href="../sui.tokens.css">
<link rel="stylesheet" href="../sui.css">
```

修改 `js/*.js` 后重新生成单文件产物：

```bash
node src/renderer/ui-kit/build.mjs
```

## 2. 键盘模型

三套机制互相配合，不靠“到处 preventDefault”：

| 机制 | 作用 |
| --- | --- |
| **roving tabindex** | 一组控件只保留一个 `tabindex=0`；Tab 一次进出整组，组内用方向键移动 |
| **焦点陷阱** | 模态打开时 Tab / Shift+Tab 在容器内循环，Esc 关闭并归还焦点 |
| **快捷键作用域栈** | 上层（对话框 / 命令面板）吞掉按键后，下层全局快捷键不会误触发 |

通用约定：

- `Tab` / `Shift+Tab`：永远只负责“进出组件/区域”，不负责组件内部导航（DataGrid 例外：表内 Tab 走单元格）。
- `Enter`：**执行 / 激活 / 确认**。
- `Space`：**切换 / 勾选 / 选择**（button 上等价于 Enter）。
- `↑ ↓ ← →`：组件内部移动，语义随组件而定（列表=移动，tree=展开折叠层次，slider=增减）。
- `Home` / `End`：跳到首/末项；在 DataGrid 中 `Ctrl+Home/End` 跳整表。
- `Esc`：取消 / 关闭 / 退出编辑。
- 字母键：typeahead 前缀跳转（Listbox / Menu / Tree / Combobox）。

## 3. 组件清单与键位

| 组件 | 方向键 | Space | Enter | 其他 |
| --- | --- | --- | --- | --- |
| `button` | — | 激活 | 激活 | 原生 `<button>` 行为，库只补焦点环与 `aria-keyshortcuts` |
| `toolbar` | ←→（↑↓ 可选） | 激活当前按钮 | 激活当前按钮 | Home/End 首尾；Tab 整组进出 |
| `listbox` | ↑↓ 移动；多选时 Shift+↑↓ 扩选 | 多选=切换；单选=选中 | 选中并激活 | PgUp/PgDn；Home/End；Ctrl+A 全选；字母跳转 |
| `group`（控件组） | ↑↓ 在控件间移动并选中；多选 Shift+↑↓ 扩选；Ctrl+↑↓ 只移焦点 | 交给条目自身控件 | 交给条目自身控件 | Home/End；字母跳转；Tab 整组进出 |
| `menu` / `menubar` | ↑↓ 选项；←→ 换菜单 / 进出子菜单 | 激活 | 激活 | Esc 逐层关闭；Home/End；字母跳转；Tab 关闭菜单继续 Tab |
| `tabs` | ←→ 切换；Home/End 首尾 | 手动模式下激活 | 手动模式下激活 | 默认自动激活（可改 `activation:'manual'`） |
| `tree` | ↑↓ 移动；→ 展开/进子级；← 折叠/回父级 | 切换勾选 | 激活 | Home/End；`*` 展开同级；字母跳转 |
| `grid` | 2D 移动；Shift+方向键扩选；PgUp/PgDn 翻屏 | 切换行选 | 进入编辑/激活 | Ctrl+Home/End 四角；Tab/Shift+Tab 逐单元格；F2 编辑；Esc 退出编辑 |
| `dialog` | —（交给内部组件） | 触发聚焦按钮 | 触发默认按钮 | Tab 循环；Esc 关闭；打开时焦点落在 `[data-autofocus]` |
| `combobox` | ↓/Alt+↓ 打开；↑↓ 移动高亮 | 正常输入空格 | 选中高亮项 | Esc 关闭；Tab 接受并离开；输入即过滤 |
| `checkbox` / `switch` | — | 切换 | 切换 | — |
| `radiogroup` | 方向键移动并选中 | 选中 | 选中 | 整组一个 tab 停靠点 |
| `slider` | ←→↑↓ 步进 | — | — | PgUp/PgDn 大步；Home/End 极值；Shift ×10 |
| `accordion` | ↑↓ 在标题间移动 | 展开/收起 | 展开/收起 | Home/End |
| `splitter` | ←→ / ↑↓ 调整尺寸 | — | 恢复默认 | Home/End 到最小/最大；Shift ×4 |
| `command palette` | ↑↓ 选中结果 | 输入空格 | 执行 | Ctrl+K 呼出；Esc 关闭 |
| `toast` / `announce` | — | — | — | `role=status` / `aria-live` 播报，几秒后自动消失 |

## 4. API 速查

```js
// 创建元素
const el = Sui.h('button', { class: 'sui-btn', text: '保存', onclick: save });

// 列表
const lb = Sui.listbox(document.querySelector('#list'), {
  multi: false,
  onSelect(i, values) {},
  onActivate(i, value) {},       // Enter / 双击
});
lb.select(2); lb.getSelection(); lb.refresh(); lb.destroy();

// 垂直控件组：上下依次排版 + ↑↓ 选择条目
const g = Sui.group(document.querySelector('#quickActions'), {
  selectable: true,          // ↑↓ 换焦点时同步选中（默认开）
  multi: false,              // 多选：Shift+↑↓ 范围，Ctrl+↑↓ 只移焦点
  onChange(indices, els) {}
});
g.focus(0); g.getSelection(); g.refresh(); g.destroy();

// 菜单栏
Sui.menubar(barEl, { onCommand: (itemEl, event) => {} });

// 标签页
Sui.tabs(tablistEl, { activation: 'manual', onChange(index) {} });

// 树
Sui.tree(rootUl, { onActivate(itemEl) {} });

// 二维表格
Sui.grid(tableEl, { onActivate(cell, row, col) {}, onEdit(cell, commit) {} });

// 对话框
const d = Sui.dialog({ title: '确认', content: '继续？', buttons: [{ text:'取消' }, { text:'确定', primary:true }] });
d.open(); d.close('ok');

// 命令面板
const p = Sui.palette({ hotkey: 'ctrl+k', items: [{ id:'new', label:'新任务', run(){} }] });

// 全局快捷键（自动参与作用域栈）
const off = Sui.keys.bind(document, { 'ctrl+k': e => openK(), 'escape': e => close() });

// 焦点工具
Sui.focus.trap(dialogEl, { onEscape: () => d.close() });
Sui.focus.focusables(containerEl);
Sui.announce('已保存');   // 屏幕阅读器播报
```

所有工厂函数返回 `{ destroy() }`，可安全重复调用；重复初始化同一元素会先销毁旧实例。

## 5. 目录

```
src/renderer/ui-kit/
  sui.css            组件样式（消费 Silo 主题变量）
  sui.tokens.css     独立运行用的最小主题变量
  js/*.js            源码（按序号拼装，经典脚本共享 window.Sui）
  dist/sui.js        单文件产物（Silo 引这个）
  demo/index.html    全部组件的可视化 + 键盘试玩页
  test/index.html    浏览器内键盘回归测试
```

## 6. 在 Silo 中落地

现有渲染层只要加两行引用，不必改 CSP（经典脚本走 `script-src 'self'`）：

```html
<link rel="stylesheet" href="ui-kit/sui.css">
<script src="ui-kit/dist/sui.js"></script>
```

渐进增强：保留已有 DOM 与事件，把交互交给库。例如侧栏任务列表：

```js
const list = Sui.listbox(document.getElementById('sessionList'), {
  label: '任务',
  onSelect: (values, els, indices) => { /* 现有逻辑 */ },
  onActivate: (value, el) => el.click()
});

// 重建会话列表后刷新一次（保持选中索引）
list.refresh();
```

对话框 / 命令面板会自己接管焦点与 Esc，和现有 `Ctrl+K` 面板可以共存：
后者用 `Sui.keys.layer({ absorb: true })` 阻断下层快捷键，关闭后自动恢复。

## 7. 测试

- 浏览器打开 `src/renderer/ui-kit/test/index.html`，页面顶部直接显示通过数；结果同时写在 `window.__suiTest`。
- 测试覆盖：roving 计算、组合键解析、作用域栈优先级、typeahead、列表多选范围、
  grid 二维移动与 Tab 单元格、对话框焦点循环、combobox 过滤与选中、slider/accordion/splitter/palette。
- 当前基线：24 / 24 通过。
