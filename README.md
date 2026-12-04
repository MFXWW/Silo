# Silo

Windows 上的电脑操作 Agent 宿主。打开就是一句话和一个输入框；能力都在，默认不打扰。

> 本轮范围：**界面外壳 + 可用的模型对话 + Agent 架构骨架**。
> 鼠标/键盘/窗口等电脑控制工具留有注册表、审批策略和事件通道，**尚未实现**，界面与提示词都不会声称能操作电脑。

![Silo 首屏](docs/screenshot.png)

---

## 快速开始

1. **安装依赖**（首次，需要 Node.js 18+）
   双击 `install-dependencies.bat`

2. **配置 API Key**
   启动后按 `Ctrl+,` 打开设置，填 API Key 与模型后点「保存」（或 `Ctrl+S`）。
   Key 加密后写入本机，不会以明文落盘；也可在终端运行 `configure-silo.bat`。

3. **启动**
   双击 `start-silo.vbs`（不弹控制台），或运行 `npm start`。

> 没有 Key 时也能看界面：`set SILO_MOCK=1` 后启动，会返回模拟流式内容。

## 界面与键盘

首屏只有居中问候与输入框；输入框上只有「附件」和「发送」。
外观有两套材质：默认 Acrylic，`Ctrl+⇧G` 切到流动玻璃（缓慢漂移的彩色光斑 + 玻璃折射面板）。

## 界面与键盘

首屏只有居中问候与输入框；输入框上只有「附件」和「发送」。

每个功能都有对应快捷键，`Ctrl /` 里是同一份清单。
| 快捷键 | 行为 |
| --- | --- |
| `Tab` | 展开侧栏；在侧栏内继续 Tab 遍历到最后会自动收起 |
| `Ctrl ⇧ F` | 搜索任务（展开侧栏并聚焦搜索框） |
| `Ctrl K` | 命令面板：所有功能的统一入口（含任务切换） |
| `Ctrl N` | 新任务 |
| `Ctrl ,` | 设置 |
| `Ctrl S` | 保存设置（设置面板内） |
| `Ctrl /` | 快捷键说明 |
| `Alt A` | 附件菜单（图片 / 文件 / 联网开关） |
| `Ctrl U` | 添加图片 |
| `Ctrl O` | 添加文件 |
| `Ctrl ⇧ W` | 联网检索开关 |
| `Ctrl ⇧ L` | 切换主题（跟随系统 → 浅色 → 深色） |
| `Ctrl ⇧ G` | 切换材质（Acrylic ↔ 流动玻璃） |
| `Ctrl ⇧ E` | 导出当前任务（Markdown） |
| `Ctrl ⇧ A` | 导出全部任务（JSON） |
| `Ctrl ⇧ I` | 导入备份 |
| `Ctrl ⇧ D` | 打开数据目录 |
| `Ctrl ⇧ R` | 重新生成上一条回答 |
| `Ctrl ⇧ C` | 复制上一条回答 |
| `Ctrl ⇧ 1–9` | 在系统浏览器打开第 N 条来源 |
| `Ctrl ⇧ M` | 聚焦消息操作按钮（方向键 + Enter 编辑/复制/删除） |
| `Ctrl ⇧ ⌫` | 清空全部任务（需确认） |
| `↑ ↓` | 侧栏 / 菜单 / 命令面板中移动 |
| `← →` | 消息操作按钮、分段控件间移动 |
| `Enter` | 发送；列表与菜单中确认 |
| `Shift Enter` | 输入换行 |
| `Esc` | 停止生成 / 关闭浮层 / 收起侧栏 / 回到输入框 |

鼠标路径完全对等：按钮、菜单项、删除确认都可以直接点。所有隐藏能力都能在 `Ctrl K` 里找到。

## 功能

| 分类 | 能力 |
| --- | --- |
| 对话 | 流式输出、随时停止、重新生成、编辑/删除消息、自动起标题 |
| 任务 | 多任务列表、搜索、按时间分组、删除确认 |
| 模型 | `deepseek-flash`（默认）/ `deepseek-reasoner` / 任意 OpenAI 兼容模型；界面内可直接修改并即时生效 |
| 设置 | 设置面板内编辑 Key / 地址 / 模型 / 温度 / 输出上限 / 图片模型 / 检索参数 / 系统提示词，保存后立即生效 |
| 渲染 | Markdown（表格、任务列表、引用）、KaTeX 公式、代码高亮 + 复制、DOMPurify 消毒 |
| 输入 | Enter 发送 / Shift+Enter 换行、自动增高、图片与文本附件、粘贴截图、拖入文件 |
| 图片理解 | 自动缩放到 1024px、最多 6 张，多模态格式发给视觉模型 |
| 联网检索 | 模型规划检索词 → Bing RSS / DuckDuckGo → 抓取正文 → `[1][2]` 引用与来源列表 |
| 数据 | 任务与图片存本机、单任务导出 Markdown、全量导出/导入 JSON、清空 |
| 外观 | 两套可切换材质（Acrylic / 流动玻璃）、亮/暗/跟随系统、`prefers-reduced-motion` |

## 架构

```text
src/
├─ main/                 主进程（唯一拥有系统权限的地方）
│  ├─ main.js            窗口、单实例、silo-img 协议、截图辅助
│  ├─ preload.js         contextBridge 白名单
│  ├─ ipc.js             IPC 路由与参数校验
│  ├─ shared.js          数据目录 / 单实例 / 日志 / 外链
│  ├─ config.js          配置读取与脱敏
│  ├─ secret.js          safeStorage(DPAPI) / AES-256-GCM
│  └─ store.js           任务与图片存储
├─ agent/                Agent 运行时
│  ├─ engine.js          一次运行的编排（准备 → 回答）
│  ├─ provider.js        OpenAI 兼容流式客户端
│  ├─ prompt.js          系统提示词与检索工具定义
│  ├─ search.js          联网检索
│  ├─ events.js          事件协议
│  ├─ policy.js          审批策略（本轮仅返回放行）
│  └─ tools/registry.js  电脑工具注册表（本轮为空）
└─ renderer/             原生 DOM 界面
   ├─ index.html
   ├─ styles.css
   ├─ app.js
   └─ vendor/            marked / DOMPurify / highlight.js / KaTeX（本地）
```

**没有本地 HTTP 服务，也没有监听端口。** 页面用 `file://` 加载，所有数据经 `window.silo` → IPC → 主进程；API Key 永远不出主进程。

### 事件协议

`agent.start()` 返回 `runId`，事件通过 `silo:agent:event` 推送：

```text
run-start → model → phase(prepare) → status → step / step-delta
          → [tool-result | sources | approval-request]
          → phase(answer) → delta… → usage → done
```

`step.kind` 已支持 `think | tool | plan | action | observation | approval`，接入电脑工具时界面无需重做。

### 接口

```js
window.silo = {
  config:   { get(), set(patch) },
  sessions: { list(), save(sessions) },
  images:   { upload(dataUrl), dataUrl(id) },
  agent:    { start(messages, { webSearch }), cancel(runId), approve(runId, stepId, ok), onEvent(cb) },
  title:    { generate(messages) },
  search:   { test(query) },
  theme:    { set(theme, source) },
  app:      { info(), openDataDir() }
}
```

图片以 `silo-img://images/<id>` 读取，主进程校验 id 并禁止路径穿越；CSP 里 `connect-src 'none'`。

## 数据与安全

- 数据目录：开发时项目根 `data/`；打包后优先 exe 同级 `data/`，不可写时回退 `%APPDATA%\Silo\data`。
- 文件：`sessions.json`、`images/`、`config.json`、`.keyring`、`window.json`、`app.log`。
- 设置：应用内设置面板（`Ctrl+,`）或终端工具（`configure-silo.bat` / `tools/silo-config.js`）都能修改；保存后即时生效，无需重启。
- API Key 不落明文：Electron 下用 `safeStorage`（Windows DPAPI），纯 Node 下用 AES-256-GCM；界面只显示掩码。
- 渲染进程：`contextIsolation` + `sandbox`、无 `nodeIntegration`、preload 只暴露白名单方法。
- 外链一律交给系统浏览器；模型输出经 DOMPurify 消毒。
- 系统提示词明确当前不能操作电脑，避免模型编造已执行的操作。

## 设置

```bash
npm run config                       # 交互式菜单
node tools/silo-config.js show
node tools/silo-config.js set model deepseek-reasoner
node tools/silo-config.js set temperature 0.7
node tools/silo-config.js key        # 隐藏输入设置/更换 Key
node tools/silo-config.js set vision-model Qwen/Qwen2.5-VL-72B-Instruct
node tools/silo-config.js set vision-url https://api.siliconflow.cn/v1
```

## 开发

```bash
npm start                                   # 正常启动
npm run config                              # 修改设置
$env:SILO_MOCK='1'; npm start               # 模拟流式内容，无需 Key
$env:SILO_DATA='D:\tmp\silo'; npm start     # 用独立数据目录
node_modules\electron\dist\electron.exe tools\shot.js out.png   # 真实窗口截图
npm run dist                                # 打包 release\Silo-<version>-win-x64 + zip
```

`tools/shot.js` 支持 `SILO_SHOT_JS` 注入一段脚本做冒烟（例如发送一条消息等它流完再截图）。

## 后续计划

1. 工具注册表接入屏幕读取、窗口/进程/文件操作。
2. 控制类工具默认进入 `approval-request`，界面弹出审批面板。
3. 操作计划（plan）与观察（observation）步骤复用现有步骤渲染。
4. 任务级权限范围与操作日志。

## 目录说明

```text
start-silo.vbs             双击启动（无控制台）
install-dependencies.bat   首次安装依赖
configure-silo.bat         终端修改设置
build.bat                  打包（Windows 10/11 x64）
tools/                     设置 CLI、菜单脚本、打包、截图
build/icon.ico             应用图标
docs/screenshot.png        首屏截图
```

## 许可证

[MIT](LICENSE)

