# Inconsistencies: planning, migration, and historical docs

> Audit date: 2026-12-07
> Scope: `软件的规划与大致设计.txt` (v2), `docs/tauri-migration.md`, `bench/README.md`.
> These documents are not the current implementation spec, but they still contain claims that conflict with the current code or with README/DESIGN. Either update them or mark them clearly as historical/aspirational.

## 1. `软件的规划与大致设计.txt` (v2)

> 2026-12-07 更新：1.2（轻任务就地转重）、1.3（澄清 ≤3 问 + 假设清单）、1.6（中断后继续/重规划）与 1.7 中的 blocked 强制原因与重试上限已落地；Canvas、终端多标签、tool_manager 仍未落地。
>
> 2026-12-08 更新：轻/重任务分级整体废弃，改为开工前一次模型调用决定工具集与是否需要 todo（`toolPlan` 随 session 保存）；1.2 的「就地转重」不再适用。

The v2 planning document still describes several designs that were either changed during implementation or never implemented.

### 1.1 State document still described as part of the progress panel

The document says the state document is the progress panel / a first-class panel area. The current UI moved the state document into the `Ctrl+K` -> `D` floating sheet (`#docLayer`); the progress panel now only contains the TODO plan.

- Related current docs: `README.md` (progress panel section), `DESIGN.md` (progress panel component).
- Action: update the planning doc or add a note that this design was superseded.

### 1.2 ~~Light tasks are said to upgrade to heavy tasks mid-run~~（已废弃）

The document promises: "Light task discovers a write or exceeds step budget -> upgrade to heavy in place, without restarting."

2026-12-08 起不再区分轻/重任务：开工前由模型选择本次开放的工具与是否需要 todo，之后在同一个循环里执行。因此「就地转重」这条承诺被新的工具规划语义取代，无需再实现升级路径。

- 实现：`agent/prompt.rs::plan_tools`、`agent/task.rs::run_task`、`tools` 事件。

### 1.3 Clarification limit (max 3 questions) is not implemented

The document describes a clarification phase with at most 3 questions, then an "assumptions list" if the user does not answer.

The current task loop goes straight to plan generation/work; there is no clarification phase or question budget.

### 1.4 Full JSONL log is said to be visible to the terminal tool

The document says the log directory is visible to the terminal tool so the model can grep/sed it.

The terminal tool only sets the working directory; `data/logs` is normally outside the workspace. The actual mechanism is the `log_read` tool. Also, the JSONL audit log does not contain the full message history.

### 1.5 "Independent verification" step

The document requires an independent verification step before delivery (re-run tests, check artifacts).

The implementation only asks the same model, in the final prompt, to describe verification. There is no separate verification execution/assertion step.

### 1.6 Interrupt behavior after the current item

The document says after interruption the user can choose "continue current item" (default) or "re-plan".

Current behavior: stopping a run ends the run; there is no resume-current-item vs re-plan choice.

### 1.7 Canvas / terminal tabs / tool_manager / blocked metadata

The document still describes:

- read-only Canvas
- multi-tab terminal
- a resident `tool_manager` for mid-run tool insertion
- `blocked` TODO state with a mandatory reason and retry limit

None of these are implemented in the current UI/agent. `blocked` exists as a state value, but there is no enforced reason/retry-limit policy.

## 2. `docs/tauri-migration.md`

### 2.1 Stale command count

The migration doc says "16 `#[tauri::command]`" and "16 methods" in two places (`docs/tauri-migration.md:138`, `:148`). The current README and `commands.rs` expose 19 commands.

### 2.2 `withGlobalTauri` contradiction

Section 8 says "do not use `withGlobalTauri` to call `invoke` directly", but `src-tauri/tauri.conf.json` enables `"withGlobalTauri": true`. The adapter layer still calls `window.__TAURI__`, so the configuration and the document's wording disagree.

### 2.3 Historical test count presented as current

The migration doc says "Electron regression: npm test 15 items all passed" (`docs/tauri-migration.md:267`). That belongs to the Electron-era test suite; the current Rust test suite has 5 tests. It is easy to misread as the current count.

## 3. `bench/README.md`

The note at the top says the scripts target the retired Node backend and "can no longer be run directly", but the same document still contains a "Quick start" section with `node bench/selftest.js`, `node bench/run.js`, etc. The commands are historical but not marked as such at the point of use.

- Action: add a clear "historical, do not run" banner to the command section, or move the commands into a separate historical appendix.
