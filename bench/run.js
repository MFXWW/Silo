'use strict';

/**
 * 成本实测跑批：读取任务集，逐条调用 Silo 的 agent 引擎，把每次请求的
 * usage（含缓存命中）与延迟写成 JSONL。
 *
 *   node bench/run.js                          # 跑默认任务集，1 次
 *   node bench/run.js --repeat 3 --out bench/out/a.jsonl
 *   node bench/run.js --model deepseek-reasoner --task qa-short
 *   node bench/run.js --dry                    # 只检查配置与任务，不发请求
 *   node bench/report.js --file bench/out/a.jsonl
 *
 * API Key 读取顺序：data/config.json → 环境变量 SILO_BENCH_API_KEY。
 * 用 --model / --base-url 覆盖时只在内存生效，不会写回配置文件。
 */

const fs = require('fs');
const path = require('path');

const HELP = `Silo 成本实测

用法：node bench/run.js [选项]

  --tasks, -t <file>    任务集 JSONL（默认 bench/tasks/example.jsonl）
  --out, -o <file>      输出 JSONL（默认 bench/out/runs.jsonl，追加写入）
  --repeat, -r <n>      每个任务重复次数（默认 1）
  --task <id>           只跑指定任务
  --model, -m <name>    覆盖模型（仅本次运行）
  --base-url <url>      覆盖 API 地址（仅本次运行）
  --strategy, -s <name> 上下文策略：compact（默认，超阈值强制压缩）/ full（基线）
  --percent <n>         压缩阈值占上下文窗口的百分比（默认 35）
  --context <n>         覆盖上下文窗口大小（默认取 prices.json 的 contextWindow）
  --data, -d <dir>      指定数据目录（含 config.json）
  --timeout <sec>       单个任务超时（默认 180）
  --dry                 只校验配置与任务，不发请求
  --help, -h            显示本说明
`;

function parseArgs(argv) {
  const out = {
    tasks: path.join(__dirname, 'tasks', 'example.jsonl'),
    out: path.join(__dirname, 'out', 'runs.jsonl'),
    repeat: 1,
    strategy: 'compact',
    timeout: 180,
    percent: 35,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const take = () => argv[++i] || '';
    if (a === '--tasks' || a === '-t') out.tasks = take();
    else if (a === '--out' || a === '-o') out.out = take();
    else if (a === '--repeat' || a === '-r') out.repeat = Math.max(1, Number(take()) || 1);
    else if (a === '--task') out.task = take();
    else if (a === '--model' || a === '-m') out.model = take();
    else if (a === '--base-url') out.baseUrl = take();
    else if (a === '--strategy' || a === '-s') out.strategy = take();
    else if (a === '--percent' || a === '--threshold') out.percent = Math.min(95, Math.max(5, Number(take()) || 35));
    else if (a === '--context') out.contextWindow = Math.max(1000, Number(take()) || 0);
    else if (a === '--data' || a === '-d') out.data = take();
    else if (a === '--timeout') out.timeout = Math.max(5, Number(take()) || 180);
    else if (a === '--dry') out.dry = true;
    else if (a === '--help' || a === '-h') out.help = true;
  }
  out.tasks = path.resolve(process.cwd(), out.tasks);
  out.out = path.resolve(process.cwd(), out.out);
  if (out.data) out.data = path.resolve(process.cwd(), out.data);
  return out;
}

const ARGS = parseArgs(process.argv.slice(2));

if (ARGS.help) {
  console.log(HELP);
  process.exit(0);
}

// 必须在 require config 之前设置，config 在模块加载时定位数据目录
if (ARGS.data) process.env.SILO_DATA = ARGS.data;

const instrument = require('./instrument');
const { summarize, formatTable, loadPrices } = require('./report');
const strategies = require('./strategies');
const { EVENT_TYPES: T } = require('../src/agent/events');

fs.mkdirSync(path.dirname(ARGS.out), { recursive: true });

const sessionRecords = [];
const fileStream = fs.createWriteStream(ARGS.out, { flags: 'a' });
fileStream.on('error', (e) => console.error(`[bench] 写入失败：${e.message}`));

function writeRecord(rec) {
  sessionRecords.push(rec);
  fileStream.write(`${JSON.stringify(rec)}\n`);
}

instrument.install({ sink: writeRecord });

// install 之后再加载引擎，保证它拿到的是被包装过的 provider 函数
const { getConfig, maskKey } = require('../src/main/config');
const engine = require('../src/agent/engine');

const cfg = getConfig();
if (ARGS.model) cfg.model = ARGS.model;
if (ARGS.baseUrl) cfg.baseUrl = ARGS.baseUrl;
if (process.env.SILO_BENCH_API_KEY) cfg.apiKey = process.env.SILO_BENCH_API_KEY.trim();

function loadTasks(file) {
  if (!fs.existsSync(file)) throw new Error(`找不到任务集：${file}`);
  const tasks = [];
  const lines = fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, '').split(/\r?\n/);
  lines.forEach((line, i) => {
    const text = line.trim();
    if (!text || text.startsWith('#') || text.startsWith('//')) return;
    let task;
    try {
      task = JSON.parse(text);
    } catch {
      throw new Error(`任务集第 ${i + 1} 行不是合法 JSON`);
    }
    if (!task || typeof task.prompt !== 'string' || !task.prompt.trim()) {
      throw new Error(`任务集第 ${i + 1} 行缺少 prompt`);
    }
    tasks.push({
      id: String(task.id || `task-${i + 1}`),
      category: String(task.category || ''),
      prompt: task.prompt,
      webSearch: Boolean(task.webSearch),
    });
  });
  return tasks;
}

function createEmitter(bag) {
  return (evt) => {
    if (!evt) return;
    bag.events.push(evt.type);
    if (evt.type === T.PHASE) bag.phases.push(evt.phase);
    if (evt.type === T.DELTA) {
      if (bag.firstDeltaMs == null) bag.firstDeltaMs = performance.now() - bag.startedAt;
      bag.answerChars += String(evt.text || '').length;
      bag.answerText = (bag.answerText || '') + String(evt.text || '');
    }
    if (evt.type === T.USAGE && evt.usage) bag.usage = evt.usage;
    if (evt.type === T.ERROR) bag.error = evt.message || evt.code || 'unknown error';
    if (evt.type === T.DONE) bag.done = true;
  };
}

let activeController = null;
let activeStrategy = null;

async function runOne(task, repeatIndex) {
  const runId = `${task.id}#${repeatIndex}`;
  if (activeStrategy) activeStrategy.reset();
  instrument.beginRun({
    runId,
    task: task.id,
    category: task.category,
    strategy: ARGS.strategy,
    repeat: repeatIndex,
  });

  const bag = {
    events: [],
    phases: [],
    usage: null,
    error: null,
    done: false,
    answerChars: 0,
    firstDeltaMs: null,
    startedAt: performance.now(),
  };

  const controller = new AbortController();
  activeController = controller;
  const timer = setTimeout(() => controller.abort(), ARGS.timeout * 1000);
  const startedAt = Date.now();

  try {
    await engine.run({
      history: [{ role: 'user', content: task.prompt }],
      webSearch: task.webSearch,
      emit: createEmitter(bag),
      signal: controller.signal,
    });
  } catch (e) {
    if (!bag.error) bag.error = String(e?.message || e);
  } finally {
    clearTimeout(timer);
    activeController = null;
    instrument.endRun();
  }

  writeRecord({
    kind: 'run',
    ts: new Date().toISOString(),
    runId,
    task: task.id,
    category: task.category,
    strategy: ARGS.strategy,
    repeat: repeatIndex,
    model: cfg.model,
    webSearch: task.webSearch,
    durationMs: Date.now() - startedAt,
    firstDeltaMs: bag.firstDeltaMs == null ? null : Math.round(bag.firstDeltaMs),
    answerChars: bag.answerChars,
    answerPreview: String(bag.answerText || '').replace(/\s+/g, ' ').slice(0, 600),
    phases: [...new Set(bag.phases)],
    engineUsage: bag.usage,
    strategyStats: activeStrategy ? activeStrategy.stats() : undefined,
    status: bag.error ? 'error' : 'ok',
    error: bag.error || undefined,
  });

  return bag;
}

async function main() {
  const tasks = loadTasks(ARGS.tasks);
  const selected = ARGS.task ? tasks.filter((t) => t.id === ARGS.task) : tasks;
  if (!selected.length) {
    console.error(ARGS.task ? `任务集里没有 id=${ARGS.task}` : '任务集为空');
    process.exit(1);
  }

  let strategy;
  try {
    strategy = strategies.create(cfg, {
      strategy: ARGS.strategy,
      percent: ARGS.percent,
      contextWindow: ARGS.contextWindow,
    });
  } catch (e) {
    console.error(`[bench] ${e.message}`);
    process.exit(1);
  }
  instrument.state.beforeRequest = strategy.transform;
  activeStrategy = strategy;

  const st = strategy.stats();
  console.error(`[bench] 模型 ${cfg.model} · 地址 ${cfg.baseUrl} · Key ${maskKey(cfg.apiKey) || '未配置'}`);
  if (st.threshold) {
    console.error(
      `[bench] 策略 ${st.strategy}：超过 ${st.percent}% 强制压缩` +
        `（窗口 ${st.contextWindow} → 阈值 ${st.threshold} 估算 token）`
    );
  } else {
    console.error(`[bench] 策略 ${st.strategy}`);
  }

  const total = selected.length * ARGS.repeat;
  console.error(`[bench] 任务 ${selected.length} 个 × ${ARGS.repeat} 次 = ${total} 轮 · 输出 ${ARGS.out}`);

  if (process.env.SILO_MOCK === '1') {
    console.error('[bench] 检测到 SILO_MOCK=1，mock 数据不能用于成本统计，请移除该环境变量。');
    process.exit(1);
  }

  if (ARGS.dry) {
    for (const t of selected) console.error(`  - ${t.id} [${t.category || '-'}] ${t.webSearch ? '联网' : '离线'}`);
    console.error('[bench] --dry：未发起请求。');
    fileStream.end();
    return;
  }

  if (!cfg.apiKey) {
    console.error('[bench] 没有 API Key：先运行 `npm run config` 设置，或设置环境变量 SILO_BENCH_API_KEY。');
    process.exit(1);
  }

  const startedAll = Date.now();
  let index = 0;
  for (const task of selected) {
    for (let r = 1; r <= ARGS.repeat; r++) {
      index += 1;
      const bag = await runOne(task, r);
      const flag = bag.error ? `错误：${bag.error}` : bag.done ? '完成' : '未完成';
      console.error(`[bench] ${index}/${total} ${task.id}#${r} ${flag} · ${Math.round(performance.now() - bag.startedAt)}ms`);
    }
  }
  console.error(`[bench] 全部结束，用时 ${((Date.now() - startedAll) / 1000).toFixed(1)}s`);

  await new Promise((resolve) => fileStream.end(resolve));
  console.log('');
  console.log(formatTable(summarize(sessionRecords, loadPrices())));
}

// 一次 Ctrl+C 中止当前请求并结束跑批，两次直接退出
let interrupted = false;
process.on('SIGINT', () => {
  if (interrupted) process.exit(130);
  interrupted = true;
  console.error('\n[bench] 收到中断，正在收尾（再按一次 Ctrl+C 立即退出）…');
  if (activeController) activeController.abort();
  setTimeout(() => process.exit(130), 3000).unref();
});

main().catch((e) => {
  console.error(`[bench] 失败：${e?.message || e}`);
  try {
    fileStream.end();
  } catch {}
  process.exit(1);
});
