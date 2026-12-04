'use strict';

/**
 * 提示词与检索类工具定义。
 *
 * 两阶段生成：
 *   准备阶段 —— 思考 + 可选检索工具，正文不展示；
 *   回答阶段 —— 只输出最终答复。
 */

const { requestChat } = require('./provider');
const { hostOf } = require('./search');

const FAST_MODEL = 'deepseek-flash';

/** 辅助任务（检索规划 / 标题）用快速模型，避免 reasoner 拖慢或输出非 JSON */
function helperModel(cfg) {
  return cfg.model === 'deepseek-reasoner' ? FAST_MODEL : cfg.model;
}

const PREPARE_PROMPT = [
  '【准备阶段】',
  '你在正式回答前先做准备工作，最终答复会在下一阶段展示给用户。',
  '需要最新信息、事实核验或外部资料时，调用 web_search；需要深入阅读某个页面时，调用 fetch_page。',
  '可以多轮检索和思考，并自行判断资料是否足够；资料足够后直接给出最终答复，不要在答复里复述工具调用细节。',
  '本版本还没有接入电脑操作工具，不要声称已经点击、输入、打开或修改了本机任何东西。',
].join('\n');

const ANSWER_PROMPT = [
  '【回答阶段】',
  '准备结束。请基于以上思考与工具结果，直接给用户最终答复。',
  '不要提及准备阶段、内部思考或工具调用；引用联网资料时在句末标注 [编号]。',
].join('\n');

const WEB_SEARCH_TOOL = {
  type: 'function',
  function: {
    name: 'web_search',
    description: '联网搜索。返回带编号的来源、摘要与正文摘录；需要最新信息、事实核验或外部资料时使用。',
    parameters: {
      type: 'object',
      properties: {
        query: { type: 'string', description: '搜索引擎查询词，尽量具体' },
      },
      required: ['query'],
    },
  },
};

const FETCH_PAGE_TOOL = {
  type: 'function',
  function: {
    name: 'fetch_page',
    description: '读取指定网页的正文，用于深入阅读 web_search 返回的来源。',
    parameters: {
      type: 'object',
      properties: {
        url: { type: 'string', description: '要读取的网页地址（http/https）' },
      },
      required: ['url'],
    },
  },
};

function buildSystemPrompt(cfg) {
  const today = new Date().toLocaleDateString('zh-CN', {
    year: 'numeric',
    month: 'long',
    day: 'numeric',
    weekday: 'long',
  });
  return [cfg.systemPrompt.trim(), `当前日期：${today}。`].filter(Boolean).join('\n');
}

function toolTitle(name, args) {
  if (name === 'web_search') {
    const q = String(args?.query || '').trim().slice(0, 80);
    return `联网搜索：${q || '…'}`;
  }
  if (name === 'fetch_page') return `读取网页：${hostOf(args?.url) || args?.url || '…'}`;
  return `工具：${name || '未知'}`;
}

/** 让模型把问题改写成 1–3 条检索词；失败时退回原问题前 60 字 */
async function planQueries(cfg, history, signal) {
  const recent = history
    .slice(-4)
    .map((m) => `${m.role === 'user' ? '用户' : '助手'}：${String(m.content).slice(0, 300)}`)
    .join('\n');
  const lastUser = [...history].reverse().find((m) => m.role === 'user')?.content || '';

  try {
    const res = await requestChat(
      cfg,
      {
        model: helperModel(cfg),
        stream: false,
        temperature: 0,
        max_tokens: 220,
        messages: [
          {
            role: 'system',
            content:
              '你是搜索关键词生成器。根据对话最后一条用户消息，生成 1-3 条最适合搜索引擎的查询词：' +
              '中文优先，关键词具体（含主体、时间、限定词），不要整句复制，不要解释。' +
              '只输出 JSON，格式：{"queries":["...","..."]}',
          },
          { role: 'user', content: `对话上下文：\n${recent}\n\n请为最后一条用户消息生成查询词。` },
        ],
      },
      { signal, timeout: 30000 }
    );
    const json = await res.json();
    const text = json?.choices?.[0]?.message?.content || '';
    const m = text.match(/\{[\s\S]*\}/);
    if (m) {
      const obj = JSON.parse(m[0]);
      const qs = (Array.isArray(obj.queries) ? obj.queries : [])
        .filter((q) => typeof q === 'string' && q.trim())
        .map((q) => q.trim())
        .slice(0, 3);
      if (qs.length) return qs;
    }
  } catch (e) {
    if (e?.name === 'AbortError') throw e;
  }
  const fallback = String(lastUser).replace(/\s+/g, ' ').trim().slice(0, 60);
  return fallback ? [fallback] : [];
}

module.exports = {
  FAST_MODEL,
  PREPARE_PROMPT,
  ANSWER_PROMPT,
  WEB_SEARCH_TOOL,
  FETCH_PAGE_TOOL,
  helperModel,
  buildSystemPrompt,
  toolTitle,
  planQueries,
};
