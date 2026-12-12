# Agent 工作区重设计：Everything Agent（三工具 + Canvas）

> 状态：已实现 v1（2026-12-12，见文末「实现说明」）
> 日期：2026-12-12
> 关系：本文替代 `docs/next-phase-plan.md` 中 B2「Canvas 只读」的方向，并重写 A2 的工具目录；A1/A3/A4 的澄清、续跑、blocked 语义保留。
> 一句话：**页面就是 agent 的手**。agent 不再靠一堆零散工具操作世界，而用 `todo / terminal / canvas` 三个工具，既能改文件、跑命令，也能把工作现场摆到用户眼前。

---

## 0. 结论先行

| 项 | 设计 |
| --- | --- |
| 原生工具 | 只有 3 个：`todo`、`terminal`、`canvas`（其中 `todo` 可按任务规划决定是否开放） |
| 网页能力 | 并入 `canvas` 的 `browser` 预设：`search / open / read / links`；不再有独立 `web_search`、`fetch_page` |
| 日志能力 | 并入 `terminal`（`type` 日志文件）与 `files` 画布；不再有独立 `log_read` |
| 状态文档 | 并入 `todo` 的 `doc` 动作；不再有独立 `deliver` |
| 页面控制 | `canvas` 工具负责分屏、标签、最大化、打开/关闭；布局与实例都持久化到会话 |
| 双端协作 | 每个 canvas 类型 = 一份可见 UI + 一套句柄操作；agent 通过 `Canvas.operate(canvasId, op, args)` 调用 |
| 自定义画布 | agent 可 `define` 新类型（HTML/JS/CSS + manifest），沙箱 iframe 运行，能力经 host 代理，定义需审批 |
| 终端 | 真正的会话管理器：打开/执行/后台运行/读输出/写输入/状态/列表/关闭，全部收进一个 `terminal` 工具 |

---

## 1. 现状与问题

当前实现的能力是「工具堆」而不是「工作区」：

- `web_search`、`fetch_page`、`log_read`、`terminal`、`todo`、`deliver` 各自为政，工具目录随任务规划变化，提示词与前端都要跟着分支。
- `terminal` 是一次性 `cmd.exe /c`，不能后台跑服务、不能向正在运行的进程写输入、不能查看某个会话的状态。
- 页面只能通过 `previewLayer` 看只读文件；agent 无法主动把结果摆到用户旁边，用户也无法在文件/进度/网页上与 agent 协作。
- 网页能力只能把正文塞回上下文，用户看不到 agent 正在读什么。

Everything Agent 的核心不是「工具更多」，而是**把输出面变成可操作的共享工作区**，同时把工具面收敛到最小。

---

## 2. 设计原则

1. **三工具封顶**：`todo`、`terminal`、`canvas`。新增能力优先做成 canvas 类型或 terminal 子操作，不再新增原生工具。
2. **双端同构**：任何 canvas 类型必须同时具备
   - 用户可见、可操作的 UI；
   - agent 可调用的句柄函数（operation + 参数 + 返回值）。
   只读画布也必须提供「查看/定位/读取」句柄，而不是单向展示。
3. **状态单一来源**：
   - 计划与状态文档归 `todo`；
   - 进程与输出归 `terminal`；
   - 视图、标签、布局归 `canvas`；
   - 文件与网页数据只读，写操作一律走 `terminal`，避免两套写路径。
4. **稳定前缀**：工具 schema 与系统提示的固定部分保持稳定；画布 id、布局、用户事件只追加在动态段末尾，保护前缀缓存。
5. **可观察、可打断**：agent 的每次画布操作与用户每次画布交互都进入事件流；用户操作会以「画布事件」回灌给模型。
6. **最小权限**：自定义画布默认零能力；预览/文件读取限工作区；网页仅 http(s)；定义/删除画布与终端写入走审批。

---

## 3. 总体架构

```mermaid
flowchart LR
  U[用户] <--> UI[渲染层<br/>Chat + Canvas Host]
  A[Agent 循环] -->|todo / terminal / canvas| R[Rust 工具层]
  R --> P[Plan & StateDoc]
  R --> T[TerminalManager]
  R --> C[CanvasManager]
  C <-->|canvas-op / canvas-op-result| UI
  T -->|session output| UI
  UI -->|用户操作 canvas-user| C
  C -->|画布事件队列| A
  UI -->|silo.terminal.*| T
```

- **Agent 循环**：只看到三个工具的 schema 与结果摘要。
- **CanvasManager**：类型注册表 + 实例表 + 布局 + 操作路由；数据类操作在 Rust 执行，视图类操作经前端 RPC。
- **TerminalManager**：进程会话表 + 输出环形缓冲 + 输入通道。
- **渲染层**：左侧对话，右侧/底部画布坞（dock）；画布类型由前端注册表渲染，自定义类型走沙箱 iframe。

---

## 4. 工具面

### 4.1 `todo`：计划 + 状态文档（合并原 `deliver`）

```json
{
  "name": "todo",
  "description": "维护任务计划与状态文档。新增/修改/勾选/删除计划项；用 action=doc 就地更新状态文档。",
  "parameters": {
    "type": "object",
    "properties": {
      "action": {
        "type": "string",
        "enum": ["add", "update", "done", "remove", "list", "doc"]
      },
      "id": { "type": "string", "description": "目标项 id 或序号；add 时省略" },
      "title": { "type": "string" },
      "criteria": { "type": "string", "description": "可判定的完成标准" },
      "state": { "type": "string", "enum": ["pending", "in_progress", "blocked", "done"] },
      "detail": { "type": "string", "description": "补充说明；blocked 时必填" },
      "section": {
        "type": "string",
        "enum": ["criteria", "status", "evidence", "hypotheses", "assumptions"]
      },
      "content": { "type": "string", "description": "action=doc 时该节的新内容；evidence 追加" }
    },
    "required": ["action"]
  }
}
```

变更点：

- `deliver` 的四个 section 原样迁入 `action=doc`，语义不变（证据只写命令 + 退出码 + 摘要 / 路径 / diff）。
- `blocked` 必须有 `detail`；连续 3 次 blocked 自动 `skipped`（沿用 A4）。
- 每次写操作触发 `plan` / `progress` 事件；`progress` 画布因此实时刷新。

### 4.2 `terminal`：终端会话管理

一个工具，`action` 覆盖完整生命周期：

| action | 作用 | 风险 |
| --- | --- | --- |
| `open` | 新建会话（`name`、`cwd`、`shell`），返回 `sessionId` | write |
| `exec` | 在会话中执行命令并等待（`timeoutSec`，默认 120；超时标记 `timeout`） | write |
| `run` | 在会话中后台启动，立即返回 `sessionId` + `pid` | write |
| `read` | 从 `cursor` 读取新输出（`limit` 行 / `maxChars`），返回新 cursor | read |
| `write` | 向会话 stdin 发送文本/按键（`"y\n"`、`"\u0003"`） | write |
| `status` | 单个会话状态：`starting/running/exited/killed`、`exitCode`、`pid`、`cursor`、末尾输出 | read |
| `list` | 列出本任务/本工作区的会话 | read |
| `kill` | 终止会话进程树 | control（仅限本会话） |

```json
{
  "name": "terminal",
  "description": "终端会话管理器。open 建会话；exec 等待执行；run 后台运行；read 拉取新输出；write 向进程输入；status/list 查看状态；kill 结束。",
  "parameters": {
    "type": "object",
    "properties": {
      "action": {
        "type": "string",
        "enum": ["open", "exec", "run", "read", "write", "status", "list", "kill"]
      },
      "session": { "type": "string", "description": "会话 id；exec/run 省略时用当前默认会话（自动创建）" },
      "command": { "type": "string", "description": "exec/run 必填；非交互命令" },
      "cwd": { "type": "string", "description": "工作区内相对或绝对路径；open/exec 可用" },
      "name": { "type": "string", "description": "open 时的会话名" },
      "shell": { "type": "string", "enum": ["cmd", "powershell"], "description": "open 时可选" },
      "timeoutSec": { "type": "number", "description": "exec 超时，默认 120，上限 600" },
      "text": { "type": "string", "description": "write 发送的内容，支持 \\n 与 \\u0003" },
      "cursor": { "type": "number", "description": "read 起始游标；省略则从当前末尾继续" },
      "limit": { "type": "number", "description": "read 最大行数，默认 200" },
      "maxChars": { "type": "number", "description": "read 最大字符数，默认 12000" }
    },
    "required": ["action"]
  }
}
```

关键语义：

- `exec` 与 `run` **写同一个会话输出缓冲**；`exec` 只是「启动后等到结束或超时」。
- `read` 不会丢数据：环形缓冲保留每会话最近 256 KB，游标按字符偏移；被截断时返回 `droppedChars`。
- `write` 不等待回显；写完由模型 `read` 或 `status` 确认。
- 默认会话：每个任务一个 `main` 会话，`cwd` = 工作区根；`exec`/`run` 省略 `session` 时隐式复用。
- 环境变量沿用 B3：注入 `SILO_LOG_DIR`、`SILO_SESSION_ID`，模型可 `exec { command: "type %SILO_LOG_DIR%\\<session>.jsonl" }`。
- 交互式命令不再一律拒绝：`exec` 遇到 `vim`/`npm init` 之类返回 `needsInput:true` 的提示，模型可改用 `run` + `read` + `write`；但提示词仍要求优先使用非交互参数（`-y`、`--no-edit`、`CI=1`）。

审批：

- `open / exec / run / write` 走现有 write 审批；`status / read / list` 自动放行；`kill` 自动放行（只能杀自己会话）。
- 同一会话的连续 `write` 不重复审批；新的 `exec/run` 仍逐条审批，Allow All 时全部自动。

### 4.3 `canvas`：画布与页面控制

```json
{
  "name": "canvas",
  "description": "控制工作区页面：打开/关闭/聚焦画布、调整分屏布局、定义自定义画布类型，以及对某个画布执行句柄操作（相当于 Canvas.operate(canvasId, op, args)）。",
  "parameters": {
    "type": "object",
    "properties": {
      "action": {
        "type": "string",
        "enum": ["list", "open", "close", "focus", "layout", "operate", "define", "remove", "state"]
      },
      "canvasId": { "type": "string", "description": "目标画布实例；省略 action 时默认按 operate 处理" },
      "type": { "type": "string", "description": "open/define 的画布类型 id，如 files/browser/progress/terminal/custom 类型" },
      "title": { "type": "string" },
      "params": { "type": "object", "description": "open 时的初始参数（如 path/url）" },
      "placement": {
        "type": "object",
        "properties": {
          "slot": { "type": "string", "enum": ["right", "bottom", "float", "max"] },
          "mode": { "type": "string", "enum": ["tab", "stack"] },
          "index": { "type": "number" }
        }
      },
      "layout": {
        "type": "object",
        "properties": {
          "mode": { "type": "string", "enum": ["single", "split-right", "split-bottom", "max"] },
          "ratio": { "type": "number", "description": "0.2–0.8，画布占比" },
          "chatVisible": { "type": "boolean" }
        }
      },
      "op": { "type": "string", "description": "operate 的句柄名，由画布类型声明" },
      "args": { "type": "object", "description": "operate 的参数" },
      "definition": {
        "type": "object",
        "description": "define 的自定义类型定义：typeId/title/files/ops/permissions/initialState"
      },
      "fromDir": { "type": "string", "description": "define 时从工作区目录读取 manifest 与资源" }
    }
  }
}
```

调用形态（提示词里也按这个写）：

```
Canvas.operate("cv_7f3a", "open", { "path": "src/app.js" })
→ {"name":"canvas","arguments":{"action":"operate","canvasId":"cv_7f3a","op":"open","args":{"path":"src/app.js"}}}
```

便捷省略：出现 `canvasId` 且未写 `action` 时按 `operate` 处理；`action=open` 不传 `canvasId`，返回新 id。

### 4.4 工具规划（A2 的更新）

- 目录从 `terminal / web_search / fetch_page / log_read` 改为 `canvas / terminal`；`todo` 仍由 `todo` 布尔决定。
- 规则：
  - 需要展示/对照/协作 → `canvas`；
  - 需要读文件、跑命令、写文件 → `terminal`；
  - 预计 3 步以上 → `todo=true`。
- `canvas` 默认始终开放（它也是「不再新增 GUI 工具」的补偿）；`terminal` 受 `config.terminalEnabled` 控制。
- 旧 session 的 `toolPlan` 归一化映射：`web_search|fetch_page → canvas`，`log_read → terminal`，`terminal → terminal`，`todo` 保留。
- 规划失败兜底：`["canvas", "terminal"] + todo=true`。

---

## 5. Canvas 系统

### 5.1 数据模型

```rust
pub struct CanvasType {
    pub id: String,              // files / browser / progress / terminal / diff / doc / form / <custom>
    pub title: String,
    pub description: String,
    pub source: TypeSource,      // Preset | Custom
    pub ops: Vec<OpDef>,
    pub permissions: Vec<String>,// 仅自定义类型使用
    pub initial_state: Value,
}

pub struct CanvasInstance {
    pub id: String,              // cv_ + 6 hex
    pub session_id: String,
    pub type_id: String,
    pub title: String,
    pub placement: Slot,         // Right | Bottom | Float | Max
    pub order: u32,
    pub state: Value,            // 视图状态，持久化，≤64KB
    pub rev: u64,                // 每次成功 op +1
    pub opened: bool,
    pub created_at: u64,
}

pub struct WorkspaceLayout {
    pub mode: LayoutMode,        // Single | SplitRight | SplitBottom | Max | Float
    pub ratio: f32,              // 0.2..0.8
    pub chat_visible: bool,
    pub active: Option<String>,
    pub right: Vec<String>,      // 画布 id，按标签顺序
    pub bottom: Vec<String>,
}

pub struct OpDef {
    pub name: &'static str,
    pub description: &'static str,
    pub risk: Risk,              // Read | Write | Control
    pub params: Value,           // JSON Schema
    pub executor: Executor,      // Backend | Frontend | Custom
}
```

实例上限：每会话同时打开 ≤ 6 个；超出时 `open` 返回错误并提示先 `close` 或复用。

### 5.2 双端协作协议

每个类型必须交付两件东西：

1. **可视界面**（前端渲染）：用户能看、能点、能输入。
2. **句柄函数表**（`ops`）：agent 通过 `canvas` 工具调用。

```mermaid
sequenceDiagram
  participant M as 模型
  participant R as CanvasManager(Rust)
  participant H as Canvas Host(JS)
  participant V as 画布视图/iframe
  participant U as 用户

  M->>R: canvas.operate(cv1, "open", {path})
  R->>H: event canvas-op {reqId, cv1, open, args}
  H->>V: 执行/渲染
  V-->>H: 视图状态
  H-->>R: canvas_op_result {reqId, ok, data, state}
  R-->>M: 工具结果 {ok, rev, data, state}
  U->>V: 点击/输入
  V-->>H: canvas-user {action, detail}
  H-->>R: canvas 用户事件
  R-->>M: 下一轮追加【画布事件】系统消息
```

操作结果统一结构：

```json
{
  "ok": true,
  "canvasId": "cv_7f3a",
  "op": "open",
  "rev": 7,
  "data": { "path": "src/app.js", "kind": "text", "bytes": 18234, "truncated": false },
  "state": { "tabs": ["src/app.js"], "active": "src/app.js" },
  "ui": { "opened": true, "slot": "right" }
}
```

- `data`：本次操作特有结果，给模型看的摘要（文本类默认 ≤ 8–12 KB）。
- `state`：当前视图快照（标签、活动项、URL、滚动位等），小且稳定。
- `ui`：是否需要前端动作（自动打开、聚焦、提示）。
- 失败：`{ok:false, error:"...", hint:"..."}`，不改变 `rev`。

路由：

- **Backend 执行**：`files.list/read/search`、`browser.search/read` 等数据操作。Rust 直接执行，随后 emit `canvas-update` 让 UI 同步。
- **Frontend 执行**：`focusItem`、`scroll`、`select`、`ask` 等视图操作。Rust emit `canvas-op` 并等待 `canvas_op_result`（超时 5s）。
- **Custom 执行**：转发到沙箱 iframe（超时 10s）。

并发：每个画布一把异步锁，操作串行；用户操作与 agent 操作冲突时以 `rev` 大者为准，并在下一次 `state` 中体现。

### 5.3 预设类型与句柄

| 类型 | 可见 UI | 句柄（op → 返回） | 风险 |
| --- | --- | --- | --- |
| `files` | 目录树 + 标签页 + 文件预览（复用 `app_preview`：文本/图片/diff/Markdown/HTML） | `open(path)`、`list(path)`、`read(path,maxBytes?)`、`search(query,glob?)`、`reveal(path)`、`closeTab(path)`、`state` | read |
| `browser` | 地址栏 + 后退/前进 + 页面 iframe + 正文模式 + 结果列表 | `search(query,count?)`、`open(url)`、`read(url?,maxChars?)`、`links(limit?)`、`back`、`forward`、`reload`、`state` | read（网络只读） |
| `progress` | 计划列表（状态/完成标准/阻塞原因）+ 状态文档 + 证据 + 时间线 | `refresh`、`focusItem(id)`、`expandItem(id,expanded)`、`showSection(section)`、`state` | read（写只走 `todo`） |
| `terminal` | 会话标签 + 输出区 + 输入行 + 状态徽标 | `select(sessionId)`、`clear(sessionId)`、`scroll(sessionId,to)`、`send(sessionId,text)`、`state` | send 为 write，其余 read |
| `diff` | 文件 diff / patch 视图，hunk 导航 | `openPath(path)`、`openPatch(patch,title?)`、`nextHunk`、`prevHunk`、`state` | read |
| `doc` | Markdown 报告/产物视图 | `render(markdown,title?)`、`append(markdown)`、`setTitle(title)`、`state` | read |
| `form` | 问题卡片（文本/单选/确认）+ 提交 | `ask(questions)`（返回 pending）、`state` | read（收集输入） |

说明：

- **网页能力迁移**：`browser.search` 调现有 `search.rs`；`browser.read` 用现有 `fetch_page` 的抓取与正文提取。用户能看到结果列表与实际页面，agent 拿到摘要。`browser.open` 对 `X-Frame-Options`/CSP 拦截自动降级为正文模式。
- **文件展示迁移**：`files` 取代 `#previewLayer`；`Ctrl+K C` 改为打开/聚焦 files 画布。路径仍走工作区 canonicalize 校验。
- **进度迁移**：对话上方的进度摘要行保留为「打开/聚焦 progress 画布」的入口；状态文档浮层可由 progress 画布的 `showSection` 打开编辑，用户修改写回同一 `progress`。
- **终端可见**：`terminal` 会话打开后自动出现 terminal 画布（可配置 `autoShow`），用户可以直接在画布输入，与 agent 共用同一会话。
- **用户输入闭环**：`form.ask` 立即返回 `{pending:true, questionIds}`；用户提交后产生 `canvas-user {action:"submit", values}`。若 agent 正在运行则进入下一轮；若已空闲，前端调用 `agent_notify` 唤醒一次续跑（见 §7）。这样 agent 不必阻塞等待，也不会丢掉用户答案。

### 5.4 自定义画布类型

#### manifest

```json
{
  "typeId": "deck",
  "title": "演示看板",
  "description": "把 Markdown 幻灯片做成可翻页的看板",
  "version": 1,
  "entry": "index.html",
  "permissions": ["files.read"],
  "ops": [
    {
      "name": "setDeck",
      "description": "载入幻灯片",
      "risk": "read",
      "params": {
        "type": "object",
        "properties": { "markdown": { "type": "string" } },
        "required": ["markdown"]
      }
    }
  ],
  "initialState": { "slide": 0 }
}
```

定义方式二选一：

```json
// 内联
{"action":"define","definition":{
  "typeId":"deck","title":"演示看板",
  "files":{"index.html":"...","app.js":"...","style.css":"..."},
  "ops":[...],"permissions":["files.read"],"initialState":{"slide":0}
}}
// 先用 terminal 写文件，再注册目录
{"action":"define","fromDir":"tools/my-canvas"}
```

#### 存储

```
<data>/canvas-types/<typeId>/
  manifest.json
  index.html
  app.js
  style.css
```

- 总计 ≤ 512 KB，单文件 ≤ 128 KB；文件名白名单 `[A-Za-z0-9._-]+`，禁止 `..`。
- 注册表 `registry.json` 记录类型元数据；删除类型时先关闭其所有实例。

#### 沙箱与桥

- 自定义页面通过 `silo-canvas://<typeId>/index.html` 加载（Windows 上落地为 `http://silo-canvas.localhost/<typeId>/...`），与现有 `silo-img` 同一套 `register_uri_scheme_protocol` 机制。
- iframe：`sandbox="allow-scripts"`（无 same-origin、无 popup、无 top 导航、无表单提交）；`referrerpolicy="no-referrer"`。
- 响应头 CSP：`default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none'`。
- 父页面 CSP 增加 `frame-src 'self' http://silo-canvas.localhost http://silo-img.localhost https: http:;`（browser 画布需要远程页面）。
- 提供只读 SDK `sdk.js`：

```js
Canvas.ready({ slide: 0 });
Canvas.on("setDeck", async (args, ctx) => {
  ctx.setState({ slide: 0 });
  render(args.markdown);
  return { slides: count };
});
document.querySelector("#next").onclick = () => {
  const s = Canvas.getState().slide + 1;
  Canvas.setState({ slide: s });
  Canvas.emit({ action: "slideChanged", slide: s }); // 变成 canvas-user 事件
};
```

- 桥消息：

| 方向 | 消息 |
| --- | --- |
| Host → iframe | `{type:"canvas:init", canvasId, state}` · `{type:"canvas:op", reqId, op, args}` · `{type:"canvas:event", event}` |
| iframe → Host | `{type:"canvas:ready"}` · `{type:"canvas:result", reqId, ok, data, state}` · `{type:"canvas:state", state}` · `{type:"canvas:emit", event}` |

- Host 校验：`event.source === iframe.contentWindow`、`reqId` 在 pending 表、`op` 在 manifest 白名单、参数 ≤ 64 KB、超时 10s 即销毁挂起请求。
- 能力经 host 代理：`ctx.callHost("files.read", {...})`。默认无权限；manifest 声明并由用户在 `define` 审批时确认。`terminal.exec` 之类高风险能力默认拒绝，需逐次审批。

#### 定义审批

- `canvas.define` / `canvas.remove` 为 control 风险，弹审批卡片：类型 id、标题、文件清单与大小、权限列表、ops 列表、打开预览。
- 用户可直接在设置里删除自定义类型；删除会关闭实例并清理目录。
- Allow All 时不弹卡片，但仍写入审计日志。

### 5.5 布局与分屏

布局模式：

| 模式 | 说明 |
| --- | --- |
| `split-right`（默认） | 对话左、画布右；分割条可拖，比例 0.2–0.8，键盘可调 |
| `split-bottom` | 对话上、画布下（适合终端/日志） |
| `max` | 画布占满，对话收成顶部一条摘要；`Esc` 恢复 |
| `float` | 画布浮层（沿用 `layer` 材质），适合临时表单/预览 |
| `single` | 只看对话（画布实例保留，不显示） |

- 一个槽位内多个画布用**标签页**；`mode:"stack"` 时上下堆叠（最多 2 个）。
- `canvas.open` 未指定 `placement` 时：根据类型给默认值（terminal → bottom，form → float，其余 right）。
- 用户操作（拖分割条、切标签、关闭、最大化）全部写回 Rust 布局并存盘；同时生成 `canvas-user` 事件。
- 窄窗口（< 760px）：坞改为全屏切换，标签栏固定在顶部；对话与画布二选一。
- 打开画布**不抢输入焦点**，除非 `action=focus` 或 `placement.slot="float"`（浮层自动聚焦一次）。

### 5.6 生命周期与持久化

```
<data>/canvases/<sessionId>.json

{
  "layout": { "mode": "split-right", "ratio": 0.42, "chat_visible": true, "active": "cv_1" },
  "instances": [
    { "id": "cv_1", "type": "files", "title": "文件", "slot": "right", "order": 0,
      "state": { "tabs": ["src/app.js"], "active": "src/app.js", "scroll": 0 } },
    { "id": "cv_2", "type": "progress", "title": "进度", "slot": "right", "order": 1, "state": {} }
  ]
}
```

- 画布实例**属于会话**：切换会话时卸载旧画布、恢复新会话的布局与状态。
- 应用重启恢复最后会话的画布布局；`files/browser/progress/doc/diff/form` 可恢复；`terminal` 画布恢复为「会话已结束」占位。
- 终端进程本身不跨重启持久化；仅保留会话元数据用于审计（可选）。
- 状态大小上限 64 KB/实例；超出时前端只保留关键字段并回传 `stateTruncated:true`。

---

## 6. 终端会话管理器

### 6.1 会话模型

```rust
pub struct TerminalSession {
    pub id: String,                 // t_ + 6 hex
    pub session_id: String,         // 所属 Silo 任务会话
    pub name: String,
    pub cwd: PathBuf,
    pub shell: Shell,               // Cmd | PowerShell
    pub status: SessionStatus,      // Starting | Running | Exited(i32) | Killed
    pub pid: Option<u32>,
    pub created_at: u64,
    pub last_active: u64,
    pub output: RingBuffer,         // 256 KB
    pub cursor: u64,                // 已返回给模型的字符偏移
    pub waiters: Vec<PendingExec>,
}
```

### 6.2 实现选型

| 方案 | 优点 | 缺点 | 结论 |
| --- | --- | --- | --- |
| 长驻 `cmd.exe /Q /K` + 管道 stdin/stdout | 改动最小，复用现有 Job Object | 无 PTY：提示符/颜色/交互程序表现差；管道缓冲可能延迟 | **v1 过渡** |
| ConPTY（`portable-pty` crate） | 真终端语义，`write` 可靠，适合 `npm init` 等 | 引入依赖与 ANSI 输出，前端需要 xterm 或 ANSI 清洗 | **目标方案** |

设计按 ConPTY 写，保留 `Shell::Pipe` 作为降级开关（`config.terminalPty=false`）。

- Windows 上使用 Job Object 包住进程树（沿用 `terminal.rs` 现有实现），关闭会话时 `TerminateJobObject`。
- 输出统一进入环形缓冲，同时节流 emit `terminal-output {sessionId, chunk}` 给 UI（≤ 20 次/秒，合并小块）。
- 单会话同时只允许一个 `exec` 等待者；`run` 不占用等待者。

### 6.3 状态机

```mermaid
stateDiagram-v2
  [*] --> Starting: open
  Starting --> Running: 进程创建成功
  Starting --> Exited: 创建失败
  Running --> Running: exec/run/write/read
  Running --> Exited: 进程退出（记录 code）
  Running --> Killed: kill / 超时强杀
  Exited --> [*]
  Killed --> [*]
```

- `exec` 超时：先发 `Ctrl+C`（可配置），2s 后仍不退出则杀进程树；结果 `killed_by:"timeout"`。
- `cancel`（用户停止任务）：终止该任务下所有 `exec` 等待，按配置保留或关闭后台 `run` 会话；提示词要求 agent 在取消时把进度写入状态文档。

### 6.4 输出与上下文控制

- 模型默认只看到 `exec` 的 `stdout+stderr` 尾部（≤ 12 KB）与退出码。
- `run` 只返回 `sessionId/pid`，由模型主动 `read`，避免服务日志淹没上下文。
- `read` 返回：

```json
{
  "session": "t_ab12cd",
  "status": "running",
  "cursor": 12840,
  "nextCursor": 15320,
  "droppedChars": 0,
  "text": "...",
  "truncated": false
}
```

- 终端画布的完整输出不进入模型上下文，只有 `read` 的摘要进入。

### 6.5 审批与安全

- `open/exec/run/write` → write 审批（沿用 `approval.rs`）；`status/read/list/kill` → 自动。
- 工作目录必须落在工作区内（与现有 `terminal` 一致）；`cwd` 越界拒绝。
- 交互式分类器保留，但只作为提示：返回 `needsInput` 与建议（改用 `run` + `read` + `write`），不直接拒绝。
- 禁止 `sudo`、`ssh-keygen` 等已知密码提示命令；发现时返回错误并建议非交互替代。
- 所有 `exec/run/write` 写入审计日志（参数、会话、退出码摘要）。

---

## 7. 事件、IPC 与前端接入

### 7.1 新增命令（前端 ↔ Rust）

```text
canvas_list(sessionId) -> {layout, instances, types}
canvas_open(args) -> canvas
canvas_close(canvasId)
canvas_layout(layout)
canvas_operate(canvasId, op, args) -> result        // 用户侧入口，复用同一路由
canvas_op_result(reqId, result)                     // 前端回传
canvas_define(definition | fromDir) -> type
canvas_remove(typeId)
canvas_get_state(canvasId) -> {state, rev}

terminal_open({name,cwd,shell}) -> session
terminal_exec({session,command,timeoutSec}) -> result
terminal_run({session,command}) -> {session,pid}
terminal_read({session,cursor,limit,maxChars}) -> result
terminal_write({session,text}) -> {ok,cursor}
terminal_status(session) -> session
terminal_list() -> [session]
terminal_kill(session) -> {ok}

agent_notify(event) -> {queued|started}             // 空闲时唤醒续跑
```

### 7.2 事件（Rust → 渲染层）

| 事件 | 载荷 | 用途 |
| --- | --- | --- |
| `canvas-types` | `{types}` | 类型注册表变化 |
| `canvas-open` | `{canvas, layout}` | 新画布 |
| `canvas-update` | `{canvasId, state, rev}` | 视图状态同步 |
| `canvas-close` | `{canvasId, layout}` | 关闭 |
| `canvas-layout` | `{layout}` | 布局变化 |
| `canvas-op` | `{reqId, canvasId, op, args}` | 请求前端执行 |
| `terminal-output` | `{sessionId, chunk, cursor}` | 终端画布流式输出 |
| `terminal-status` | `{sessionId, status, exitCode}` | 会话状态变化 |

### 7.3 画布事件回灌给模型

- Rust 维护 `pending_canvas_events: Vec<CanvasEvent>`（每会话，最多 20 条，合并同类）。
- 每次模型调用前，若队列非空，在**稳定前缀之后**追加：

```text
【画布事件】
- cv_1(files)：用户打开了 src/app.js
- cv_3(form)：用户提交了 Q1=是，Q2=本周五
```

- 注入后清空；完整快照可用 `canvas action=state` 或 `canvas action=list` 获取。
- 用户空闲时提交表单/在浏览器里点开链接：前端调用 `agent_notify`，若没有运行中的任务则用 `agent_resume(resume:"continue")` 启动一轮，避免「用户操作了但 agent 不知道」。

### 7.4 前端结构

```
src/renderer/canvas/
  host.js          // 坞、分割条、标签、生命周期
  registry.js      // 类型 id -> {mount, ops}
  types/files.js
  types/browser.js
  types/progress.js
  types/terminal.js
  types/diff.js
  types/doc.js
  types/form.js
  custom.js        // iframe 桥 + SDK 注入
```

DOM：

```html
<div id="workspace">
  <main id="chatPane">…现有 stage 内容…</main>
  <div id="dockSplitter" role="separator" aria-orientation="vertical"></div>
  <aside id="canvasDock">
    <div id="canvasTabs" role="tablist"></div>
    <div id="canvasStack"></div>
  </aside>
</div>
```

- 复用 `ui-kit` 的 `tabs`（roving）、`splitter`（键盘调整）、`dialog`（float 模式）、`toast`（操作失败）。
- 画布内输入框/终端输入保持原生键盘行为，不接管 `Ctrl+C` 等。
- `Esc`：浮层关闭；`max` 模式返回分屏；否则聚焦对话输入框。
- `Ctrl+K C`：打开/聚焦 files 画布；`Ctrl+K P`：打开/聚焦 progress 画布；`Ctrl+K T`：打开/聚焦 terminal 画布。

### 7.5 CSP 与协议

- `index.html` 的 CSP 增加：
  `frame-src 'self' http://silo-canvas.localhost https: http:;`
  自定义画布还需要 `script-src` 能加载 `http://silo-canvas.localhost`（或让 SDK 由父层注入到 iframe，避免改 script-src）。
- 注册协议：`register_uri_scheme_protocol("silo-canvas", …)`，只服务 `<data>/canvas-types/` 下的文件，路径 canonicalize + 前缀校验。
- 远程网页 iframe 需要 `default-src`/`frame-src` 放行；如果 Tauri WebView2 对混合内容有限制，browser 画布可改用「正文模式 + 外部打开」兜底。

---

## 8. Prompt 与上下文策略

### 8.1 系统提示新增（固定段，保持稳定）

```text
【工作区】
你通过三个工具控制整个工作区：
- todo：维护计划与状态文档；
- terminal：终端会话，读写文件、跑命令、跑测试；
- canvas：打开/关闭/布局画布，并用 Canvas.operate(canvasId, op, args) 操作画布。

页面就是你的手。需要让用户看到结果、对比文件、展示进度、收集选择时，主动打开或操作画布；
不要只在最终答复里贴大段内容。给用户看的中间产物优先放进画布。

文件画布只读；任何写入都用 terminal。网页检索用 browser 画布的 search/open/read，不要臆造来源。
```

### 8.2 动态段（追加在稳定前缀之后）

每次调用前按需追加：

```text
【工作区状态】
布局：split-right（画布占比 0.42）
画布：cv_1 files[活动] · cv_2 progress
```

```text
【画布事件】
- cv_1(files)：用户打开了 src/app.js
```

- 不在固定段写画布 id、时间、比例，避免缓存失效。
- 工具 schema 顺序固定；三个工具的描述保持常量。
- 画布操作结果只回摘要；大文件/长网页由 `read` 主动拉取，避免上下文膨胀。

---

## 9. 迁移与实施

### 阶段 0：收口与映射（0.5 人日）

- 新增本文档；在 `next-phase-plan.md` 标记 B2 被替代。
- `prompt.rs` 工具目录改为 `canvas/terminal`，加旧计划归一化映射。
- `tool_title`、`risk_of_tool`、`tool_specs` 改为表驱动。

**验收**：旧 session 的 `toolPlan` 能映射到新工具；`cargo check` 通过。

### 阶段 1：终端会话管理器（2–3 人日）

- 新建 `src-tauri/src/terminal/`（`manager.rs`、`session.rs`、`pty.rs`）。
- `terminal` 工具实现 8 个 action；`exec/run` 复用现有 Job Object 与审批。
- 前端 `terminal` 画布：会话标签、输出区、输入行；`terminal-output` 流式渲染。
- 更新提示词与 `agent::tools::terminal` 测试。

**验收**：

- 后台 `run` 一个每秒输出的脚本 → `status` 显示 running → `read` 拿到增量 → `kill` 后状态 exited/killed；
- `exec` 超时被终止且返回 `killed_by:"timeout"`；
- `write` 能把 `y\n` 送进交互进程；
- 审批与日志正常。

### 阶段 2：Canvas 骨架 + files/progress（2–3 人日）

- 新建 `src-tauri/src/canvas/`（`manager.rs`、`types.rs`、`ops.rs`）。
- 前端 `canvas/host.js` + `types/files.js`、`types/progress.js`，改造 `#app` 为 workspace 布局。
- `files` 复用 `app_preview` 能力；`progress` 订阅 `plan/progress` 事件。
- `canvas` 工具实现 `list/open/close/focus/layout/operate/state`。

**验收**：

- agent 能打开 files 画布并 `open("src/app.js")`，用户看到文件，对话区收窄；
- 用户点击文件产生 `canvas-user`，下一轮模型看到事件；
- 布局比例、活动标签重启后恢复；
- 预览层移除后 `Ctrl+K C` 仍可用。

### 阶段 3：browser/terminal/form/diff/doc（3–4 人日）

- `browser`：`search` 接 `search.rs`，`read` 接 `fetch_page` 抓取；iframe + 正文降级模式。
- `terminal` 画布接入阶段 1 的会话流。
- `form`：`ask` 与 `agent_notify` 闭环。
- 移除 `web_search`、`fetch_page`、`log_read`、`deliver` 工具与提示词分支。

**验收**：

- “查一下 X 并给我看页面” → agent 开 browser 画布、搜索、打开、读正文，最终答复带来源；
- 表单提交后空闲 agent 自动续跑；
- 旧工具名不再出现在 schema 中。

### 阶段 4：自定义画布（3–5 人日）

- `silo-canvas` 协议、`sdk.js`、manifest 校验、沙箱桥、审批卡片、类型管理 UI。
- 示例类型（如 `deck`）与文档。

**验收**：

- agent `define` 一个自定义类型 → 用户审批 → `open` 显示 → `operate` 调用成功 → 用户点击产生事件；
- 越权 op、超时、超大文件、路径穿越、跨 iframe 消息均被拒绝；
- 删除类型后实例关闭、目录清理。

### 阶段 5：打磨（按需）

- 每会话恢复、窄屏布局、键盘全路径、a11y、性能（输出节流、iframes 懒挂载）。
- 对照实验：带画布 vs 纯文本交付的任务完成质量/轮数。

### 上下文：不做压缩

本设计不引入任何历史折叠 / 摘要压缩。历史只追加，靠前缀缓存；任务进度由 `todo` 的状态文档承载，旧细节用 `terminal` 检索日志与产物。画布结果只回摘要、大内容按需 `read`，是为了控制单次工具结果体积，不是压缩历史。

---

## 10. 风险与取舍

| 风险 | 影响 | 对策 |
| --- | --- | --- |
| 工具 schema 变更使前缀缓存一次性失效 | 首次成本上升 | 迁移只做一次；之后 schema 冻结；动态状态只追加 |
| 画布 RPC 增加延迟 | 视图操作变慢 | 数据操作走 Rust；前端操作 5s 超时；并行打开 |
| 自定义画布是代码执行面 | 安全风险 | sandbox + 独立协议 + CSP + host 代理 + 定义审批 + 默认零权限 |
| 浏览器画布被 X-Frame-Options 拦截 | 用户看不到页面 | 自动降级正文模式 + 「外部打开」 |
| agent 过度开画布 | 页面拥挤、注意力分散 | 每会话 ≤ 6 个；提示词要求复用；UI 自动聚焦最近使用 |
| 用户与 agent 同时操作 | 状态覆盖 | 每画布串行 + `rev`；用户操作进入事件流 |
| ConPTY 兼容性 | 终端行为异常 | 保留管道模式开关；先做 v1 管道再切 PTY |
| 长输出/大文件进上下文 | token 爆炸 | 结果摘要 ≤ 12 KB；`read` 显式拉取；环形缓冲 |
| 表单/画布事件无人消费 | agent 漏掉用户输入 | `agent_notify` 唤醒 + 事件队列上限与合并 |
| 旧会话兼容 | 续跑失败 | `toolPlan` 名称映射；未知画布类型回退为 doc 画布提示 |

---

## 11. 待确认

1. 终端底层先做管道还是直接上 ConPTY？（建议：先管道 + 接口按 PTY 设计，阶段 1 后半切 ConPTY）
2. `todo` 是否始终开放？（建议：保留规划开关，但多步任务默认 true）
3. 进度面板是否完全并入 progress 画布，还是保留对话上方摘要行？（建议：摘要行保留作为入口，细节进画布）
4. 自定义画布是否允许声明 `browser`/`terminal` 权限？（建议：`browser` 允许只读；`terminal` 默认禁止）
5. 浏览器画布是否接受「被拦截就降级正文」的体验，还是需要内嵌 WebView2 子窗口？（建议：先降级，后续再评估多 WebView）

---

## 12. 实现说明（v1，2026-12-12）

| 项 | 落地情况 |
| --- | --- |
| 工具面 | `todo`（含 `action=doc`）/ `terminal` / `canvas`；`deliver`、`log_read`、`web_search`、`fetch_page` 已从 schema 移除，旧 session 的 `toolPlan` 与续跑调用自动映射 |
| 终端 | `src-tauri/src/terminal/mod.rs`：会话表 + 256KB 字符环形缓冲 + 游标读取；`exec/run` 时启动进程（管道 stdin/stdout，无 PTY），`write` 依赖已有进程；Job Object 收尾 |
| Canvas | `src-tauri/src/canvas/`：7 个内置类型 + 自定义类型；`<data>/canvases/<session>.json` 持久化布局与实例；`files/browser/doc/form/diff` 的数据类句柄在 Rust 执行，视图类句柄经 `canvas-op` 前端 RPC（5s），自定义画布 10s |
| 自定义画布 | `<data>/canvas-types/<typeId>/` + `manifest.json`；`silo-canvas://<typeId>/<file>`（Windows 为 `http://silo-canvas.localhost`）+ `/sdk.js`；iframe `sandbox=allow-scripts`，响应头 CSP 锁死能力；op 白名单/参数大小/路径穿越均校验 |
| 前端 | `src/renderer/canvas/{host,types,custom}.js` + `canvas.css`；`#workspace` 分屏、标签、分割条、最大化；`Ctrl K C/O/T/W` 与 composer「画布」按钮 |
| 事件 | Rust 统一走 `canvas-event` 频道；画布用户操作进入 `pending_canvas_events`，下一轮模型调用前以【画布事件】注入 |
| 已知取舍 | ① 终端为命令级进程，不是长驻交互 shell；② 网页画布 v1 用正文模式 + 系统浏览器打开（不内嵌受限网页）；③ `agent_notify` 命令已提供，前端目前用合成用户消息续跑表单提交 |
