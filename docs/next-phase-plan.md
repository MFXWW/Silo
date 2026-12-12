# Silo 下一阶段计划

> **2026-12-12 重设计**：工具面收敛为 `todo / terminal / canvas` 三个，网页/日志/状态文档并入对应工具，B2「Canvas 只读」由 `docs/agent-workspace-redesign.md` 的分屏 Canvas 体系替代；本文 A1/A3/A4 语义继续有效。
>
> 制定日期：2026-12-07
> 依据：`软件的规划与大致设计.txt`(v2)、`docs/inconsistencies-planning-migration.md` 的差距核验。
> 原则：先用最小改动补齐 P0 的四条交互语义（不动 UI 骨架、不破坏 prompt 前缀缓存），再做 P1 交付质量，P2 与文档修复穿插进行。
>
> **2026-12-08 变更**：废弃 A2「轻任务中途升级为重任务」。改为**开工前一次低温模型调用**判断本次需要哪些工具、是否需要 todo（`{ tools, todo, reason }`），结果随 session 保存（`toolPlan`）；不再用关键词/长度机械判断轻重任务，也不再强制生成 3–8 步计划。工具全集 `terminal / web_search / fetch_page / log_read`，`todo=true` 时附带 `todo / deliver`。
>
> **2026-12-08 追加**：取消 B1「交付前强制独立验证」。是否再验证、验证到什么程度由模型自行判断并对结论负责，不再设 `phase(verify)`、收缩工具集或因「没验证」补提示轮。

## 总体路线

```mermaid
flowchart LR
  A0[A0 文档一致性<br/>0.5 人日] --> A1
  A1[A1 澄清阶段<br/>1.5 人日] --> A2
  A2[A2 开工前工具规划<br/>1 人日] --> A3
  A3[A3 中断续跑/重规划<br/>1.5 人日] --> A4
  A4[A4 blocked 策略<br/>0.5 人日] --> B1
  B1[B1 验证由模型自主<br/>0.5 人日] --> B3
  B3[B3 日志对终端可见<br/>1 人日] --> B2
  B2[B2 Canvas 只读<br/>2.5 人日] --> C
  C[C 长线 P2<br/>按需]
```

**顺序理由**：A 系列只改 agent 内部与少量前端提示，风险最低，且直接兑现设计文档里的承诺；B 系列涉及新面板 / 新命令，放后面；C 的并行 / 工具检索按 v2「P2 判据」仍应暂缓。

---

## A0 · 文档一致性（穿插，先做）

| 项 | 落点 |
| --- | --- |
| 命令数 16 → 19 | `docs/tauri-migration.md:138,148` |
| `withGlobalTauri` 措辞对齐现实 | `docs/tauri-migration.md` §8 + `tauri.conf.json` |
| `bench/` 加「历史，勿直接运行」横幅 | `bench/README.md` 的 Quick start |
| 规划文档给未实现项打「未落地」标记 | `软件的规划与大致设计.txt` |

**验收**：`grep` 确认无残留错误计数；bench README 顶部有横幅。

---

## A1 · 澄清阶段（≤3 问 + 假设清单，不阻塞优先）

**目标**：兑现 §2.1「澄清 ≤3 问、拿不到答案输出假设清单继续」。

**落点**：`agent/task.rs`（`run_task` 计划生成前）、`agent/events.rs`（新增 `CLARIFY` 事件）、`agent/state.rs`（`progress.assumptions`）、`renderer/app.js`（问题卡片 / 假设展示）。

**做法（两步走）**：

1. **先做不阻塞版**：plan 生成前加一次低温调用，要求输出「澄清问题 ≤3」+「假设清单」。`todo` 为空且问题非空时：若上一轮已有答案（`progress.clarify`）→ 跳过；否则把假设写入状态文档并继续，同时 emit `clarify` 事件供 UI 展示。**不中断 run**，符合「拿不到就假设」。
2. **再做阻塞版（可选）**：用户在 UI 回答后写回 `progress.clarify`，下次 `start` 命中缓存直接跳过提问。

**关键约束**：新 prompt 必须拼在**稳定前缀之后**，不注入时间戳 / 随机 id，避免破坏前缀缓存。

**验收**：

- mock 端点：模糊任务 → 生成 ≤3 问题且 `progress.assumptions` 非空；
- 已回答任务 → 不重复提问；
- `cargo check` + 相关单测；浏览器看问题卡片渲染（截图核对）。

---

## A2 · 开工前工具规划（取代旧的「轻任务升级为重任务」）

**目标**：取消机械的任务分级，由模型决定本次开放的工具与是否需要 todo。

**落点**：`agent/prompt.rs`（`ToolPlan` / `plan_tools` / `normalize_tool_plan`）、`agent/engine.rs`（开工前调用 + `tools` 事件）、`agent/task.rs`（统一循环、按规划构造工具集）、`store.rs` + `app.js`（`toolPlan` 随 session 保存）。

**做法**：

- 开工前用 `helper_model` 低温调用一次，只输出 `{"tools":[...],"todo":bool,"reason":"..."}`；未知或本次不允许的工具一律丢弃，失败时回退为全部可用工具。
- `todo=true` 时附带 `todo` / `deliver`，并且只有此时才注入状态文档、先做澄清；`todo=false` 时不注入状态文档，按普通对话推进。
- 续跑（`resume=continue`）复用 session 里的 `toolPlan`，不重复调用；`replan` 重新规划。
- 计划不再强制生成：模型需要时自己调用 `todo`；简单问答不会产生空计划。

**验收**：模糊任务能被规划为「无工具 + 无 todo」；需要写入的任务规划出 `terminal`；事件流里出现 `tools`，且 session 落盘 `toolPlan`。

---

## A3 · 中断后的「继续当前项 / 重新规划」

**目标**：兑现 §2.8 的两种选择。

**落点**：`commands.rs`（新增 `agent.resume`）、`cancel.rs`、`task.rs`（取消时把 `in_progress` 项状态与 `progress` 落盘）、`app.js`（停止后给两个入口，默认「继续」）。

**做法**：

- 取消时**不重置** plan；把当前项保持 `in_progress`、把已完成证据写入状态文档。
- 新增 `agent.resume(sessionId, mode)`：
  - `continue` → 从 `in_progress/pending` 项继续，跳过 plan 生成；
  - `replan` → 清空 plan 重新生成（归档旧 plan 到 JSONL）。
- 默认走 `continue`，符合文档默认值。

**验收**：取消 → 重开应用 plan 仍在；`resume(continue)` 事件直接从 `phase(work)` 起；`replan` 重新出 `phase(plan)`。

---

## A4 · blocked 强制原因 + 重试上限

**落点**：`tools/state_tools.rs`（`todo`）、`task.rs`（当前项选择与终止）。

**做法**：

- `todo update state=blocked` 时 `detail` 为空 → 工具返回错误，不落状态。
- 计划项加 `retries` 计数；同一项连续 `blocked` ≥3 → 标记并**跳过**，若全部项 blocked/done → 进入 `deliver` 阶段总结阻塞项给用户。

**验收**：单测覆盖「无 detail 被拒」「连续 3 次 blocked 触发收尾」。

---

## B1 · 验证由模型自主（2026-12-08 调整，取消强制验证）

**决定**：不设独立的 `phase(verify)`、不收缩工具集、不因「没验证」补提示轮。是否再验证、验证到什么程度，由模型在计划/证据体系内自行判断并对结论负责。

**理由**：机械门禁默认「验证 = 重跑测试」，但不同任务的可验证性差别很大；强行加一轮既增加步数与成本，也容易让模型为过门禁而跑形式化命令。

**落点**：`task.rs`（去掉「请做独立验证」提示与「验证中」状态）。

**保留**：证据仍要求「命令 + 退出码 + 输出摘要 / 产物路径 / diff」；最终答复要标明没有实际执行或核实过的部分。

**验收**：计划完成后直接进入交付；模型选择验证时答复能给出产物路径与退出码；未验证部分被明确标注，而不是被 harness 强迫补跑。

---

## B3 · 日志对终端可见（限白名单）

> **2026-12-08 已落地**：`terminal` 增加 `execute_with_env` / `run_command_with_env`；任务循环注入 `SILO_LOG_DIR` + `SILO_SESSION_ID`，并在系统提示里写明本任务日志路径。命令级路径白名单仍不做（cmd.exe 无法可靠限制，靠审批闸门）。

**目标**：兑现 §2.6「日志目录对终端工具可见，让模型自己 grep」。

**落点**：`tools/terminal.rs`（允许额外只读目录）、`task.rs`（注入 `SILO_LOG_DIR` 环境变量）。

**做法**：terminal 增加 `extra_read_paths`（仅 logs 目录），并保留原有工作区限制；在 prompt 里告知路径。**不做**任意目录放行。

**验收**：terminal 能 `type` 本任务日志；试图访问白名单外路径仍被拒。

---

## B2 · Canvas 只读（可放最后 / 可裁剪）

> **2026-12-08 已落地首版**：命令 `app_preview(path)`（限工作区 + 越界拒绝）；浮层 `#previewLayer`（`Ctrl+K` → `C`）；支持目录列表 / 文本 / diff / Markdown / HTML（DOMPurify 禁 script/style/iframe/form）/ 图片（≤8MB）。

**落点**：`renderer/`（新面板 + `Ctrl+K → C`）、`commands.rs`（`app.preview(path)`，限工作区）。

**做法**：首批渲染对象按风险从低到高：**diff → 图片 → Markdown/HTML（DOMPurify 消毒）**。只读，不写回。

**验收**：浏览器截图对比 DESIGN 规范；路径穿越用例被拒。

---

## C · 长线（P2，按判据暂缓）

- **GUI 工具**（点按钮 / 读屏）：先修正 README 预期，或评估 UIA / 截图点击；
- **并行任务**、**工具检索**：按 v2「P2 判据」，在对照实验有正向数据前不引入；

---

## 执行与验证方式

| 环节 | 做法 |
| --- | --- |
| 分项推进 | TODO 列表逐项标记，完成即勾 |
| 快速编译 | 每改一处跑 `cargo check --manifest-path src-tauri\Cargo.toml`（7–20s） |
| 定向测试 | 只跑相关 Rust 单测 + agent 冒烟，不跑全量 |
| 行为断言 | mock 端点（`SILO_MOCK=1`）跑事件序列断言 |
| UI 校验 | 内置浏览器打开 + 截图核对 DESIGN |
| 记忆 | 把新约定（如 `agent.resume` 语义、blocked 策略）更新到仓库记忆 |

---

## 风险与红线

1. **缓存优先**：所有新 prompt 必须追加在稳定前缀之后，不插随机内容；否则成本会重演 2.4 倍上涨。
2. **一次只改一个语义**：A1–A4 各自独立可测，不做大重构。
3. **A1 先做不阻塞版**：阻塞式澄清会引入「等待用户」的状态机，风险高，作为可选项。

**建议起点**：`A0 + A1（不阻塞版）`，两个改动小、收益直接。
