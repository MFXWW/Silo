'use strict';

/**
 * 汇总 bench/run.js 写出的 JSONL：按（任务 × 策略）统计 token、成本与首字延迟。
 *
 *   node bench/report.js                 # 默认读 bench/out/runs.jsonl
 *   node bench/report.js --file x.jsonl
 */

const fs = require('fs');
const path = require('path');

const PRICES_PATH = path.join(__dirname, 'prices.json');
const DEFAULT_FILE = path.join(__dirname, 'out', 'runs.jsonl');

function num(v) {
  const n = Number(v);
  return Number.isFinite(n) ? n : 0;
}

function loadPrices(file = PRICES_PATH) {
  const raw = JSON.parse(fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, ''));
  return {
    currency: raw.currency || 'USD',
    per: num(raw.per) || 1e6,
    default: raw.default || { input: 0, cachedInput: 0, output: 0 },
    models: raw.models || {},
  };
}

function priceOf(model, prices) {
  return prices.models[model] || prices.default;
}

/** 成本 = 未命中输入 + 命中缓存输入 + 输出 */
function costOf(rec, prices) {
  const p = priceOf(rec.model, prices);
  const u = rec.usage || {};
  return (num(u.miss) * num(p.input) + num(u.cached) * num(p.cachedInput) + num(u.completion) * num(p.output)) / prices.per;
}

function median(values) {
  const arr = values.filter((v) => Number.isFinite(v)).sort((a, b) => a - b);
  if (!arr.length) return null;
  const mid = Math.floor(arr.length / 2);
  return arr.length % 2 ? arr[mid] : (arr[mid - 1] + arr[mid]) / 2;
}

function readJsonl(file) {
  const text = fs.readFileSync(file, 'utf8').replace(/^\uFEFF/, '');
  const out = [];
  for (const line of text.split(/\r?\n/)) {
    const t = line.trim();
    if (!t) continue;
    try {
      out.push(JSON.parse(t));
    } catch {
      /* 跳过损坏行 */
    }
  }
  return out;
}

function summarize(records, prices = loadPrices()) {
  const requests = records.filter((r) => r.kind === 'stream' || r.kind === 'helper');
  const runs = records.filter((r) => r.kind === 'run');
  const groups = new Map();

  const keyOf = (r) => `${r.task || '(未标注)'}||${r.strategy || 'full'}`;
  const ensure = (key, sample) => {
    if (!groups.has(key)) {
      groups.set(key, {
        task: sample.task || '(未标注)',
        category: sample.category || '',
        strategy: sample.strategy || 'full',
        attempts: 0,
        requests: 0,
        miss: 0,
        cached: 0,
        output: 0,
        cost: 0,
        firstTokens: [],
        errors: 0,
      });
    }
    return groups.get(key);
  };

  for (const r of runs) {
    const g = ensure(keyOf(r), r);
    g.attempts += 1;
  }

  for (const r of requests) {
    const g = ensure(keyOf(r), r);
    const u = r.usage || {};
    g.requests += 1;
    g.miss += num(u.miss);
    g.cached += num(u.cached);
    g.output += num(u.completion);
    g.cost += costOf(r, prices);
    if (r.firstTokenMs != null) g.firstTokens.push(r.firstTokenMs);
    if (r.status === 'error') g.errors += 1;
  }

  const rows = [...groups.values()].sort(
    (a, b) => a.task.localeCompare(b.task) || a.strategy.localeCompare(b.strategy)
  );
  const total = rows.reduce(
    (acc, g) => {
      acc.attempts += g.attempts;
      acc.requests += g.requests;
      acc.miss += g.miss;
      acc.cached += g.cached;
      acc.output += g.output;
      acc.cost += g.cost;
      acc.errors += g.errors;
      return acc;
    },
    { attempts: 0, requests: 0, miss: 0, cached: 0, output: 0, cost: 0, errors: 0 }
  );

  return { prices, rows, total };
}

const fmt = (n) => (n >= 1000 ? `${(n / 1000).toFixed(1)}k` : String(Math.round(n)));
const money = (v) => `$${v < 0.001 ? v.toFixed(6) : v.toFixed(4)}`;

function formatTable(summary) {
  const lines = [];
  lines.push('| 任务 | 策略 | 次数 | 请求 | 新输入 | 缓存输入 | 输出 | 缓存占比 | 首字(ms) | 成本 | 错误 |');
  lines.push('| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |');
  for (const g of summary.rows) {
    const denom = g.miss + g.cached;
    const ratio = denom ? `${((g.cached / denom) * 100).toFixed(0)}%` : '—';
    const ft = median(g.firstTokens);
    lines.push(
      `| ${g.task} | ${g.strategy} | ${g.attempts} | ${g.requests} | ${fmt(g.miss)} | ${fmt(g.cached)} | ${fmt(
        g.output
      )} | ${ratio} | ${ft == null ? '—' : Math.round(ft)} | ${money(g.cost)} | ${g.errors || ''} |`
    );
  }
  const t = summary.total;
  const denom = t.miss + t.cached;
  lines.push(
    `| **合计** | | ${t.attempts} | ${t.requests} | ${fmt(t.miss)} | ${fmt(t.cached)} | ${fmt(t.output)} | ${
      denom ? `${((t.cached / denom) * 100).toFixed(0)}%` : '—'
    } | | ${money(t.cost)} | ${t.errors || ''} |`
  );
  lines.push('');
  lines.push(`单价：${summary.prices.currency} / 百万 token（bench/prices.json，需自行核对官方价目）`);
  return lines.join('\n');
}

function parseArgs(argv) {
  const out = { file: DEFAULT_FILE };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--file' || a === '-f') out.file = path.resolve(process.cwd(), argv[++i] || '');
    else if (a === '--json') out.json = true;
  }
  return out;
}

module.exports = { loadPrices, costOf, median, readJsonl, summarize, formatTable };

if (require.main === module) {
  const args = parseArgs(process.argv.slice(2));
  if (!fs.existsSync(args.file)) {
    console.error(`找不到记录文件：${args.file}`);
    process.exit(1);
  }
  const records = readJsonl(args.file);
  const summary = summarize(records);
  if (args.json) console.log(JSON.stringify(summary, null, 2));
  else console.log(formatTable(summary));
}
