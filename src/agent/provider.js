'use strict';

/**
 * OpenAI 兼容的聊天补全客户端：请求、SSE 解析、错误友好化。
 * Key 只在这里使用，不进入渲染进程。
 */

const RETRY_DELAY = 800;

class ApiError extends Error {
  constructor(status, body) {
    super(extractMessage(body) || `HTTP ${status}`);
    this.status = status;
    this.body = body;
  }
}

function extractMessage(body) {
  if (!body) return '';
  try {
    const j = typeof body === 'string' ? JSON.parse(body) : body;
    return j?.error?.message || j?.message || '';
  } catch {
    return typeof body === 'string' ? body.slice(0, 300) : '';
  }
}

function apiUrl(baseUrl, p) {
  let b = String(baseUrl || 'https://api.deepseek.com').trim().replace(/\/+$/, '');
  if (/\/chat\/completions$/i.test(b)) b = b.replace(/\/chat\/completions$/i, '');
  return b + p;
}

function friendlyError(err) {
  if (err instanceof ApiError) {
    if (err.status === 401) return 'API Key 无效';
    if (err.status === 402) return '账户余额不足';
    if (err.status === 429) return '请求过于频繁（429）';
    if (err.status === 400) return `请求被拒：${err.message}`;
    if (err.status >= 500) return `模型服务异常（${err.status}）`;
    return `请求失败（${err.status}）：${err.message}`;
  }
  if (err?.name === 'TimeoutError') return '请求超时';
  if (/fetch failed|ENOTFOUND|ECONNRESET|ECONNREFUSED|ETIMEDOUT/i.test(String(err?.message))) {
    return '无法连接 API，请检查网络或地址';
  }
  return err?.message || '未知错误';
}

async function requestChat(cfg, payload, { signal, timeout = 120000 } = {}) {
  const signals = [];
  if (signal) signals.push(signal);
  if (timeout) signals.push(AbortSignal.timeout(timeout));
  const res = await fetch(apiUrl(cfg.baseUrl, '/chat/completions'), {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      Authorization: `Bearer ${cfg.apiKey}`,
    },
    body: JSON.stringify(payload),
    signal: signals.length > 1 ? AbortSignal.any(signals) : signals[0],
  });
  if (!res.ok) throw new ApiError(res.status, await res.text().catch(() => ''));
  return res;
}

/** 读取上游 SSE 流，逐条回调；未吐字前允许重试一次 */
async function streamCompletion(cfg, payload, signal, onEvent) {
  let attempt = 0;
  for (;;) {
    let received = false;
    try {
      const res = await requestChat(cfg, payload, { signal, timeout: 0 });
      const reader = res.body.getReader();
      const decoder = new TextDecoder();
      let buf = '';
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        buf += decoder.decode(value, { stream: true }).replace(/\r\n/g, '\n');
        let idx;
        while ((idx = buf.indexOf('\n\n')) >= 0) {
          const chunk = buf.slice(0, idx);
          buf = buf.slice(idx + 2);
          for (const line of chunk.split('\n')) {
            if (!line.startsWith('data:')) continue;
            const data = line.slice(5).trim();
            if (!data) continue;
            if (data === '[DONE]') return;
            try {
              onEvent(JSON.parse(data));
              received = true;
            } catch {
              /* 忽略无法解析的片段 */
            }
          }
        }
      }
      return;
    } catch (e) {
      if (e?.name === 'AbortError' || signal?.aborted) throw e;
      attempt += 1;
      const retriable = !(e instanceof ApiError) || e.status === 429 || e.status >= 500;
      if (attempt > 1 || !retriable || received) throw e;
      await new Promise((r) => setTimeout(r, RETRY_DELAY));
    }
  }
}

module.exports = { ApiError, apiUrl, extractMessage, friendlyError, requestChat, streamCompletion };
