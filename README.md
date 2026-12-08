# Silo

Windows 上的电脑操作 Agent 宿主。简单而强大。

![Silo 首屏](docs/screenshot.png)

---

## 快速开始

1. **准备环境**（首次，需要 Rust 工具链与 Node.js 18+）
   双击 `install-dependencies.bat`（检查 `cargo`，并装好 Tauri CLI）

2. **配置 API Key**
   启动后按 `Ctrl+,` 打开设置，填 API Key 与模型后点「保存」（或 `Ctrl+S`）。
   Key 经 DPAPI 加密后写入本机，不会以明文落盘；也可在终端运行 `configure-silo.bat`。

3. **启动**
   双击 `start-silo.vbs`（不弹控制台），或运行 `npm run dev`；
   打包后在 `release\Silo-<版本>-win-x64\` 里双击 `Silo.exe`，免安装。

> 窗口创建即出现（约 0.15s，带上次的位置与大小），WebView2 初始化约 0.5–0.7s 后页面就绪；每次启动的各阶段耗时记在 `data\app.log`。

> 没有 Key 时也能看界面：`set SILO_MOCK=1` 后启动，会返回模拟流式内容。

## 界面与键盘

首屏是居中问候与输入框。
外观有两套材质：默认 Acrylic，`Ctrl+K` `G` 切到流动玻璃（缓慢漂移的彩色光斑 + 玻璃折射面板）。

开工前会先调用一次模型判断这次需要哪些工具、是否需要 TODO 计划，结果存进该任务；需要计划时才会在对话上方出现**进度面板**，只放 TODO，收起时只留一条 32px 摘要行。状态文档（原始任务、完成标准、当前状态、证据、未验证的猜想）不再占版面，收进 `Ctrl+K` → `D` 的浮层里；它既是模型逐项续接上下文的依据，也可随时打开查看或修改。

### Ctrl+K 菜单

`Ctrl+K` 打开菜单：**按一次是简略版**（最近使用 + 高频命令），**再按一次是详细版**（分页：面板 / 任务 / 运行 / 外观 / 数据 / 其他），第三次关闭。菜单会留着，`Esc` 随时关闭。

- `↑ ↓` 选择，`Enter` 执行，在详细版里 `← →` 翻页。
- 焦点默认在列表，直接按行右侧标注的字母即可执行；按 `/` 或 `Tab` 进入搜索框，`Backspace` 删空后回到列表。
- 鼠标完全对等：点搜索框、点条目、点空白。

### 控制键优先层

这四类键最容易记住，所以在列表与面板里优先接管（输入框、可编辑区域与终端内保持原生行为）：

| 键 | 列表 / 面板内 | 输入框内 |
| --- | --- | --- |
| `Enter` | 打开、确认、展开 | 发送 |
| `Space` | 勾选 TODO、开关选项 | 输入空格 |
| `Backspace` | 删除当前项（可撤销） | 删字 |
| `Esc` | 退出面板回到输入框 | 打断生成 |
| `↑ ↓` | 逐项移动（等价 `j` / `k`） | 光标移动 |
| `← →` | 翻页、切标签、审批选项 | 光标移动 |
| `a` / `e` | 进度面板内新增 / 编辑计划项 | 正常输入 |
| `x` / `/` | 任务列表内删除 / 搜索 | 正常输入 |
| `g` `G` | 跳到首 / 尾 | 正常输入 |

### 常驻快捷键

| 快捷键 | 行为 |
| --- | --- |
| `Ctrl K` | Ctrl+K 菜单（简略版 / 详细版 / 关闭） |
| `Ctrl N` | 新任务 |
| `Ctrl ,` | 设置 |
| `Ctrl S` | 保存设置（设置面板内） |
| `Ctrl /` | 快捷键说明 |
| `Ctrl B` | 任务侧栏；光标在空白处时 `Shift+Tab` 同效（再次按下收起） |
| `Ctrl ⇧ W` | 联网检索开关 |
| `Ctrl ⇧ C` | 复制最后一条回答 |
| `Alt A` | 附件菜单（图片 / 文件 / 联网开关） |
| `Ctrl U` | 添加图片 |
| `Ctrl O` | 添加文件 |
| `Shift Enter` | 输入换行 |

菜单内其余命令：`P` 进度面板、`D` 状态文档（面板页）、`F` 搜索任务、`R` 重新生成、`Y` 复制回答、`W` 联网检索、`A` Allow All 自动批准（运行页）/ 导出全部（数据页）、`L` 主题、`G` 材质、`E` 导出当前、`I` 导入、`D` 数据目录、`H` 快捷键、`M` 聚焦消息操作、`U` 图片、`O` 文件、`X` 清空。

鼠标路径完全对等：按钮、菜单项、删除确认都可以直接点。菜单覆盖上面的隐藏命令；停止生成、删除任务、编辑/删除消息、查看图片等常用操作保留在界面按钮和快捷键上。

## 功能

| 分类 | 能力 |
| --- | --- |
| 对话 | 流式输出、随时停止、重新生成、编辑/删除消息、自动起标题 |
| 任务规划 | 开工前一次低温模型调用，按任务挑选本次开放的工具与是否需要 TODO，结果随 session 保存 |
| 任务循环 | 单一循环；工具集由规划决定，有 TODO 时逐项重置上下文，无 TODO 时一对话到底 |
| 进度面板 | TODO 勾选与增删改、可折叠、跨重启保存；状态文档在 `Ctrl+K` `D` 浮层 |
| 工具 | `terminal`（工作区限制 + 审批 + 超时 + 进程树清理）、`web_search`、`fetch_page`、`todo`、`deliver`、`log_read`，按规划开放；命令会拿到 `SILO_LOG_DIR` / `SILO_SESSION_ID` |
| 审批 | 写入/控制类工具逐次人工确认；`Ctrl+K` → 运行页可开 **Allow All** 自动批准（开启时需确认，状态跨重启保存） |
| 日志 | 每个任务一份 JSONL，按关键词选择性读取；日志目录对终端可见，模型可自己检索 |
| 预览 | `Ctrl+K` `C`：工作区内只读预览目录 / 文本 / diff / Markdown / HTML（DOMPurify）/ 图片，越界路径拒绝 |
| 中断 | 生成中取消流、命令执行中杀进程树、审批等待中撤销 |
| 上下文 | 默认全量历史吃缓存；超过窗口 35% 才折叠为执行简报（兜底） |
| 任务 | 多任务列表、搜索、按时间分组、删除确认 |
| 模型 | `deepseek-flash`（默认）/ `deepseek-reasoner` / 任意 OpenAI 兼容模型；界面内可直接修改并即时生效 |
| 设置 | 设置面板内编辑 Key / 地址 / 模型 / 温度 / 思考强度 / 输出上限 / 图片模型 / 检索参数 / 系统提示词，保存后立即生效 |
| 渲染 | Markdown（表格、任务列表、引用）、KaTeX 公式、代码高亮 + 复制、DOMPurify 消毒 |
| 输入 | Enter 发送 / Shift+Enter 换行、自动增高、图片与文本附件、粘贴截图、拖入文件 |
| 图片理解 | 自动缩放到 1024px、最多 6 张，多模态格式发给视觉模型 |
| 联网检索 | 模型规划检索词 → Bing RSS / DuckDuckGo → 抓取正文 → `[1][2]` 引用与来源列表 |
| 数据 | 任务与图片存本机、单任务导出 Markdown、全量导出/导入 JSON、清空 |
| 外观 | 两套可切换材质（Acrylic / 流动玻璃）、亮/暗/跟随系统、`prefers-reduced-motion` |

## 架构

```text
src-tauri/               Rust 后端（唯一后端）
├─ src/
│  ├─ main.rs            窗口、单实例、silo-img 协议、命令行入口
│  ├─ window.rs          自绘标题栏、窗口状态记忆、主题同步
│  ├─ commands.rs        20 个 command（窗口唯一数据入口）
│  ├─ cli.rs             命令行设置工具（Silo.exe --config ...）
│  ├─ config.rs          配置读写 + 归一化 + 对外脱敏
│  ├─ secret.rs          API Key 加密入口（实现在 logger.rs）
│  ├─ logger.rs          app.log 写入 + DPAPI 加解密（与 Electron safeStorage v1 互通）
│  ├─ paths.rs           数据目录解析（SILO_DATA → exe 同级 data → %APPDATA%）
│  ├─ store.rs           sessions.json 原子写、图片落盘与 gc
│  ├─ provider.rs        SSE 流、取消、首字前重试一次
│  ├─ search.rs          Bing RSS + DuckDuckGo + 正文抽取
│  ├─ cancel.rs          取消令牌
│  ├─ approval.rs        审批门（write/control 转人工）
│  ├─ util.rs            短 id、时间戳、打开外链、mock 开关
│  └─ agent/
│     ├─ engine.rs       开工前工具规划、统一入口、reasoner 回退
│     ├─ task.rs         统一任务循环（有 TODO 时逐项重置上下文）
│     ├─ state.rs        六节状态文档 + JSONL 审计
│     ├─ events.rs       事件名与 step.kind 常量
│     ├─ prompt.rs / policy.rs
│     └─ tools/          terminal.rs（Job Object）、state_tools.rs（todo / deliver / log_read）、registry.rs
└─ tauri.conf.json       便携版打包配置（不生成安装包）

src/renderer/            原生 DOM 界面（由 Tauri 加载）
├─ index.html
├─ styles.css
├─ app.js
├─ tauri-bridge.js       window.silo → invoke 的唯一适配层
└─ vendor/               marked / DOMPurify / highlight.js / KaTeX（本地）
```

**没有本地 HTTP 服务，也没有对外监听端口。** 页面由 Tauri 从内嵌资源加载，所有数据经 `window.silo` → command → Rust；API Key 永远不出后端。

### 单一 Rust 后端

渲染层（3k 行原生 DOM）原样保留，只通过一层薄适配 [tauri-bridge.js](src/renderer/tauri-bridge.js) 调用 command。判题、记忆与真值全部在 Rust 侧：

| 能力 | 落点 |
| --- | --- |
| 窗口三键 / 拖动 / 双击最大化 | `decorations:false` + `data-tauri-drag-region` + 自绘按钮 |
| 图片 | `http://silo-img.localhost/images/<id>`（自定义协议，校验 id 挡路径穿越） |
| API Key | DPAPI 密文写入 `config.json`，界面只拿脱敏值 |
| 进程树收尾 | Job Object + `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` |

### 任务循环：开工前先规划工具

每次开工前先做一次低温模型调用，返回本次需要开放的工具与是否需要 TODO（`{ tools, todo, reason }`）；结果随 session 保存，续跑时直接复用。工具全集是 `terminal` / `web_search` / `fetch_page` / `log_read`，`todo=true` 时附带 `todo` 与 `deliver`。

`task.rs` 不换角色：有 TODO 时每一轮都由同一段代码重建输入：

```text
系统提示 + 原始任务（逐字） + 历史对话 + 状态文档 + 当前项
```

因此上下文长度恒定、前缀稳定（能吃到缓存）。计划项由 `todo` 维护，`deliver` 就地更新状态文档，`log_read` 从 JSONL 里按关键词取历史细节。没有 TODO 时不注入状态文档，按普通对话处理；模型不支持原生工具调用（`reasoner`）时退回纯文本 + 内置检索。

### 上下文与压缩

默认保留完整历史。只有估算上下文超过 `contextWindow × 35%` 时才折叠成一份执行简报；实测强制压缩会让前缀缓存失效，成本反而上涨约 2.4 倍，所以它的定位是兜底而不是省钱的常规手段。阈值与窗口都在设置里可调。

### 事件协议

`agent.start()` 返回 `runId`，事件通过 Tauri 事件 `agent-event` 推送（载荷 `{ runId, event }`）：

```text
run-start → tools [→ phase(plan)（需要 TODO 时）] → [clarify]
        → phase(work) → step(think|action) → [approval-request → 审批 | sources]
        → plan / progress（有 TODO 时）→ … → phase(deliver) → phase(answer) → delta… → usage → done
```

`tools` 事件携带 `{ tools, todo, reason }`，前端存入 session 并在下一轮续跑时回传；失败时以 `error` 事件结束，不再发 `done`。

### 中断语义

| 状态 | 行为 |
| --- | --- |
| 模型生成中 | 取消流，保留已生成内容 |
| 命令执行中 | 杀掉整棵进程树，该步标记中断 |
| 审批等待中 | 撤销请求（按拒绝处理） |

### 接口

```js
window.silo = {
  config:   { get(), set(patch) },
  sessions: { list(), save(sessions) },
  images:   { upload(dataUrl), dataUrl(id) },
  agent:    {
    start(messages, { webSearch, sessionId, plan, progress, toolPlan }),
    cancel(runId),
    approve(runId, stepId, ok),
    onEvent(cb),
  },
  title:    { generate(messages) },
  search:   { test(query) },
  theme:    { set(theme, source) },
  app:      { info(), openDataDir() }
}
```

图片以 `http://silo-img.localhost/images/<id>` 读取，后端校验 id 并禁止路径穿越；CSP 里 `connect-src 'none'`。

## 数据与安全

- 数据目录：开发时项目根 `data/`；打包后优先 exe 同级 `data/`，不可写时回退 `%APPDATA%\Silo\data`。
- 文件：`sessions.json`（含 `plan` 与 `progress`）、`logs/<sessionId>.jsonl`、`images/`、`config.json`、`.keyring`（JSONL 日志的本地加密密钥，与 API Key 无关）、`window.json`、`app.log`。
- 终端工具：默认工作目录限定在工作区，输出截断，超时杀整棵进程树；交互式命令（vim、top、交互 shell）与需密码的命令直接拒绝，不会静默挂起。
- 审批：`risk=write/control` 的工具默认转人工，界面内允许/拒绝，超时按拒绝处理。命令面板可开启 **Allow All**：所有写入/控制操作自动批准（默认关闭，开启时需确认）。
- 设置：应用内设置面板（`Ctrl+,`）或命令行（`configure-silo.bat` / `Silo.exe --config`）都能修改；保存后即时生效，无需重启。
- API Key 不落明文：用 DPAPI（`CryptProtectData`）加密后写入 `config.json`，密文与当前系统账户绑定；界面只显示掩码。
- 渲染层只通过白名单 command 访问数据，拿不到任意文件路径；模型输出经 DOMPurify 消毒。
- 外链一律交给系统浏览器；模型输出经 DOMPurify 消毒。
- 对话类系统提示词只声明对话、读图/附件、联网检索能力，避免编造；只有在工具规划里开放 `terminal` 时才会执行审批过的命令。

## 设置

```bash
# 已打包（项目根或 release 目录里有 Silo.exe）：configure-silo.bat 转发给 Silo.exe --config
configure-silo.bat show                                    # 查看当前设置
configure-silo.bat path                                    # 配置文件路径
configure-silo.bat set model deepseek-reasoner
configure-silo.bat set temperature 0.7
configure-silo.bat set thinking-effort low
configure-silo.bat set vision-model Qwen/Qwen2.5-VL-72B-Instruct
configure-silo.bat set vision-base-url https://api.siliconflow.cn/v1
configure-silo.bat clear-key                               # 删除 Key

# 写入 Key：从环境变量读，避免明文留在命令历史里
$env:SILO_CONFIG_KEY='sk-...'; configure-silo.bat key

# 开发态未打包：直接走 cargo
cargo run --manifest-path src-tauri/Cargo.toml -- --config show
```

`npm run config` 等价于 `cargo run --manifest-path src-tauri/Cargo.toml -- --config`，不带子命令时打印完整用法。

## 开发

```bash
npm run dev                                 # 开发版（Tauri 窗口）
npm run build                               # 打包免安装便携版 release\Silo-<version>-win-x64（含同名 zip）
npm test                                    # Rust 单测 + agent 冒烟（本地假端点，不联网）
$env:SILO_MOCK='1'; npm run dev              # 模拟流式内容，无需 Key
$env:SILO_DATA='D:\tmp\silo'; npm run dev    # 用独立数据目录
configure-silo.bat                           # 终端改设置（Silo.exe --config ...）
build.bat                                   # 双击打包便携版
```

`configure-silo.bat` 直接转发给 `Silo.exe --config`，子命令：`show` / `path` / `set <字段> <值>` / `key [值]` / `clear-key` / `reset`（保留 Key）。

`npm run build` 会先关掉旧的便携版实例，并原地保留 `release\Silo-<版本>-win-x64\data\`（任务、配置、图片），只替换程序文件。

## 后续计划

1. 屏幕读取与鼠标键盘控制（终端覆盖不了「点按钮、读屏」类任务）。
2. 并行任务与多标签终端。
3. Canvas 只读渲染（HTML / diff / 图片 / 文档）。
4. 压缩触发后的质量评测方式（人工评分或 LLM judge）。

## 目录说明

```text
start-silo.vbs             双击启动（无控制台）
install-dependencies.bat   首次检查 Rust 工具链并装 Tauri CLI
configure-silo.bat         终端修改设置（Silo.exe --config）
build.bat                  打包免安装便携版（release\Silo-<版本>-win-x64）
src-tauri/                 Rust 后端 + 自绘标题栏 + 打包配置
src/renderer/              原生 DOM 界面（Tauri 加载）
tools/config-menu.ps1      开发用交互式设置菜单（不随便携版打包）
tools/build-portable.ps1   编译并打包便携版
tools/package-portable.ps1 生成便携版目录与 zip
tools/portable-readme.txt  便携版 README 模板
bench/                     成本/上下文策略实测脚本（针对已退役的 Node 后端，仅作历史参考）
build/icon.ico             应用图标
docs/screenshot.png        首屏截图
docs/tauri-migration.md    Electron → Tauri 迁移记录
```

## 许可证

[MIT](LICENSE)
