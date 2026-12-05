'use strict';

/**
 * 旁路计量层：不改动 src/，通过替换 provider 的导出函数记录每次请求的用量。
 *
 * 必须在 require('../src/agent/engine') 之前调用 install()：
 * engine.js 在加载时对 provider 的导出做了解构赋值，之后再替换无效。
 *
 * 记录两类请求：
 *   stream —— 主对话补全（prepare / 工具轮 / answer）
 *   helper —— 不走流式的辅助调用（检索词规划、标题生成）
 */

const provider = require('../src/agent/provider');

const state = {
  run: null,
  seq: 0,
  sink: null,
  installed: false,
  /** 每个 stream 请求前的改写钩子：(payload, signal) => Promise<void> */
  beforeRequest: null,
};

function num(v) {
  const n = Number(v);
  return Number.isFinite(n) ? n : 0;
}

/** 兼容 DeepSeek / OpenAI 兼容端点 / Anthropic 风格的字段名 */
function readUsage(u) {
  if (!u || typeof u !== 'object') return null;
  const prompt = num(u.prompt_tokens) || num(u.input_tokens);
  const completion = num(u.completion_tokens) || num(u.output_tokens);
  const cached =
    num(u.prompt_cache_hit_tokens) ||
    num(u.prompt_tokens_details?.cached_tokens) ||
    num(u.input_tokens_details?.cached_tokens) ||
    num(u.cache_read_input_tokens);
  const miss = num(u.prompt_cache_miss_tokens) || Math.max(0, prompt - cached);
  return {
    prompt,
    completion,
    total: num(u.total_tokens) || prompt + completion,
    cached,
    miss,
  };
}

/** 同一轮里 usage 通常只出现一次；重复出现时逐字段取最大值，避免累加出错 */
function mergeUsage(rec, raw) {
  const parsed = readUsage(raw);
  if (!parsed) return;
  if (!rec.usage) {
    rec.usage = parsed;
    return;
  }
  for (const k of ['prompt', 'completion', 'total', 'cached', 'miss']) {
    rec.usage[k] = Math.max(rec.usage[k], parsed[k]);
  }
}

function hasDelta(evt) {
  const d = evt?.choices?.[0]?.delta;
  if (!d) return false;
  return Boolean(d.content || d.reasoning_content || (Array.isArray(d.tool_calls) && d.tool_calls.length));
}

function classify(kind, payload) {
  if (kind === 'helper') {
    const mt = num(payload?.max_tokens);
    if (mt === 900) return 'helper/compact';
    if (mt === 220) return 'helper/planQueries';
    if (mt === 40) return 'helper/title';
    return 'helper';
  }
  const tools = Array.isArray(payload?.tools) ? payload.tools.length : 0;
  const msgs = Array.isArray(payload?.messages) ? payload.messages : [];
  const hasToolResult = msgs.some((m) => m && m.role === 'tool');
  if (tools > 0) return hasToolResult ? 'stream/tool-round' : 'stream/prepare';
  return 'stream/answer';
}

function begin(kind, cfg, payload) {
  const run = state.run;
  if (run) run.calls += 1;
  const call = run ? run.calls : ++state.seq;
  const msgs = Array.isArray(payload?.messages) ? payload.messages : [];
  return {
    ts: new Date().toISOString(),
    kind,
    label: classify(kind, payload),
    runId: run?.runId ?? null,
    task: run?.task ?? null,
    category: run?.category ?? null,
    strategy: run?.strategy ?? 'full',
    repeat: run?.repeat ?? 1,
    call,
    model: payload?.model || cfg?.model || '',
    stream: Boolean(payload?.stream),
    maxTokens: num(payload?.max_tokens),
    messages: msgs.length,
    tools: Array.isArray(payload?.tools) ? payload.tools.length : 0,
    hasToolResult: msgs.some((m) => m && m.role === 'tool'),
  };
}

function push(rec) {
  if (typeof state.sink === 'function') {
    try {
      state.sink(rec);
    } catch {
      /* 落盘失败不影响主流程 */
    }
  }
}

function end(rec, startedAt, extra = {}) {
  rec.durationMs = Math.round(performance.now() - startedAt);
  if (extra.firstTokenMs != null) rec.firstTokenMs = Math.round(extra.firstTokenMs);
  rec.status = extra.error ? 'error' : 'ok';
  if (extra.error) rec.error = String(extra.error?.message || extra.error).slice(0, 300);
  push(rec);
}

function wrapStream(orig) {
  return async function streamCompletion(cfg, payload, signal, onEvent) {
    const messagesBefore = Array.isArray(payload?.messages) ? payload.messages.length : 0;
    if (typeof state.beforeRequest === 'function') {
      try {
        await state.beforeRequest(payload, signal);
      } catch (e) {
        if (e?.name === 'AbortError') throw e;
        /* 改写失败按原样发送 */
      }
    }
    const rec = begin('stream', cfg, payload);
    rec.messagesBefore = messagesBefore;
    rec.compacted = messagesBefore !== rec.messages;
    const startedAt = performance.now();
    let firstTokenMs = null;
    try {
      await orig(cfg, payload, signal, (evt) => {
        if (firstTokenMs == null && hasDelta(evt)) firstTokenMs = performance.now() - startedAt;
        if (evt?.usage) mergeUsage(rec, evt.usage);
        onEvent(evt);
      });
      end(rec, startedAt, { firstTokenMs });
    } catch (e) {
      end(rec, startedAt, { firstTokenMs, error: e });
      throw e;
    }
  };
}

/** 辅助调用返回 Response；在调用方读取 body 时补记 usage 与耗时 */
function wrapRequest(orig) {
  return async function requestChat(cfg, payload, opts) {
    const rec = begin('helper', cfg, payload);
    const startedAt = performance.now();
    let done = false;
    const finish = (error) => {
      if (done) return;
      done = true;
      end(rec, startedAt, { error });
    };
    try {
      const res = await orig(cfg, payload, opts);
      const readJson = res.json.bind(res);
      res.json = async () => {
        try {
          const json = await readJson();
          if (json?.usage) mergeUsage(rec, json.usage);
          finish();
          return json;
        } catch (e) {
          finish(e);
          throw e;
        }
      };
      const readText = res.text.bind(res);
      res.text = async () => {
        try {
          const text = await readText();
          finish();
          return text;
        } catch (e) {
          finish(e);
          throw e;
        }
      };
      return res;
    } catch (e) {
      finish(e);
      throw e;
    }
  };
}

function install({ sink } = {}) {
  if (sink) state.sink = sink;
  if (state.installed) return;
  const { streamCompletion, requestChat } = provider;
  provider.streamCompletion = wrapStream(streamCompletion);
  provider.requestChat = wrapRequest(requestChat);
  state.installed = true;
}

function beginRun(meta = {}) {
  state.run = { ...meta, calls: 0, startedAt: Date.now() };
  return state.run;
}

function endRun() {
  const run = state.run;
  state.run = null;
  return run;
}

module.exports = { install, beginRun, endRun, readUsage, state };
