'use strict';

/**
 * 自检：不联网、不需要 API Key，验证计量层是否按预期工作。
 *
 *   node bench/selftest.js
 *
 * 起一个本地假端点返回带缓存字段的 usage，然后跑一次真实引擎流程，
 * 检查：流式 usage 采集、缓存命中/未命中断言、首字延迟、辅助调用采集、成本计算。
 */

const http = require('http');
const assert = require('assert');

delete process.env.SILO_MOCK;

const instrument = require('./instrument');

const records = [];
instrument.install({ sink: (rec) => records.push(rec) });

const { getConfig } = require('../src/main/config');
const engine = require('../src/agent/engine');
const provider = require('../src/agent/provider');

function streamChunks(usage) {
  return [
    { choices: [{ delta: { role: 'assistant' } }] },
    { choices: [{ delta: { content: '你好' } }] },
    { choices: [{ delta: { content: '，世界' } }] },
    { choices: [], usage },
  ];
}

const STREAM_USAGE = {
  prompt_tokens: 100,
  completion_tokens: 10,
  total_tokens: 110,
  prompt_cache_hit_tokens: 60,
  prompt_cache_miss_tokens: 40,
};

const PLAIN_USAGE = {
  prompt_tokens: 50,
  completion_tokens: 5,
  total_tokens: 55,
  prompt_cache_hit_tokens: 20,
  prompt_cache_miss_tokens: 30,
};

function startServer() {
  const server = http.createServer((req, res) => {
    let body = '';
    req.on('data', (c) => {
      body += c;
    });
    req.on('end', () => {
      let payload = {};
      try {
        payload = JSON.parse(body || '{}');
      } catch {}
      if (payload.stream) {
        res.writeHead(200, { 'Content-Type': 'text/event-stream' });
        for (const chunk of streamChunks(STREAM_USAGE)) res.write(`data: ${JSON.stringify(chunk)}\n\n`);
        res.end('data: [DONE]\n\n');
        return;
      }
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ choices: [{ message: { content: 'ok' } }], usage: PLAIN_USAGE }));
    });
  });
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () => resolve(server)));
}

async function main() {
  const server = await startServer();
  const port = server.address().port;
  const baseUrl = `http://127.0.0.1:${port}/v1`;

  const cfg = getConfig();
  cfg.apiKey = 'selftest';
  cfg.baseUrl = baseUrl;
  cfg.model = 'deepseek-flash';

  try {
    instrument.beginRun({ runId: 'run#1', task: 'selftest', category: 'light', strategy: 'full', repeat: 1 });
    const events = [];
    await engine.run({
      history: [{ role: 'user', content: '打个招呼' }],
      webSearch: false,
      emit: (e) => events.push(e),
      signal: new AbortController().signal,
    });
    instrument.endRun();

    assert.ok(
      events.some((e) => e.type === 'done'),
      '引擎未发出 done 事件'
    );

    const stream = records.find((r) => r.kind === 'stream' && r.runId === 'run#1');
    assert.ok(stream, '没有采集到流式请求记录');
    assert.strictEqual(stream.label, 'stream/answer', `离线问答应标记为 answer：${stream.label}`);
    assert.deepStrictEqual(
      { cached: stream.usage.cached, miss: stream.usage.miss, completion: stream.usage.completion },
      { cached: 60, miss: 40, completion: 10 },
      `usage 解析错误：${JSON.stringify(stream.usage)}`
    );
    assert.ok(stream.firstTokenMs != null && stream.firstTokenMs >= 0, '没有记录首字延迟');
    assert.strictEqual(stream.status, 'ok', `流式请求状态异常：${stream.status} ${stream.error || ''}`);

    // 打开联网：准备轮会带 tools，应标记为 prepare
    instrument.beginRun({ runId: 'run#2', task: 'selftest-web', category: 'research', strategy: 'full', repeat: 1 });
    await engine.run({
      history: [{ role: 'user', content: '查一下今天的汇率' }],
      webSearch: true,
      emit: () => {},
      signal: new AbortController().signal,
    });
    instrument.endRun();
    const prep = records.find((r) => r.kind === 'stream' && r.runId === 'run#2');
    assert.ok(prep, '没有采集到联网请求记录');
    assert.strictEqual(prep.label, 'stream/prepare', `联网请求应标记为 prepare：${prep.label}`);
    assert.ok(prep.tools > 0, '准备轮未带 tools');

    // 辅助调用：直接走被包装的 requestChat
    const res = await provider.requestChat(cfg, {
      model: cfg.model,
      stream: false,
      max_tokens: 220,
      messages: [{ role: 'user', content: '帮我生成检索词' }],
    });
    await res.json();
    const helper = records.find((r) => r.kind === 'helper');
    assert.ok(helper, '没有采集到辅助请求记录');
    assert.strictEqual(helper.label, 'helper/planQueries', `辅助请求标签错误：${helper.label}`);
    assert.strictEqual(helper.usage.cached, 20, '辅助请求 usage 未采集');

    const { summarize, formatTable, loadPrices } = require('./report');
    const summary = summarize(records, loadPrices());
    assert.strictEqual(summary.total.requests, 3, '请求计数错误');
    assert.strictEqual(summary.total.miss, 110, '未命中输入统计错误');
    assert.strictEqual(summary.total.cached, 140, '缓存命中统计错误');
    assert.strictEqual(summary.total.output, 25, '输出统计错误');
    assert.ok(summary.total.cost > 0, '成本为 0');
    assert.ok(formatTable(summary).includes('合计'), '表格生成失败');

    console.log('PASS');
    console.log(formatTable(summary));
    console.log(`\n流式记录：${JSON.stringify(stream)}`);
  } finally {
    server.close();
  }
}

main().catch((e) => {
  console.error('FAIL', e?.message || e);
  process.exit(1);
});
