'use strict';

/**
 * 上下文策略（只作用于 bench，不改 src/）。
 *
 * 原理：instrument 包装了 provider.streamCompletion，拿到的是「引擎即将发出的
 * 完整 payload」。策略在这里改写 payload.messages，等价于改引擎的历史管理方式，
 * 但完全不需要动生产代码。
 *
 *   full     原样发出（基线）
 *   compact  估算上下文超过窗口的 N%（默认 35%）就强制压缩
 *
 * 压缩保留：系统提示 + 原始任务（逐字）+ 增量状态简报 + 最近一对工具调用。
 *
 * 状态简报由一次独立的模型调用生成，会计入成本 —— 这正是要测量的东西。
 */

const provider = require('../src/agent/provider');

const COMPACT_PROMPT = [
  '你是执行状态压缩器。把给你的对话压缩成「为后续执行服务」的简报，不要写成叙事摘要。',
  '必须包含以下小节：',
  '1. 原始任务（逐字保留，不要改写、不要概括）',
  '2. 已完成事项（只写结论，不写过程）',
  '3. 当前在做什么 / 下一步做什么',
  '4. 已验证的事实（附命令、退出码、产物位置）',
  '5. 未验证的猜想与待决问题',
  '6. 完成标准（达到什么条件算做完）',
  '不要编造；信息不足写「未知」。总长度不超过 400 字。',
].join('\n');

/** 字符数 → 粗略 token 数。只用于触发判断，真实用量以 API 返回为准 */
const CHARS_PER_TOKEN = 2.2;

function textOf(content) {
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) {
    return content
      .map((p) => (p && typeof p === 'object' ? p.text || '' : ''))
      .filter(Boolean)
      .join('\n');
  }
  return '';
}

function estimateTokens(messages) {
  let chars = 0;
  for (const m of messages || []) chars += textOf(m.content).length;
  return Math.round(chars / CHARS_PER_TOKEN);
}

function hasToolCalls(m) {
  return Boolean(m && Array.isArray(m.tool_calls) && m.tool_calls.length);
}

/** 保留一对完整的 assistant(tool_calls) → tool(...)，避免出现孤儿 tool 消息 */
function tailStart(messages) {
  for (let i = messages.length - 1; i >= 0; i--) {
    const m = messages[i];
    if (m.role === 'tool') continue;
    if (hasToolCalls(m)) return i;
    if (m.role === 'user') return i;
  }
  return Math.max(0, messages.length - 1);
}

/** 把消息转成给压缩器看的纯文本对话 */
function toDialog(messages) {
  return messages
    .map((m) => {
      const body = textOf(m.content).trim();
      if (m.role === 'tool') return `【工具结果】${body.slice(0, 2000)}`;
      if (hasToolCalls(m)) {
        const calls = m.tool_calls.map((c) => `${c.function?.name || '?'}(${c.function?.arguments || ''})`).join(', ');
        return `【助手】${body ? `${body}\n` : ''}调用工具：${calls}`;
      }
      return `【${m.role === 'user' ? '用户' : '助手'}】${body.slice(0, 3000)}`;
    })
    .join('\n\n');
}

function createState(cfg, opts) {
  const state = {
    strategy: opts.strategy,
    percent: opts.percent,
    contextWindow: opts.contextWindow,
    threshold: opts.threshold,
    compactions: 0,
    failures: 0,
    peakEst: 0,
    lastEst: 0,
    brief: '',
    folded: 0,
  };

  async function summarize(prevBrief, delta, signal) {
    const parts = [];
    if (prevBrief) parts.push(`## 已有状态简报\n${prevBrief}`);
    parts.push(`## 新增对话\n${toDialog(delta)}`);
    const res = await provider.requestChat(
      cfg,
      {
        model: cfg.model,
        stream: false,
        temperature: 0,
        max_tokens: 900,
        messages: [
          { role: 'system', content: COMPACT_PROMPT },
          { role: 'user', content: parts.join('\n\n') },
        ],
      },
      { signal, timeout: 60000 }
    );
    const json = await res.json();
    const text = json?.choices?.[0]?.message?.content || '';
    if (!text.trim()) throw new Error('压缩器返回空内容');
    return text.trim();
  }

  /**
   * 增量折叠：只把「尚未折叠的非 system 消息」并入 brief，避免每轮重算。
   * 返回改写后的 messages；出错时保留旧 brief，流程不中断。
   */
  async function compact(messages, keepFrom, signal) {
    const head = messages.filter((m) => m.role === 'system');
    const nonSystem = messages.filter((m) => m.role !== 'system');
    const tail = messages.slice(keepFrom);
    const tailMessage = messages[keepFrom];
    const foldedCount = tailMessage ? nonSystem.indexOf(tailMessage) : nonSystem.length;
    const delta = nonSystem.slice(state.folded, Math.max(state.folded, foldedCount));

    if (delta.length) {
      try {
        state.brief = await summarize(state.brief, delta, signal);
        state.folded = foldedCount;
        state.compactions += 1;
      } catch (e) {
        if (e?.name === 'AbortError') throw e;
        state.failures += 1;
      }
    }

    const task = nonSystem.find((m) => m.role === 'user');
    const taskText = task ? textOf(task.content).trim() : '';
    const block = [
      '【执行状态】以下是你此前工作的压缩记录，请据此继续，不要重复已完成的工作。',
      '',
      `## 原始任务\n${taskText || '（未知）'}`,
      '',
      state.brief
        ? `## 状态简报\n${state.brief}`
        : '## 状态简报\n（压缩失败，仅保留最近一步结果，必要时自行重新确认）',
    ].join('\n');

    return [...head, { role: 'user', content: block }, ...tail];
  }

  /** instrument 在每个 stream 请求前调用 */
  async function transform(payload, signal) {
    const messages = Array.isArray(payload.messages) ? payload.messages : null;
    if (!messages || messages.length < 3) return;
    // 压缩请求本身不能再被压缩
    if (messages.some((m) => m.role === 'system' && textOf(m.content) === COMPACT_PROMPT)) return;

    const est = estimateTokens(messages);
    state.peakEst = Math.max(state.peakEst, est);
    state.lastEst = est;

    let trigger = est > state.threshold;

    if (!trigger) return;
    const keepFrom = tailStart(messages);
    if (keepFrom <= 1) return;

    payload.messages = await compact(messages, keepFrom, signal);
  }

  return { transform, state };
}

/** 从单价表里取上下文窗口；缺省按 128K */
function contextWindowOf(cfg, override) {
  const explicit = Number(override);
  if (Number.isFinite(explicit) && explicit > 0) return explicit;
  try {
    const prices = require('./prices.json');
    const entry = (prices.models || {})[cfg.model];
    const size = Number(entry?.contextWindow || prices.contextWindow);
    if (Number.isFinite(size) && size > 0) return size;
  } catch {
    /* 表缺失时用默认值 */
  }
  return 128000;
}

function create(cfg, opts = {}) {
  const name = String(opts.strategy || 'compact');
  if (name === 'full') {
    return { transform: null, reset: () => {}, stats: () => ({ strategy: 'full' }) };
  }
  if (name !== 'compact') {
    throw new Error(`未知策略：${name}（可选 full / compact）`);
  }

  const percent = Math.min(95, Math.max(5, Number(opts.percent) || 35));
  const contextWindow = contextWindowOf(cfg, opts.contextWindow);
  const threshold = Math.max(256, Math.round((contextWindow * percent) / 100));

  const ctx = createState(cfg, { strategy: name, percent, contextWindow, threshold });
  return {
    transform: ctx.transform,
    /** 每个任务开始前清空折叠状态，避免把上一个任务的简报带到下一个任务 */
    reset: () => {
      ctx.state.brief = '';
      ctx.state.folded = 0;
    },
    stats: () => ({
      strategy: ctx.state.strategy,
      percent: ctx.state.percent,
      contextWindow: ctx.state.contextWindow,
      threshold: ctx.state.threshold,
      compactions: ctx.state.compactions,
      failures: ctx.state.failures,
      peakEstTokens: ctx.state.peakEst,
    }),
  };
}

module.exports = { create, estimateTokens, contextWindowOf, COMPACT_PROMPT };
