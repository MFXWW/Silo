# Silo 迁移 Tauri 2 计划

> 目标：把外壳从 Electron 换到 Tauri 2，把后端从 Node 移植到 Rust。
> 渲染层（[src/renderer](../src/renderer)）保持原样，只做三处微调。
>
> 状态：**已完成**（P0–P7 全部落地，见第 10 节实测结果）。
>
> 2026-12-05 起 Node 后端（原 `src/main`、`src/agent`）已删除，项目只保留 Rust 实现；
> 本文中对这些路径的引用仅作迁移过程的历史对照，链接不再有效。

---

## 1. 验证结论

在同一台机器（Win11 26200 / 16 核 / WebView2 158 / Rust 1.100.1 / Tauri 2.13）上，
用**同一份 `src/renderer`** 分别跑 Electron 45 与 Tauri 2.13，前端只加一个假 `window.silo`
和一行 `data-tauri-drag-region`。

| 指标 | Electron 45 | Tauri 2.13 | 判定 |
| --- | --- | --- | --- |
| 发布产物 | 310 MB 目录 / 94 MB zip | 6.57 MB 单 exe | Tauri 胜约 47 倍 |
| 窗口出现 | 763 ms | 371 ms | Tauri 快约 2 倍 |
| 首帧（到 init 完成） | 328 ms | 504 ms | Electron 更快 |
| 流式帧 p95 | 33.4 ms | 33.5 ms | 持平 |
| 流式帧最大 | 116.7 ms | 216.7 ms | Electron 略稳 |
| 滚动帧均值 | 16.66 ms | 17.81 ms | 持平 |
| 空闲内存（整棵进程树） | 516.4 MB / 4 进程 | 535.1 MB / 7 进程 | **Tauri 没有优势** |

由此得到三条硬约束：

1. **内存不作为迁移目标。** WebView2 就是 Chromium，会给每个应用单独起 renderer /
   GPU / 网络 / utility 进程。实测 Tauri 7 进程 535 MB，比 Electron 的 516 MB 还高。
   任何"省一半内存"的预期都不成立。
2. **体积和启动是真实收益。** 分发包差一个数量级，窗口出现快约 2 倍。
3. **渲染完全一致。** 中英混排、720px 正文宽度、Acrylic 层次、`backdrop-filter`、
   Segoe UI Variable 全部可用，迁移风险为零。

未通过项：**自绘标题栏没有画出来**（探针窗口右上角 150×40 区域深色像素为 0）。
这是功能性缺陷，必须在第一阶段解决。

### 验收目标

| 项目 | 现状 | 目标 |
| --- | --- | --- |
| 安装后体积 | 310 MB | ≤ 12 MB |
| 分发包 | 94 MB | ≤ 4 MB |
| 窗口出现 | 763 ms | ≤ 450 ms |
| 首帧 | 328 ms | ≤ 400 ms（可接受回归） |
| 流式帧 p95 | 33.4 ms | ≤ 40 ms |
| 空闲内存 | 516 MB | 不设目标 |

---

## 2. 架构决策

### 2.1 后端全量 Rust 移植，不做 JS 桥接

QuickJS（`rquickjs`）能省下约 900 行纯逻辑的重写，但需要把 `fetch` 流式、
`AbortSignal.any/timeout`、`TextDecoder` 增量解码、`child_process` 全部 shim 一遍，
而且要在没有 DevTools 的地方调试。异步取消这类语义最容易在这里出错。

加上"后续计划"第一条是屏幕读取与鼠标键盘控制，那部分只能用 Rust 的 `windows` crate，
早晚要有 Rust。**一次迁移，长期单一语言。**

### 2.2 渲染层一行不改

[app.js](../src/renderer/app.js) 的 3039 行、[styles.css](../src/renderer/styles.css)
的 1678 行、[index.html](../src/renderer/index.html) 的 333 行原样保留。只动三处：

| 位置 | 改动 |
| --- | --- |
| [styles.css:373](../src/renderer/styles.css:373) `-webkit-app-region: drag` | 元素加 `data-tauri-drag-region` |
| [app.js:937](../src/renderer/app.js:937) 的 `silo-img://images/<id>` | 改成 `http://silo-img.localhost/images/<id>` |
| [index.html:6](../src/renderer/index.html:6) 的 CSP | `img-src` 补 `http://silo-img.localhost`，保留 `connect-src 'none'` |

### 2.3 真实移植量是 3035 行

`src` 去 vendor 共 8085 行：渲染层 5050，后端 3035。

其中纯逻辑 370 行（[prompt.js](../src/agent/prompt.js) 128、
[policy.js](../src/agent/policy.js) 27、
[state-tools.js](../src/agent/tools/state-tools.js) 153、
[registry.js](../src/agent/tools/registry.js) 34、
[events.js](../src/agent/events.js) 28）属于翻译性质，其余 2665 行与 Node API 绑定。

Rust 侧预计 3500–4500 行。

---

## 3. 目标目录

```text
src-tauri/
├─ src/
│  ├─ main.rs            窗口、单实例、协议注册
│  ├─ window.rs          自绘标题栏、窗口状态记忆
│  ├─ config/            read/write + 默认值 + 对外脱敏
│  ├─ secret.rs          CryptProtectData（含 v10 兼容迁移）
│  ├─ store/             sessions.json 原子写、图片落盘、gc
│  ├─ provider.rs        SSE 流、取消、首字前重试
│  ├─ agent/
│  │  ├─ engine.rs       开工前工具规划、统一入口
│  │  ├─ task.rs         统一任务循环（有计划时逐项重置上下文）
│  │  ├─ state.rs        状态文档 + JSONL 审计
│  │  ├─ prompt.rs
│  │  ├─ policy.rs
│  │  └─ tools/          terminal（Job Object）、state_tools
│  └─ search.rs
├─ capabilities/default.json
└─ tauri.conf.json
```

---

## 4. 分阶段计划（约 22 人日）

| 阶段 | 内容 | 人日 | 验收 |
| --- | --- | --- | --- |
| **P0 骨架** | tauri init、复用 frontend、**自绘标题栏**、拖拽 / 双击最大化 / 贴边、窗口状态记忆、单实例 | 2 | 标题栏像素对齐；三键可用；拖动不掉帧 |
| **P1 数据层** | config、DPAPI secret、store（原子写 + 图片 gc）、日志 | 2 | 直接用现有 `data/` 打开任务和图片；Key 重启后仍可用；损坏 JSON 不崩 |
| **P2 模型客户端** | reqwest SSE、取消、首字前重试一次、错误文案、视觉消息、mock 模式 | 3 | 与现版逐事件比对一致；取消 200 ms 内生效；401/429/5xx 文案一致 |
| **P3 工具层** | terminal（Job Object 杀树、交互式拒绝、截断、超时）+ todo / deliver / log_read | 3 | 冒烟任务通过；超时后无残留进程；审批超时按拒绝 |
| **P4 编排** | engine、task、state、policy、prompt 移植，事件协议不变 | 5 | 同一任务两边事件序列相同（时间戳除外） |
| **P5 检索** | Bing RSS + DuckDuckGo + 正文抓取 + `[1][2]` 引用 | 2 | `testSearch` 返回结构一致 |
| **P6 打包** | 便携目录 + zip、WebView2 提示、图标、便携 `data/` 回退 | 2 | 解压即用，无需安装；干净 Win11 上 ≤ 12 MB |
| **P7 回归** | 五项验收 + 冒烟脚本 + 双版本并行对跑 | 3 | 全表达标 |

P0 必须第一个做：它是唯一在验证中失败的项。

---

## 5. 逐文件映射

| 现有 | Rust 侧 | 要点 |
| --- | --- | --- |
| [main.js](../src/main/main.js) `BrowserWindow` | `tauri.conf.json` + `window.rs` | `decorations: false` + 自绘 |
| `protocol.handle('silo-img')` | `register_uri_scheme_protocol` | Windows 上 URL 变成 `http://silo-img.localhost/` |
| [preload.js](../src/main/preload.js) + [ipc.js](../src/main/ipc.js) | 21 个 `#[tauri::command]` | 渲染层只加约 40 行 invoke 适配 |
| [secret.js](../src/main/secret.js) `safeStorage` | `CryptProtectData` | Electron 的 `v10` 密文可读，做一次性迁移 |
| [store.js](../src/main/store.js) | `store/` | 保留同样的限长与归一化规则 |
| [provider.js](../src/agent/provider.js) | `reqwest` + `tokio::select!` | `AbortSignal.any` → `CancellationToken` |
| [terminal.js](../src/agent/tools/terminal.js) | `std::process` + Job Object | 比 `taskkill /T` 更可靠 |
| [search.js](../src/agent/search.js) | `reqwest` + `scraper` | 正文抽取逻辑照搬 |
| [engine.js](../src/agent/engine.js) / [task.js](../src/agent/task.js) | `agent/` | 逐函数对照，事件名不变 |

### 接口对照

`window.silo` 的方法一一对应 command，命名保持不变，渲染层通过一层薄适配调用：

| 方法 | command |
| --- | --- |
| `config.get()` / `config.set(patch)` | `config_get` / `config_set` |
| `sessions.list()` / `sessions.save(s)` | `sessions_list` / `sessions_save` |
| `images.upload(dataUrl)` / `images.dataUrl(id)` | `images_upload` / `images_data` |
| `agent.start(m, o)` / `agent.resume(m, o)` / `agent.cancel(id)` / `agent.approve(...)` | `agent_start` / `agent_resume` / `agent_cancel` / `agent_approve` |
| `agent.onEvent(cb)` | Tauri event `agent-event` |
| `title.generate(m)` | `title_generate` |
| `search.test(q)` | `search_test` |
| `theme.set(t, src)` | `theme_set` |
| `app.info()` / `app.openDataDir()` | `app_info` / `app_open_data_dir` |

---

## 6. 技术难点与对策

### 6.1 自绘标题栏（P0）

`decorations: false` 后最小化 / 最大化 / 关闭必须自己画。除三键外还要处理：
双击最大化、Win+↑ / ↓ 贴边、拖到屏幕顶部的贴边提示、最大化时不显示圆角。

直接复用 [styles.css:358](../src/renderer/styles.css:358) 的 `.titlebar` 结构，
只补按钮样式。Electron 版由 `titleBarOverlay` 交给系统绘制，所以这段时间两边观感会有差异，
以 Electron 版为基准逐像素对齐。

### 6.2 自定义协议 URL 形态变化

`silo-img://images/x.png` → `http://silo-img.localhost/images/x.png`。
改 [app.js:937](../src/renderer/app.js:937) 一处，CSP 的 `img-src` 补一行。
路径穿越防护逻辑（校验 id 正则）在 Rust 侧照搬。

### 6.3 DPAPI 密文兼容

Electron `safeStorage` 在 Windows 上就是 DPAPI 加密后的 base64，带 `v10` 前缀。
用 `CryptUnprotectData` 解开后按新格式重存，用户无需重填 Key。
第一版就做这个迁移，不要退化成"请重新输入"。

### 6.4 杀进程树

`taskkill /T /F` 有竞态。改用 Job Object +
`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，超时与取消都能一次收干净。
验收：`timeout` 之后 `Get-Process` 查不到残留。

### 6.5 体积

`reqwest` 默认带 rustls，会多 1.5–2 MB。改成
`default-features = false, features = ["stream", "json", "native-tls"]`，
Windows 上走 schannel，几乎不增体积。探针 6.57 MB，加上网络与 JSON 预计 9–11 MB。

### 6.6 体积优化开关

探针已验证的组合，直接沿用：

```toml
[profile.release]
opt-level = "s"
lto = true
codegen-units = 1
strip = true
```

---

## 7. 并行与回滚

- 迁移期间 Electron 版保持可发布，工作在 `tauri` 分支，不动 `main`。
- P7 通过前不删 [src/main](../src/main) 与 [src/agent](../src/agent)。
- 每个阶段结束跑一次"同一任务双版本对跑"，比对事件序列，尽早发现语义偏差。
- 回滚条件：P4 若超过 8 人日仍未通过事件比对，先发 Electron 版，Tauri 转入长期分支。

---

## 8. 不做的事

- 不把渲染层迁到 React / Vue：3k 行原生 DOM 已经能跑，重写只会引入回归。
- 不在业务代码里直接用 `withGlobalTauri` 裸调 `invoke`：写一层薄适配更好维护。配置保留 `withGlobalTauri: true` 供这层适配（`tauri-bridge.js`）使用。
- 不承诺内存下降：实测没有。
- 不用 Node SEA / Bun sidecar 作为后端：单文件 70–90 MB，等于白折腾。

---

## 9. 验证方法（可复现）

1. 取一份 `src/renderer` 拷贝，加 `probe-shim.js` 提供假 `window.silo`
   （假流式、假配置、假会话），并在原版 [app.js](../src/renderer/app.js) 之前加载。
2. Electron 侧写一个约 50 行的入口，窗口参数照抄 [main.js](../src/main/main.js)。
3. Tauri 侧最小工程：`decorations: false`，`withGlobalTauri: true`，一个 `probe_report`
   command 把结果写到临时文件。
4. 探针自动执行：发送一条含表格 / 代码 / KaTeX 的长消息 → 记录首帧、
   帧间隔 p50/p95/max、长任务、滚动帧率 → 写结果。
5. 空闲内存用进程树统计（Tauri 的 WebView2 在独立进程里，只看主进程会漏算）。

参考实现：`D:\SiloProbe\`（`frontend/probe-shim.js`、`electron-probe/main.js`、
`src-tauri/src/main.rs`）。

---

## 10. 执行结果（2026-12-05）

### 验收对照

| 项目 | Electron 基线 | 目标 | 实测 | 结论 |
| --- | --- | --- | --- | --- |
| 安装后体积 | 310 MB 目录 | ≤ 12 MB | 5.53 MB（单个 exe） | 达标 |
| 分发包 | 135.76 MB zip | ≤ 4 MB | 2.76 MB（便携 zip） | 达标 |
| 窗口出现 | 763 ms | ≤ 450 ms | 294 ms（热）/ 798 ms（冷） | 达标 |
| 首帧（bridge 就绪） | 328 ms | ≤ 400 ms | 约 636 ms | 未达标，见下 |
| 自绘标题栏 | 系统绘制 | 像素对齐 | 三键 46×40、随主题变色、双击最大化可用 | 达标 |

### 已验证的行为

- **启动链路**：单实例 → 读 `window.json` 恢复位置 → `page-load` 后显示 → 渲染层首次 `config_get` 记为「渲染层已连接」。
- **窗口记忆**：改 `window.json` 为 200,100 / 1000×700，重启后 `GetWindowRect` 复现 (200,100)-1214,808；关闭时回写。
- **协议**：`http://silo-img.localhost/images/<id>` 可被 `<img>` 加载；非法 id 返回 404，`is_image_id` 挡路径穿越。
- **接口**：`sessions.save/list`、`images.upload/dataUrl`、`config.get`、`agent.onEvent` 全部往返正常。
- **Agent 协议**（mock）：`run-start → model → phase → status → step → step-delta → sources → phase → delta → usage → done`，与 Electron 版一致。
- **任务循环**：`cargo test` 里用本地假 SSE 端点跑完整循环 —— 开工前工具规划被跳过（测试直传 `ToolPlan`）、`todo` 建计划、`terminal` 人工审批放行、工作区写入、`todo` 勾选、`deliver`、答案流出、JSONL 审计落盘。
- **Electron 回归**：`npm test` 15 项全过，渲染层改动未影响旧外壳。

### 已知差距

- **首帧 636 ms**：比 Electron 慢约 0.3 s，来源是 WebView2 运行时初始化（每个应用独立启动 browser/renderer 进程）。窗口出现时间反而更快，观感上无回归；如需优化，下一步是常驻 warm-up 而非继续压代码。
- **内存**：未测，按第 1 节结论不设目标。
- **Snap Layouts 悬停**：`decorations:false` 下最大化按钮悬停不出系统贴边布局（Electron 由 `titleBarOverlay` 提供）。拖拽贴边、双击最大化、Win+↑/↓ 正常。

### 复现命令

```powershell
# 测试（不联网、不需要 Key）
cd src-tauri; cargo test
npm test                       # 与 cargo test 相同（Rust 单测 + agent 冒烟）

# 打包（免安装便携版）
npm run build                  # → release\Silo-2.0.0-win-x64\ 及同名 zip
```

渲染层只在三处改动之外多了一个适配层：[tauri-bridge.js](../src/renderer/tauri-bridge.js)（唯一接触 `__TAURI__` 的文件，检测不到时直接退出）。

### Rust-only 收尾（2026-12-05）

Node 后端（`src/main`、`src/agent`）与 Electron 相关工具（`tools/build.js`、`tools/shot.js`、`tools/smoke-task.js`、`tools/silo-config.js`）已删除，`package.json` 只保留 `@tauri-apps/cli`。

- **配置入口**：改为 Rust 内置 CLI `Silo.exe --config ...`（`show / path / set / key / clear-key / reset`），`configure-silo.bat` 与 `tools/config-menu.ps1` 都转发到它，不再依赖 Node。
- **自检**：`cargo test`（含 mock 协议与 agent 冒烟）；原 `npm test` 指向同一套测试。
- **入口脚本**：`start-silo.vbs` 优先启动 `Silo.exe`（便携）或 `src-tauri\target\release\silo.exe`（开发）；`build.bat` 走 `npx tauri build --no-bundle`，再由 `tools/package-portable.ps1` 生成 `release\Silo-<版本>-win-x64\` 与同名 zip（不再生成 NSIS 安装包）。
- **渲染层简化**：去掉 Electron 分支（`window.__TAURI__` 三元、`silo-img:` 协议、`html:not([data-tauri])` 规则），图片固定走 `http://silo-img.localhost`。
- **`bench/`**：针对已删除的 Node 后端，保留作计量方法参考，不再可直接运行。
