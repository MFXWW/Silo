'use strict';

/**
 * Agent 引擎：一次运行的生命周期编排。
 *
 * 结构（与界面事件一一对应）：
 *   run()           选择真实模型或 mock
 *   runAgent()      准备阶段（思考 / 检索工具）→ 回答阶段（流式正文）
 *   runRound()      单轮流式补全，收集正文、推理与工具调用
 *   executeTool()   执行一次工具调用（当前只有检索类）
 *
 * 电脑控制工具走 registry + policy，本轮注册表为空：
 * 有工具时先按 risk 判断是否需要审批，审批事件已预留。
 */

const { getConfig } = require('../main/config');
const { readImageDataUrl } = require('../main/store');
const { searchWeb, pageText, hostOf } = require('./search');
const { ApiError, requestChat, friendlyError, streamCompletion } = require('./provider');
const {
  PREPARE_PROMPT,
  ANSWER_PROMPT,
  WEB_SEARCH_TOOL,
  FETCH_PAGE_TOOL,
  buildSystemPrompt,
  helperModel,
  planQueries,
  toolTitle,
} = require('./prompt');
const registry = require('./tools/registry');
const policy = require('./policy');
const { EVENT_TYPES: T } = require('./events');

const MOCK = process.env.SILO_MOCK === '1';
const MAX_PREPARE_ROUNDS = 5;
const MAX_IMAGES = 6;
const MAX_IMAGE_CHARS = 4 * 1024 * 1024;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/* ---------------- 消息与图片 ---------------- */

/** 只接受内嵌的 base64 图片，禁止 http(s) 外链 */
function sanitizeImage(value) {
  if (typeof value !== 'string') return '';
  const v = value.trim();
  if (v.length > MAX_IMAGE_CHARS) return '';
  if (!/^data:image\/(?:png|jpe?g|webp|gif);base64,[A-Za-z0-9+/=\s]+$/i.test(v)) return '';
  return v;
}

/** 图片引用可以是内嵌 data URL，也可以是磁盘上的文件 id */
function resolveImageRef(ref) {
  const inline = sanitizeImage(ref);
  if (inline) return inline;
  if (typeof ref === 'string') return readImageDataUrl(ref.trim());
  return '';
}

/** 把带图片的消息转换成 OpenAI 兼容的多模态 content 数组 */
function toApiMessage(m) {
  if (!m.images || !m.images.length) return { role: m.role, content: m.content };
  const parts = [];
  if (m.content) parts.push({ type: 'text', text: m.content });
  for (const url of m.images) parts.push({ type: 'image_url', image_url: { url } });
  return { role: m.role, content: parts };
}

function parseToolArgs(raw) {
  if (!raw) return {};
  if (typeof raw === 'object') return raw;
  try {
    return JSON.parse(raw);
  } catch {
    return {};
  }
}

/* ---------------- 单轮补全 ---------------- */

async function runRound(chatCfg, payload, signal, handlers = {}) {
  const contentParts = [];
  const reasoningParts = [];
  const slots = [];
  let usage = null;

  await streamCompletion(chatCfg, payload, signal, (evt) => {
    const delta = evt?.choices?.[0]?.delta || {};
    if (delta.reasoning_content) {
      reasoningParts.push(delta.reasoning_content);
      handlers.onReasoning?.(delta.reasoning_content);
    }
    if (delta.content) {
      contentParts.push(delta.content);
      handlers.onContent?.(delta.content);
    }
    if (Array.isArray(delta.tool_calls)) {
      for (const part of delta.tool_calls) {
        const index = Number.isInteger(part.index) ? part.index : slots.length;
        const slot = slots[index] || (slots[index] = { id: '', name: '', arguments: '' });
        if (part.id) slot.id = part.id;
        const fn = part.function || {};
        if (fn.name) slot.name = fn.name;
        if (typeof fn.arguments === 'string') slot.arguments += fn.arguments;
        else if (fn.arguments && typeof fn.arguments === 'object') slot.arguments = JSON.stringify(fn.arguments);
      }
    }
    if (evt?.usage) usage = evt.usage;
  });

  const toolCalls = slots
    .filter(Boolean)
    .map((slot, i) => ({
      id: slot.id || `call_${Date.now().toString(36)}_${i}`,
      name: slot.name,
      args: parseToolArgs(slot.arguments),
      raw: slot.arguments,
    }))
    .filter((c) => c.name);

  return { content: contentParts.join(''), reasoning: reasoningParts.join(''), toolCalls, usage };
}

/* ---------------- 来源与检索上下文 ---------------- */

/** 合并来源并按全局顺序重新编号 */
function mergeSourceRefs(all, incoming) {
  const byUrl = new Map(all.map((s) => [s.url, s]));
  const added = [];
  for (const src of incoming || []) {
    if (!src?.url) continue;
    const exist = byUrl.get(src.url);
    if (exist) {
      if (!exist.text && src.text) exist.text = src.text;
      continue;
    }
    const item = { ...src, id: all.length + 1 };
    all.push(item);
    byUrl.set(item.url, item);
    added.push(item);
  }
  return added;
}

function buildSearchContext(label, added) {
  if (!added.length) return `【联网搜索】关键词：${label}\n没有新的结果（与已有资料重复）。`;
  const stamp = new Date().toLocaleString('zh-CN', { hour12: false });
  let budget = 12000;
  const blocks = [`【联网搜索结果】关键词：${label}；检索时间：${stamp}`];
  for (const s of added) {
    if (budget <= 0) break;
    let block = `\n[${s.id}] ${s.title}\n链接：${s.url}\n`;
    if (s.snippet) block += `摘要：${s.snippet}\n`;
    if (s.text) {
      const room = Math.max(0, Math.min(4000, budget));
      const excerpt = s.text.slice(0, room);
      block += `正文摘录：${excerpt}\n`;
      budget -= excerpt.length;
    }
    budget -= 150;
    blocks.push(block);
  }
  blocks.push('\n引用以上资料时请在句末标注对应编号，如 [1][2]。');
  return blocks.join('');
}

/* ---------------- 工具执行 ---------------- */

async function executeTool(call, { cfg, signal, allSources, emit, step }) {
  const tool = registry.get(call.name);
  if (tool) {
    if (policy.requiresApproval(tool)) {
      emit({
        type: T.APPROVAL_REQUEST,
        id: step.id,
        name: tool.name,
        risk: policy.riskOf(tool),
      });
      return { ok: false, summary: '等待人工审批', content: '错误：该操作需要人工审批，本版本尚未提供审批界面。' };
    }
    return tool.execute(call.args, { signal, emit, step });
  }

  const args = call.args || {};
  if (call.name === 'web_search') {
    const query = String(args.query || args.q || '').trim();
    if (!query) return { ok: false, summary: '缺少搜索关键词', content: '错误：缺少 query 参数。' };
    const bundle = await searchWeb([query], { results: cfg.searchResults, pages: cfg.searchPages, signal });
    if (!bundle.sources.length) {
      return { ok: false, summary: '没有找到结果', content: `【联网搜索】关键词：${query}\n没有找到结果。` };
    }
    const added = mergeSourceRefs(allSources, bundle.sources);
    return {
      ok: true,
      summary: `找到 ${bundle.sources.length} 条来源${
        added.length < bundle.sources.length ? '（部分与已有资料重复）' : ''
      }`,
      content: buildSearchContext(query, added),
      sources: allSources.slice(),
    };
  }

  if (call.name === 'fetch_page') {
    const url = String(args.url || '').trim();
    if (!/^https?:\/\//i.test(url)) {
      return { ok: false, summary: 'URL 无效', content: '错误：需要 http/https 网页地址。' };
    }
    const page = await pageText(url, { signal, timeout: 12000 });
    const text = String(page.text || '').slice(0, 6000);
    if (!text) return { ok: false, summary: '没有可读取的正文', content: '错误：页面没有可读取的正文。' };
    return {
      ok: true,
      summary: `已读取 ${text.length} 字`,
      content: `【网页内容】\n标题：${page.title || hostOf(url)}\n链接：${url}\n\n${text}`,
    };
  }

  return { ok: false, summary: '未知工具', content: `错误：未知工具 ${call.name}` };
}

function throwIfAborted(signal) {
  if (signal?.aborted) {
    const e = new Error('aborted');
    e.name = 'AbortError';
    throw e;
  }
}

/* ---------------- 主流程 ---------------- */

async function runAgent({ cfg, history, webSearch, emit, signal }) {
  const hasImages = history.some((m) => m.images && m.images.length);
  const model = hasImages ? cfg.visionModel || cfg.model : cfg.model;
  const chatCfg = hasImages && cfg.visionBaseUrl ? { ...cfg, baseUrl: cfg.visionBaseUrl } : cfg;

  const system = buildSystemPrompt(cfg);
  const baseMessages = [];
  if (system) baseMessages.push({ role: 'system', content: system });
  baseMessages.push(...history.map(toApiMessage));

  const messages = baseMessages.slice();
  const extras = [];
  const pushExtra = (m) => {
    messages.push(m);
    extras.push(m);
  };
  const allSources = [];
  let stepSeq = 0;

  const emitStep = (step) => emit({ type: T.STEP, step: { ...step } });
  const makeStep = (kind, extra = {}) => {
    const step = { id: `st${++stepSeq}`, kind, state: 'running', ...extra };
    emitStep(step);
    return step;
  };
  const updateStep = (step, patch = {}) => {
    Object.assign(step, patch);
    emitStep(step);
  };

  const usage = { prompt_tokens: 0, completion_tokens: 0, total_tokens: 0 };
  const addUsage = (u) => {
    if (!u) return;
    usage.prompt_tokens += Number(u.prompt_tokens) || 0;
    usage.completion_tokens += Number(u.completion_tokens) || 0;
    usage.total_tokens += Number(u.total_tokens) || 0;
  };

  emit({ type: T.MODEL, model });
  emit({ type: T.PHASE, phase: 'prepare' });
  emit({ type: T.STATUS, text: '准备中…' });

  const supportsTools = !/reasoner/i.test(String(model));
  const tools = webSearch && supportsTools ? [WEB_SEARCH_TOOL, FETCH_PAGE_TOOL] : [];
  if (tools.length) messages.splice(system ? 1 : 0, 0, { role: 'system', content: PREPARE_PROMPT });

  /** 模型不支持工具调用时，用内置检索兜底 */
  const builtinSearch = async () => {
    emit({ type: T.STATUS, text: '分析搜索关键词…' });
    let queries = [];
    try {
      queries = await planQueries(cfg, history, signal);
    } catch (e) {
      if (e?.name === 'AbortError') throw e;
    }
    if (!queries.length) return;
    const step = makeStep('tool', {
      name: 'web_search',
      title: `联网搜索：${queries.join(' · ')}`,
      args: { query: queries.join(' · ') },
    });
    try {
      const bundle = await searchWeb(queries, { results: cfg.searchResults, pages: cfg.searchPages, signal });
      const added = mergeSourceRefs(allSources, bundle.sources);
      if (allSources.length) emit({ type: T.SOURCES, sources: allSources.slice() });
      updateStep(step, {
        state: bundle.sources.length ? 'done' : 'error',
        ok: bundle.sources.length > 0,
        summary: bundle.sources.length ? `找到 ${bundle.sources.length} 条来源` : '没有找到结果',
      });
      pushExtra({ role: 'system', content: buildSearchContext(queries.join(' · '), added) });
    } catch (e) {
      if (e?.name === 'AbortError') throw e;
      updateStep(step, { state: 'error', ok: false, summary: '搜索失败' });
      pushExtra({ role: 'system', content: `【联网搜索】搜索失败：${e.message || e}` });
    }
  };

  if (webSearch && !tools.length) await builtinSearch();

  let answered = false;
  const flushAnswer = async (text) => {
    if (!text) return;
    emit({ type: T.PHASE, phase: 'answer' });
    emit({ type: T.STATUS, text: '' });
    for (let i = 0; i < text.length; i += 160) {
      throwIfAborted(signal);
      emit({ type: T.DELTA, text: text.slice(i, i + 160) });
      if (text.length > 400) await sleep(6);
    }
    answered = true;
  };

  for (let round = 1; round <= MAX_PREPARE_ROUNDS; round++) {
    const think = makeStep('think', { text: '' });
    const payload = {
      model,
      messages,
      stream: true,
      stream_options: { include_usage: true },
      temperature: cfg.temperature,
      max_tokens: cfg.maxTokens,
    };
    if (tools.length) {
      payload.tools = tools;
      payload.tool_choice = 'auto';
    }

    let result;
    try {
      result = await runRound(chatCfg, payload, signal, {
        onReasoning: (t) => {
          think.text = (think.text || '') + t;
          emit({ type: T.STEP_DELTA, id: think.id, text: t });
        },
      });
    } catch (e) {
      // 部分模型 / 兼容接口不支持 tools：降级为内置检索后重试
      const unsupported =
        tools.length && e instanceof ApiError && (e.status === 400 || /tool|function/i.test(e.message || ''));
      if (unsupported) {
        updateStep(think, {
          state: 'error',
          text: `${think.text || ''}${think.text ? '\n\n' : ''}（当前模型不支持工具调用，已切换为内置检索）`,
        });
        tools.length = 0;
        const prepIdx = messages.findIndex((m) => m.role === 'system' && m.content === PREPARE_PROMPT);
        if (prepIdx >= 0) messages.splice(prepIdx, 1);
        if (webSearch) await builtinSearch();
        continue;
      }
      throw e;
    }

    addUsage(result.usage);

    if (result.content && result.toolCalls.length) {
      // 与工具调用同一轮的正文属于过程性说明，归入思考段
      think.text = `${think.text || ''}${think.text ? '\n\n' : ''}${result.content}`;
    }
    updateStep(think, { state: 'done' });

    if (!result.toolCalls.length) {
      await flushAnswer(result.content || '');
      break;
    }

    pushExtra({
      role: 'assistant',
      content: result.content || '',
      tool_calls: result.toolCalls.map((c) => ({
        id: c.id,
        type: 'function',
        function: { name: c.name, arguments: c.raw || JSON.stringify(c.args) },
      })),
    });

    for (const call of result.toolCalls) {
      const step = makeStep('tool', {
        name: call.name,
        title: toolTitle(call.name, call.args),
        args: call.args,
      });
      let out;
      try {
        out = await executeTool(call, { cfg, signal, allSources, emit, step });
      } catch (e) {
        if (e?.name === 'AbortError') throw e;
        out = { ok: false, summary: '执行失败', content: `工具执行失败：${e.message || e}` };
      }
      if (out.sources) emit({ type: T.SOURCES, sources: out.sources });
      updateStep(step, { state: out.ok ? 'done' : 'error', ok: out.ok, summary: out.summary });
      pushExtra({ role: 'tool', tool_call_id: call.id, content: out.content });
    }
  }

  if (!answered) {
    // 准备轮次用尽或最终轮没有正文：单独调用一次回答阶段
    const answerMessages = baseMessages.slice();
    answerMessages.splice(system ? 1 : 0, 0, { role: 'system', content: ANSWER_PROMPT });
    answerMessages.push(...extras);

    const think = makeStep('think', { text: '' });
    emit({ type: T.STATUS, text: '整理答案…' });
    let switched = false;
    const payload = {
      model,
      messages: answerMessages,
      stream: true,
      stream_options: { include_usage: true },
      temperature: cfg.temperature,
      max_tokens: cfg.maxTokens,
    };

    const result = await runRound(chatCfg, payload, signal, {
      onReasoning: (t) => {
        think.text = (think.text || '') + t;
        emit({ type: T.STEP_DELTA, id: think.id, text: t });
      },
      onContent: (t) => {
        if (!switched) {
          switched = true;
          emit({ type: T.PHASE, phase: 'answer' });
          emit({ type: T.STATUS, text: '' });
          updateStep(think, { state: 'done' });
        }
        emit({ type: T.DELTA, text: t });
      },
    });
    addUsage(result.usage);
    if (!switched) {
      updateStep(think, { state: 'done' });
      await flushAnswer(result.content || '');
    } else {
      answered = true;
    }
  }

  emit({ type: T.USAGE, usage });
  emit({ type: T.DONE });
}

/* ---------------- Mock（SILO_MOCK=1） ---------------- */

async function mockRun(emit) {
  emit({ type: T.MODEL, model: 'mock-model' });
  emit({ type: T.PHASE, phase: 'prepare' });
  emit({ type: T.STATUS, text: '准备中…' });

  const think1 = { id: 'mock-1', kind: 'think', state: 'running', text: '' };
  emit({ type: T.STEP, step: { ...think1 } });
  for (const chunk of ['先判断问题类型，', '这是一个演示请求，', '需要一次联网检索来说明工具调用。']) {
    think1.text += chunk;
    emit({ type: T.STEP_DELTA, id: think1.id, text: chunk });
    await sleep(140);
  }
  emit({ type: T.STEP, step: { ...think1, state: 'done' } });

  const tool = {
    id: 'mock-2',
    kind: 'tool',
    name: 'web_search',
    title: '联网搜索：Silo 演示',
    state: 'running',
    args: { query: 'Silo 演示' },
  };
  emit({ type: T.STEP, step: { ...tool } });
  await sleep(500);
  emit({
    type: T.SOURCES,
    sources: [
      {
        id: 1,
        title: 'Silo 示例资料',
        url: 'https://example.com/silo',
        host: 'example.com',
        snippet: '这是模拟模式返回的示例来源。',
      },
    ],
  });
  emit({ type: T.STEP, step: { ...tool, state: 'done', ok: true, summary: '找到 1 条来源' } });

  const think2 = { id: 'mock-3', kind: 'think', state: 'running', text: '' };
  emit({ type: T.STEP, step: { ...think2 } });
  for (const chunk of ['资料已经足够，', '接下来组织最终回答。']) {
    think2.text += chunk;
    emit({ type: T.STEP_DELTA, id: think2.id, text: chunk });
    await sleep(120);
  }
  emit({ type: T.STEP, step: { ...think2, state: 'done' } });

  emit({ type: T.PHASE, phase: 'answer' });
  emit({ type: T.STATUS, text: '' });
  const parts = [
    '（模拟模式：未调用真实 API）\n\n你好，我是 **Silo**。\n\n',
    '- 准备阶段的思考与检索会折叠在「处理过程」里\n',
    '- 正文只在回答阶段流式输出\n\n',
    '```python\ndef greet(name: str) -> str:\n    return f"你好，{name}！"\n\nprint(greet("Silo"))\n```\n\n',
    '| 能力 | 状态 |\n| --- | --- |\n| 多轮思考 | ✓ |\n| 联网检索 | ✓ |\n| 电脑操作 | 未接入 |\n',
  ];
  for (const p of parts) {
    emit({ type: T.DELTA, text: p });
    await sleep(70);
  }
  emit({ type: T.USAGE, usage: { prompt_tokens: 120, completion_tokens: 88, total_tokens: 208 } });
  emit({ type: T.DONE });
}

/* ---------------- 对外入口 ---------------- */

/** 把界面传来的消息整理成引擎可用的历史 */
function normalizeHistory(raw) {
  const history = [];
  for (const m of Array.isArray(raw) ? raw : []) {
    if (!m || (m.role !== 'user' && m.role !== 'assistant')) continue;
    const text = typeof m.content === 'string' ? m.content : '';
    const images =
      m.role === 'user' && Array.isArray(m.images)
        ? m.images.map(resolveImageRef).filter(Boolean).slice(0, MAX_IMAGES)
        : [];
    if (!text.trim() && !images.length) continue;
    history.push({ role: m.role, content: text, images });
  }
  return history;
}

/**
 * 启动一次运行。
 * @param {{ history: any[], webSearch?: boolean, emit: Function, signal: AbortSignal }} params
 */
async function run({ history, webSearch, emit, signal }) {
  emit({ type: T.RUN_START, at: Date.now() });

  if (MOCK) {
    await mockRun(emit);
    return;
  }

  const cfg = getConfig();
  if (!cfg.apiKey) {
    emit({ type: T.ERROR, code: 'NO_KEY', message: '未配置 API Key' });
    return;
  }

  const list = normalizeHistory(history);
  if (!list.length || list[list.length - 1].role !== 'user') {
    emit({ type: T.ERROR, message: '请求格式有误' });
    return;
  }

  await runAgent({ cfg, history: list, webSearch: !!webSearch, emit, signal });
}

/** 生成任务标题 */
async function generateTitle(messages) {
  const cfg = getConfig();
  if (!cfg.apiKey) return '';
  try {
    const turns = (Array.isArray(messages) ? messages : []).slice(-2);
    const res = await requestChat(
      cfg,
      {
        model: helperModel(cfg),
        stream: false,
        temperature: 0.3,
        max_tokens: 40,
        messages: [
          {
            role: 'system',
            content: '用不超过 14 个汉字给这段任务起一个标题，直接输出标题，不要引号、标点和解释。',
          },
          ...turns.map((m) => ({ role: m.role, content: String(m.content).slice(0, 800) })),
        ],
      },
      { timeout: 25000 }
    );
    const j = await res.json();
    let title = (j?.choices?.[0]?.message?.content || '').trim().replace(/^["'「『]|["'」』]$/g, '');
    title = title.replace(/\s+/g, ' ').slice(0, 20);
    return title;
  } catch {
    return '';
  }
}

/** 设置里的搜索自测 */
async function testSearch(query) {
  const cfg = getConfig();
  const q = String(query || '').trim();
  if (!q) return { error: '缺少 query' };
  try {
    const bundle = await searchWeb([q], { results: cfg.searchResults, pages: Math.min(1, cfg.searchPages) });
    return {
      queries: bundle.queries,
      sources: bundle.sources.map((s) => ({ id: s.id, title: s.title, url: s.url, host: s.host })),
    };
  } catch (e) {
    return { error: e.message || String(e) };
  }
}

module.exports = {
  run,
  generateTitle,
  testSearch,
  friendlyError,
  readImageDataUrl,
  sanitizeImage,
};
