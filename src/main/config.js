'use strict';

/**
 * 配置读写：data/config.json。
 * API Key 不落明文：Electron 下用 safeStorage（DPAPI）加密，纯 Node 下用 AES-256-GCM。
 * 渲染进程只拿得到脱敏配置，真实 Key 不出主进程。
 * 修改入口：应用内设置面板（IPC），或终端工具 tools/silo-config.js。
 */

const fs = require('fs');
const path = require('path');
const { encryptKey, decryptKey } = require('./secret');

const ROOT = path.resolve(__dirname, '..', '..');
const DATA_DIR = path.resolve(process.env.SILO_DATA || path.join(ROOT, 'data'));
const CONFIG_PATH = path.join(DATA_DIR, 'config.json');

/** 默认系统提示词：留空（或只有空白）时回落到这里 */
const DEFAULT_SYSTEM_PROMPT = [
  '你是 Silo，运行在 Windows 桌面上的电脑操作 Agent 宿主程序。',
  '',
  '回答要求：',
  '- 默认用简体中文；用户使用其他语言或明确要求时跟随用户。',
  '- 先给结论，再补充必要的过程和细节；简单问题直接答，不复述问题、不堆标题。',
  '- 不确定就直说，不编造事实、来源或数据。',
  '- 代码、命令、配置用 Markdown 代码块并标注语言；数学公式用 LaTeX（行内 $...$，独立 $$...$$）。',
  '- 消息中出现【联网搜索结果】时，以这些资料为准作答，并在引用处用 [编号] 标注来源。',
  '- 用户附带图片时，先概括图片中的关键信息，再回答问题。',
  '',
  '当前版本的能力边界（必须遵守）：',
  '- 你只能对话、阅读用户提供的图片与附件、联网检索；还不会操作鼠标、键盘、窗口或本机文件。',
  '- 用户要求操作电脑时，说明这项能力尚未接入，并给出他们可以自己执行的步骤；不要声称已经执行。',
  '- 保持客观中立，不输出违法、有害或侵犯他人隐私的内容。',
].join('\n');

const DEFAULTS = {
  apiKey: '',
  baseUrl: 'https://api.deepseek.com',
  model: 'deepseek-flash',
  visionModel: '',
  visionBaseUrl: '',
  temperature: 1.0,
  maxTokens: 8192,
  systemPrompt: DEFAULT_SYSTEM_PROMPT,
  searchResults: 6,
  searchPages: 3,
};

let cache = null;

function clamp(n, min, max, fallback) {
  const v = Number(n);
  if (!Number.isFinite(v)) return fallback;
  return Math.min(max, Math.max(min, v));
}

function normalize(raw) {
  const c = { ...DEFAULTS, ...(raw || {}) };
  return {
    apiKey: typeof c.apiKey === 'string' ? c.apiKey.trim() : '',
    baseUrl: (typeof c.baseUrl === 'string' && c.baseUrl.trim()) || DEFAULTS.baseUrl,
    model: (typeof c.model === 'string' && c.model.trim()) || DEFAULTS.model,
    visionModel: typeof c.visionModel === 'string' ? c.visionModel.trim() : '',
    visionBaseUrl: typeof c.visionBaseUrl === 'string' ? c.visionBaseUrl.trim().replace(/\/+$/, '') : '',
    temperature: clamp(c.temperature, 0, 2, DEFAULTS.temperature),
    maxTokens: clamp(c.maxTokens, 256, 65536, DEFAULTS.maxTokens),
    systemPrompt:
      typeof c.systemPrompt === 'string' && c.systemPrompt.trim() ? c.systemPrompt : DEFAULTS.systemPrompt,
    searchResults: clamp(c.searchResults, 3, 10, DEFAULTS.searchResults),
    searchPages: clamp(c.searchPages, 0, 5, DEFAULTS.searchPages),
  };
}

function readFileConfig() {
  try {
    const raw = fs.readFileSync(CONFIG_PATH, 'utf8').replace(/^\uFEFF/, '');
    const json = JSON.parse(raw);
    return json && typeof json === 'object' ? json : null;
  } catch {
    return null;
  }
}

function extractKey(raw) {
  if (!raw) return '';
  if (raw.apiKeyEnc) {
    const key = decryptKey(raw.apiKeyEnc, DATA_DIR);
    if (key) return key.trim();
  }
  return typeof raw.apiKey === 'string' ? raw.apiKey.trim() : '';
}

/** 写盘时只保存密文（兼容旧版明文配置的自动迁移） */
function persistConfig(cfg) {
  const out = {
    baseUrl: cfg.baseUrl,
    model: cfg.model,
    visionModel: cfg.visionModel,
    visionBaseUrl: cfg.visionBaseUrl,
    temperature: cfg.temperature,
    maxTokens: cfg.maxTokens,
    systemPrompt: cfg.systemPrompt,
    searchResults: cfg.searchResults,
    searchPages: cfg.searchPages,
  };
  if (cfg.apiKey) {
    const enc = encryptKey(cfg.apiKey, DATA_DIR);
    if (enc) out.apiKeyEnc = enc;
  }
  try {
    fs.mkdirSync(DATA_DIR, { recursive: true });
    fs.writeFileSync(CONFIG_PATH, JSON.stringify(out, null, 2), 'utf8');
  } catch (e) {
    console.error('[config] 保存失败:', e.message);
  }
}

function getConfig() {
  if (cache) return cache;
  const raw = readFileConfig();
  cache = normalize(raw ? { ...raw, apiKey: extractKey(raw) } : null);
  let migrate = false;
  // 旧配置把 Key 明文写在 apiKey 字段 → 读到后立刻改写成密文
  if (raw && typeof raw.apiKey === 'string' && raw.apiKey.trim()) migrate = true;
  // 旧版默认模型 deepseek-chat → DeepSeek 官方接口统一换成 deepseek-flash
  if (raw && raw.model === 'deepseek-chat' && /deepseek\.com/i.test(String(raw.baseUrl || ''))) {
    cache.model = DEFAULTS.model;
    migrate = true;
  }
  if (migrate) persistConfig(cache);
  return cache;
}

function maskKey(key) {
  if (!key) return '';
  if (key.length <= 10) return '****';
  return key.slice(0, 5) + '…' + key.slice(-4);
}

function assertHttpUrl(value, label) {
  if (!value) return '';
  let parsed;
  try {
    parsed = new URL(value);
  } catch {
    throw new Error(`${label}不是有效的地址`);
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    throw new Error(`${label}必须以 http:// 或 https:// 开头`);
  }
  return value;
}

/**
 * 保存界面提交的设置。只接受已知字段，URL 在这里校验，
 * 数值由 normalize 夹到合法区间；返回保存后的脱敏配置。
 */
function saveConfig(patch) {
  const p = patch && typeof patch === 'object' ? patch : {};
  const cur = getConfig();
  const next = { ...cur };

  if (typeof p.baseUrl === 'string') next.baseUrl = p.baseUrl.trim() || DEFAULTS.baseUrl;
  if (typeof p.model === 'string') next.model = p.model.trim() || DEFAULTS.model;
  if (typeof p.visionModel === 'string') next.visionModel = p.visionModel.trim();
  if (typeof p.visionBaseUrl === 'string') {
    next.visionBaseUrl = p.visionBaseUrl.trim().replace(/\/+$/, '');
  }
  if (typeof p.systemPrompt === 'string') next.systemPrompt = p.systemPrompt;
  if (p.temperature !== undefined) next.temperature = p.temperature;
  if (p.maxTokens !== undefined) next.maxTokens = p.maxTokens;
  if (p.searchResults !== undefined) next.searchResults = p.searchResults;
  if (p.searchPages !== undefined) next.searchPages = p.searchPages;

  assertHttpUrl(next.baseUrl, 'API 地址');
  if (next.visionBaseUrl) assertHttpUrl(next.visionBaseUrl, '图片 API 地址');

  if (p.clearApiKey === true) {
    next.apiKey = '';
  } else if (typeof p.apiKey === 'string' && p.apiKey.trim()) {
    next.apiKey = p.apiKey.trim();
  }

  cache = normalize(next);
  persistConfig(cache);
  return publicConfig();
}

function publicConfig() {
  const c = getConfig();
  return {
    baseUrl: c.baseUrl,
    model: c.model,
    visionModel: c.visionModel,
    visionBaseUrl: c.visionBaseUrl,
    temperature: c.temperature,
    maxTokens: c.maxTokens,
    systemPrompt: c.systemPrompt,
    searchResults: c.searchResults,
    searchPages: c.searchPages,
    hasApiKey: !!c.apiKey,
    keyHint: maskKey(c.apiKey),
    configPath: CONFIG_PATH,
  };
}

module.exports = {
  DEFAULTS,
  CONFIG_PATH,
  DATA_DIR,
  getConfig,
  normalize,
  readFileConfig,
  persistConfig,
  saveConfig,
  publicConfig,
  maskKey,
};
