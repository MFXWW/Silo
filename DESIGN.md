---
version: "alpha"
name: "Acrylic, radical minimal"
description: "Silo 的视觉系统：Fluent Acrylic 的材质基因（半透明 + 模糊 + 极轻噪点 + Segoe UI Variable），只保留一层淡色晕与必要的浮层，不做任何装饰性结构。"
colors:
  primary: "#0067c0"
  primary-dark: "#60cdff"
  background: "#f6f6f8"
  background-dark: "#141416"
  surface: "rgba(255, 255, 255, 0.62)"
  surface-strong: "rgba(255, 255, 255, 0.86)"
  surface-dark: "rgba(255, 255, 255, 0.055)"
  text: "#16171a"
  text-dark: "#f2f2f4"
  muted: "#6b6d75"
  accent: "#744da9"
  danger: "#c42b1c"
typography:
  display:
    fontFamily: "'Segoe UI Variable Display', 'Segoe UI Variable', 'Segoe UI', sans-serif"
    fontWeight: "600"
    lineHeight: "1.3"
  body:
    fontFamily: "'Segoe UI Variable Text', 'Segoe UI Variable', 'Segoe UI', system-ui, sans-serif"
    fontSize: "14px"
    lineHeight: "1.65"
  mono:
    fontFamily: "'Cascadia Code', 'Cascadia Mono', Consolas, monospace"
    fontSize: "12.5px"
rounded:
  sm: "4px"
  md: "8px"
  lg: "12px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "16px"
  lg: "32px"
---
## 总则

界面的第一屏只有一句话和一个输入框。所有能力都在，但默认不露出。

- **默认极简**：首屏没有顶栏、品牌栏、模型标签、页脚、提示 chips。
- **渐进披露**：侧栏（`Ctrl+B`，空白处 `Shift+Tab` 同效）、Ctrl+K 菜单、附件菜单、设置面板按需出现。
- **一个动作一个入口**：每个操作既有可见按钮，也有快捷键；不存在只能 hover 才能发现的功能。
- **键盘优先**：只用键盘可以完成所有操作，鼠标路径完全对等。

## 色彩

- 主色 `#0067c0`（暗色 `#60cdff`），只用于主按钮、选中态和焦点环。
- 强调色 `#744da9` 仅出现在背景晕染，不做功能色。
- 危险 `#c42b1c` 只用于删除和错误。
- 中性文本三档：`--text`、`--text-2`、`--muted`。
- 亮色背景 `#f6f6f8`，暗色 `#141416`；不用纯黑纯白做大面积底色。

## 材质（可切换，`Ctrl+K` `G`）

两种材质共用同一套配色、字体、圆角与布局，只切换表面与背景：

### Acrylic（默认）

- 表面：`rgba(255,255,255,.62)` / 暗色 `rgba(255,255,255,.055)`，配 `backdrop-filter: blur(24–30px) saturate(1.3–1.4)`。
- 噪点：全局一层 SVG turbulence，`opacity` 亮色 0.028 / 暗色 0.04，只作为材质，不作为装饰。
- 背景：两层极淡径向色晕（主色 + 强调色），无渐变分层、无光斑、无插画。
- 阴影只给侧栏、菜单、输入框聚焦态；消息本身不用卡片和阴影。

### 流动玻璃

- 背景：4 个大幅高斯光斑（蓝 / 紫 / 青 / 橙），`blur(72px)`，各自 34–56 秒往复漂移，形成缓慢流动的色场。
- 面板：`blur(34px) saturate(1.9)`，叠 `linear-gradient(148deg, 高光, 微弱)` 与 `inset` 上下 1px 高光，模拟玻璃厚度与边缘折射。
- 输入框、气泡、侧栏、菜单、Ctrl+K 菜单、设置面板统一为玻璃材质；消息正文仍然无容器。
- 焦点态在玻璃外增加一圈 `--primary-soft` 光环，替代边框加粗。
- 噪点降到 0.018，避免与光斑互相干扰。
- 尊重 `prefers-reduced-motion`：光斑动画会随全局 reduce 规则停止。

## 字体

- 显示：`Segoe UI Variable Display`，标题 600 字重。
- 正文：`Segoe UI Variable Text`，14px / 1.65。
- 等宽：`Cascadia Code`，用于代码、路径、token 数。
- 中文回退 `Microsoft YaHei`。

## 形状与间距

- 圆角只用 4 / 8 / 12px：`kbd` 与 chip 4px，按钮与输入框 8px，输入框容器、菜单、面板 12px。
- 间距 4 / 8 / 16 / 32px；正文列宽 720px，输入框同宽。
- 分割只用 1px `--stroke`，不叠阴影线。

## 布局

- 首屏：垂直居中一句话 + 输入框，输入框内只有「附件」和「发送」。
- 启动：窗口创建时就可见（直接套用上次的位置与大小，不先居中再跳位），页面就绪前只有纯底色；WebView2 初始化约 0.5s，不追求自定义骨架屏。
- 会话态：消息从中间展开，输入框停靠底部；内容最大 720px 居中。
- 侧栏 264px，覆盖式滑入，不挤压正文。
- 底部留白 24px，不显示版本号或页脚。

## 组件

- **按钮**：主按钮实心主色；次按钮透明 + hover 底色；文字按钮 28–32px 高。
- **输入框**：单层容器，聚焦时只加深边框与阴影，不加外框光效。
- **处理过程**：一条折叠行「处理过程 · N 步」，展开后是紧凑的步骤列表，不嵌套卡片。
- **进度面板**：对话上方一条 32px 摘要行（`进度 · 2/5 · 当前项`），展开后只有 TODO 计划；摘要行是「哪个区域在说话」的唯一指示，其余保持收起。状态文档不占版面，收进 `Ctrl+K` → `D` 的 520px 浮层。
- **菜单 / Ctrl+K 菜单**：同一套材质浮层，方向键移动、`Enter` 确认、`Esc` 关闭。
- **消息**：用户右侧浅色气泡，助手左侧无容器正文；操作按钮 hover/focus 才出现，但键盘可达。
- **外观控件**：设置里的主题与材质用分段控件（segment），方向键切换、即时生效，与 `Ctrl+K` `L` / `Ctrl+K` `G` 同步。

## 键盘

- 不设全局单键字母：单键只在「焦点在非可编辑元素」时生效，且一律先判 `isComposing`，不打断中文输入法。
- `Ctrl+K` 是唯一的命令入口：一次简略版、两次详细版、`Esc` 关闭，不设超时。
- 详细版用 `← →` 翻页，`↑ ↓` 页内移动；焦点默认在列表，`/` 或 `Tab` 进搜索框。
- 四类控制键（`Enter` / `Space` / `Backspace` / `Esc`）在列表与面板内优先接管，输入框与终端内保持原生行为。
- 快捷键按需显示：聚焦时提示、`Ctrl+/` 清单、菜单内联显示。首屏仍不放快捷键提示（与下方 Do 一致）。

## 动效

- 120–180ms，`cubic-bezier(.2,.8,.2,1)`。
- 只有侧栏滑入、浮层出现、运行状态点脉冲。
- 必须尊重 `prefers-reduced-motion`。

## Do / Don't

- Do：让空白承担结构；用对齐和间距区分层次。
- Do：保持焦点环可见，键盘操作有明确落点。
- Don't：加卡片、加图标、加彩色标签来「显得丰富」。
- Don't：在首屏放任何解释性文案、快捷键提示或品牌装饰。
