# bench —— API 成本实测

> **注意**：本目录针对已退役的 Node 后端（原 `src/agent`）。2026-12-05 起后端全部迁到 Rust，
> 这里的脚本不能再直接运行；当前自检请用 `npm test`（`cargo test`，含 agent 冒烟与 mock 协议）。
> 保留本目录仅作计量方法与历史数据参考。

不改 `src/`，用旁路计量统计"每一次真实模型请求"的 token、缓存命中与延迟，并换算成金额。

用于回答一个具体问题：**换上下文策略（全量历史 / 阈值压缩 / 每项重置）之后，我的账单和首字延迟会变成什么样。**

> 2026-12-12：Silo 应用已移除上下文压缩机制；本目录的 `compact` 策略仅用于复现历史对照数据，不再是产品行为。

## 快速开始（历史命令，勿直接运行）

> 以下命令属于已退役的 Node 后端，仅用于复现历史数据；当前请用 `cargo test`。

```powershell
# 1. 自检：本地假端点，不联网、不需要 Key
node bench/selftest.js

# 2. 只看配置与任务，不发请求
node bench/run.js --dry

# 3. 真跑（Key 取自 data/config.json，或环境变量）
$env:SILO_BENCH_API_KEY = "sk-..."
node bench/run.js --repeat 3 --out bench/out/a.jsonl

# 4. 汇总
node bench/report.js --file bench/out/a.jsonl
```

## 命令

| 命令 | 作用 |
| --- | --- |
| `node bench/run.js` | 跑任务集，逐请求写 JSONL，结束后打印汇总表 |
| `node bench/report.js` | 只汇总既有 JSONL（`--json` 输出原始摘要） |
| `node bench/selftest.js` | 用本地假端点验证计量链路，断言 usage/缓存/成本 |

`run.js` 选项：`--tasks --out --repeat --task --model --base-url --strategy --data --timeout --dry`，`--help` 查看全部。

## 测什么

| 指标 | 来源 | 说明 |
| --- | --- | --- |
| 新输入 `miss` | `prompt_cache_miss_tokens` | 全价计费的部分 |
| 缓存输入 `cached` | `prompt_cache_hit_tokens` / `prompt_tokens_details.cached_tokens` | 通常便宜约 10 倍 |
| 输出 | `completion_tokens` | 最贵的部分 |
| 首字延迟 | 首个 delta 的时间 | 只对 `stream/*` 记录有效 |
| 成本 | `bench/prices.json` | 按"未命中×单价 + 命中×缓存单价 + 输出×单价"计算 |

字段 `label` 区分请求角色，便于定位成本去向：

- `stream/prepare` —— 带 `tools` 的准备轮
- `stream/tool-round` —— 已有工具结果后的续轮
- `stream/answer` —— 最终回答
- `helper/planQueries` —— 检索词规划（`webSearch` 且模型不支持工具时触发）
- `helper/title` —— 标题生成（`max_tokens = 40`）

`kind: "run"` 的记录是任务级汇总（耗时、首字、阶段、引擎自报 usage），与逐请求记录按 `runId` 对应。

## 为什么不用改 src

`bench/instrument.js` 在 `engine` 加载**之前**替换 `src/agent/provider.js` 的导出函数：

- `streamCompletion` 包一层，从 SSE 事件里取 `usage` 并计时首字；
- `requestChat` 包一层，在调用方读 body 时补记 `usage`。

顺序很关键：`engine.js` 在加载时对 provider 做了解构赋值，之后再替换就无效。`run.js` 已按正确顺序 require。

引擎自报的 `T.USAGE` 事件只保留 3 个字段，**没有缓存命中**，所以不能直接拿它算钱——这也是本目录存在的原因。

## 注意事项

1. **单价表需要自己核对**。`prices.json` 是手工维护的快照，价格变动不会自动同步；`deepseek-flash` / `deepseek-reasoner` 已有默认值，其他模型请自行补 `models` 项。
2. **`SILO_MOCK=1` 会被拒绝**。mock 的 usage 是写死的假数据，只能测流程。
3. **重复跑会命中前缀缓存**。第 2 次起 `cached` 会显著上升，`miss` 下降；要测冷启动成本，得给每轮换任务或加随机前缀（但这会改变模型行为，需在结论里说明）。
4. **串行执行**。为了让缓存命中反映真实使用节奏，不提供并发。
5. **只看 provider 层**。检索（Bing/DuckDuckGo）和图片缩放不计入成本，也没有外部 HTTP 请求记录。
6. **`--model` / `--base-url` 只在内存生效**，不会写回 `data/config.json`。

## 一次典型对比

```powershell
node bench/run.js --strategy full            --repeat 3 --out bench/out/full.jsonl
node bench/run.js --strategy compact         --repeat 3 --out bench/out/compact.jsonl          # 默认 35%
node bench/run.js --strategy compact --percent 10 --repeat 3 --out bench/out/c10.jsonl
node bench/report.js --file bench/out/compact.jsonl
```

## 上下文策略（`--strategy`）

策略在 [strategies.js](strategies.js) 里通过改写即将发出的 `payload.messages` 实现，不改 `src/`：

| 策略 | 行为 |
| --- | --- |
| `compact`（默认） | 估算上下文**超过窗口的 `--percent`%（默认 35）就强制压缩**；不要求存在工具结果 |
| `full` | 原样发送，基线 |

窗口大小取自 `prices.json` 的 `contextWindow`（缺省 128000），可用 `--context <n>` 覆盖；阈值 = 窗口 × 百分比，例如 `128000 × 35% = 44800`。

压缩把较早的消息**增量折叠**进一份状态简报，保留系统提示 + 原始任务（逐字）+ 简报 + 最近一对工具调用。折叠是一次独立的模型调用（`helper/compact`，`max_tokens: 900`），**计入成本**——这正是要测量的东西。简报结构参考论文 Appendix A：原始任务逐字保留、已完成事项、当前与下一步、已验证事实、待决问题、完成标准。

增量折叠意味着 `brief` 随任务演化，而不是每轮重算；每个任务开始时会清空。

## 已测到的结论（DeepSeek flash，research-lite，各 3 次）

| 变体 | 阈值 | 平均请求 | 未命中 | 缓存 | 缓存占比 | 成本 | 相对 full | 平均答案字数 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| full | — | 3.7 | 6,351 | 9,600 | 57% | $0.00447 | — | 1507 |
| compact 35% @ 20k 窗口 | 7,000 | 9.3 | 19,055 | 6,016 | 24% | $0.01076 | **+141%** | 934 |
| compact 10% @ 128k 窗口 | 12,800 | 3.7 | 7,137 | 11,051 | 61% | $0.00459 | +3% | 1307 |

三点实测结论：

1. **一旦真的触发，成本反而上升 2.4 倍**。改写历史让前缀缓存从 57% 掉到 24%，而 DeepSeek 的命中价只有未命中的 1/30–1/50，省下的 token 抵不过丢掉的缓存加折叠调用本身。
2. **128k 窗口下 35% 几乎不会触发**。这些任务峰值只有约 10k 估算 token，`44800` 的阈值形同安全网；`10%`（12,800）也还没触发，成本与 full 持平。
3. **触发后答案变短**：平均 934 字，其中一次只剩 209 字，像是压缩后提前收尾。成本数据不能用来推断质量，需要人工或 judge 评分。

所以 35% 强制压缩更适合当作**兜底**（防止上下文真的逼近窗口），而不是常开的省钱手段。要让它真正生效并验证收益，需要多步长任务（100+ 轮、上下文到 100k+），那时的分界点与现在不同。

## 任务集

`tasks/example.jsonl`，每行一个 JSON：

```json
{"id":"qa-short","category":"light","webSearch":false,"prompt":"..."}
```

`id` 唯一，`category` 仅用于分组观察，`webSearch` 决定是否走检索。建议 20–30 条，覆盖"问答型"和"多步型"两类，并且每条都要有明确的可判定完成结果。
