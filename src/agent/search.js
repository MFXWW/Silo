'use strict';

/**
 * 联网搜索：无需额外搜索 API Key。
 * 依次尝试 Bing RSS → DuckDuckGo HTML，再抓取前若干网页正文，
 * 拼装成给模型阅读的参考资料（带编号，便于引用）。
 */

const UA =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 ' +
  '(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36';

const ENTITIES = {
  amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: ' ', '#39': "'", '#34': '"',
};

function decodeEntities(s) {
  if (!s) return '';
  return String(s)
    .replace(/<!\[CDATA\[([\s\S]*?)\]\]>/g, '$1')
    .replace(/&(#x?[0-9a-fA-F]+|[a-zA-Z]+);/g, (m, code) => {
      if (code[0] === '#') {
        const hex = code[1] === 'x' || code[1] === 'X';
        const num = parseInt(code.slice(hex ? 2 : 1), hex ? 16 : 10);
        return Number.isFinite(num) ? String.fromCodePoint(num) : m;
      }
      const v = ENTITIES[code.toLowerCase()];
      return v === undefined ? m : v;
    });
}

function stripTags(html) {
  return decodeEntities(String(html || '').replace(/<[^>]*>/g, ' ')).replace(/\s+/g, ' ');
}

function decodeBuffer(buf, contentType) {
  let charset = (/charset=["']?([\w-]+)/i.exec(contentType || '') || [])[1];
  if (!charset) {
    const head = buf.subarray(0, 4096).toString('latin1');
    charset = (/charset=["']?([\w-]+)/i.exec(head) || [])[1];
  }
  charset = (charset || 'utf-8').toLowerCase();
  if (/^(gb2312|gbk|gb18030)$/.test(charset)) charset = 'gb18030';
  try {
    return new TextDecoder(charset).decode(buf);
  } catch {
    return buf.toString('utf8');
  }
}

function anySignal(signal, ms) {
  const list = [];
  if (signal) list.push(signal);
  if (ms > 0) list.push(AbortSignal.timeout(ms));
  if (!list.length) return undefined;
  return list.length === 1 ? list[0] : AbortSignal.any(list);
}

async function fetchRaw(url, opts = {}) {
  const res = await fetch(url, {
    method: opts.method || 'GET',
    body: opts.body,
    redirect: 'follow',
    signal: anySignal(opts.signal, opts.timeout || 9000),
    headers: {
      'User-Agent': UA,
      'Accept-Language': 'zh-CN,zh;q=0.9,en;q=0.7',
      Accept: 'text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8',
      Referer: opts.referer || 'https://cn.bing.com/',
      ...(opts.headers || {}),
    },
  });
  if (!res.ok) throw new Error(`HTTP ${res.status} @ ${new URL(url).host}`);
  const buf = Buffer.from(await res.arrayBuffer());
  return { buf, type: res.headers.get('content-type') || '' };
}

/* ---------------- 搜索源 ---------------- */

function xmlField(block, name) {
  const m = new RegExp(`<${name}[^>]*>([\\s\\S]*?)</${name}>`, 'i').exec(block);
  return m ? decodeEntities(m[1]).trim() : '';
}

async function bingRss(query, opts) {
  const url =
    'https://cn.bing.com/search?q=' +
    encodeURIComponent(query) +
    '&format=rss&count=10&setlang=zh-hans&mkt=zh-CN';
  const { buf, type } = await fetchRaw(url, { signal: opts.signal, timeout: 9000 });
  const xml = decodeBuffer(buf, type);
  const items = [];
  for (const m of xml.matchAll(/<item>([\s\S]*?)<\/item>/gi)) {
    const block = m[1];
    const link = xmlField(block, 'link');
    if (!link) continue;
    items.push({
      title: stripTags(xmlField(block, 'title')) || link,
      url: link,
      snippet: stripTags(xmlField(block, 'description')).slice(0, 300),
    });
  }
  if (!items.length) throw new Error('bing: 无结果');
  return items;
}

function unDDG(href) {
  try {
    if (href.startsWith('//')) href = 'https:' + href;
    const u = new URL(href);
    if (u.hostname.endsWith('duckduckgo.com') && u.searchParams.get('uddg')) {
      return decodeURIComponent(u.searchParams.get('uddg'));
    }
    return href;
  } catch {
    return href;
  }
}

async function duckHtml(query, opts) {
  const { buf, type } = await fetchRaw('https://html.duckduckgo.com/html/', {
    method: 'POST',
    body: 'q=' + encodeURIComponent(query) + '&kl=cn-zh',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    signal: opts.signal,
    timeout: 9000,
  });
  const html = decodeBuffer(buf, type);
  const items = [];
  const re = /<a[^>]+class="[^"]*result__a[^"]*"[^>]*href="([^"]+)"[^>]*>([\s\S]*?)<\/a>/gi;
  let m;
  while ((m = re.exec(html))) {
    const url = unDDG(decodeEntities(m[1]));
    if (!/^https?:/i.test(url)) continue;
    items.push({ title: stripTags(m[2]) || url, url, snippet: '' });
    if (items.length >= 10) break;
  }
  if (!items.length) {
    const re2 = /<a[^>]+href="([^"]+)"[^>]+class="[^"]*result__a[^"]*"[^>]*>([\s\S]*?)<\/a>/gi;
    while ((m = re2.exec(html))) {
      const url = unDDG(decodeEntities(m[1]));
      if (!/^https?:/i.test(url)) continue;
      items.push({ title: stripTags(m[2]) || url, url, snippet: '' });
      if (items.length >= 10) break;
    }
  }
  const snippets = [];
  const reS = /<a[^>]+class="[^"]*result__snippet[^"]*"[^>]*>([\s\S]*?)<\/a>/gi;
  while ((m = reS.exec(html))) snippets.push(stripTags(m[1]));
  items.forEach((it, i) => {
    if (!it.snippet && snippets[i]) it.snippet = snippets[i].slice(0, 300);
  });
  if (!items.length) throw new Error('ddg: 无结果');
  return items;
}

/* ---------------- 网页正文 ---------------- */

async function pageText(url, opts = {}) {
  const { buf, type } = await fetchRaw(url, {
    signal: opts.signal,
    timeout: opts.timeout || 8500,
    referer: opts.referer,
  });
  if (type && !/text\/html|text\/plain|xhtml|xml/i.test(type)) throw new Error('非网页内容');
  let html = decodeBuffer(buf.subarray(0, 900 * 1024), type);
  const title = stripTags((/<title[^>]*>([\s\S]*?)<\/title>/i.exec(html) || [])[1] || '');
  html = html
    .replace(/<!--[\s\S]*?-->/g, ' ')
    .replace(/<(script|style|noscript|svg|iframe|template|head|nav|footer|form)[\s\S]*?<\/\1\s*>/gi, ' ')
    .replace(/<\/(p|div|li|tr|h[1-6]|section|article|blockquote)>/gi, '\n')
    .replace(/<br\s*\/?>/gi, '\n');
  const text = decodeEntities(html.replace(/<[^>]+>/g, ' '))
    .replace(/[ \t\r\f\v\u00a0]+/g, ' ')
    .replace(/\s*\n\s*/g, '\n')
    .replace(/\n{2,}/g, '\n')
    .trim();
  return { title, url, text: text.slice(0, 6000) };
}

async function mapLimit(items, limit, fn) {
  const out = new Array(items.length);
  let index = 0;
  const workers = new Array(Math.min(limit, items.length || 1)).fill(0).map(async () => {
    while (index < items.length) {
      const i = index++;
      try {
        out[i] = await fn(items[i], i);
      } catch {
        out[i] = null;
      }
    }
  });
  await Promise.all(workers);
  return out;
}

function hostOf(url) {
  try {
    return new URL(url).hostname.replace(/^www\./, '');
  } catch {
    return '';
  }
}

/**
 * @param {string[]} queries
 * @param {{results?:number, pages?:number, signal?:AbortSignal}} opts
 * @returns {Promise<{sources:Array, context:string, queries:string[]}>}
 */
async function searchWeb(queries, opts = {}) {
  const qs = (queries || []).map((q) => String(q || '').trim()).filter(Boolean).slice(0, 3);
  if (!qs.length) return { sources: [], context: '', queries: [] };

  const perQuery = Math.max(3, Math.min(10, Number(opts.results) || 6));
  const groups = await Promise.all(
    qs.map(async (q) => {
      try {
        return { query: q, items: await bingRss(q, opts).then((r) => r.slice(0, perQuery)) };
      } catch {}
      try {
        return { query: q, items: await duckHtml(q, opts).then((r) => r.slice(0, perQuery)) };
      } catch {}
      return { query: q, items: [] };
    })
  );

  // 去重 + 编号
  const seen = new Set();
  const sources = [];
  for (const g of groups) {
    for (const it of g.items) {
      if (!it.url || seen.has(it.url)) continue;
      seen.add(it.url);
      sources.push({
        id: sources.length + 1,
        title: it.title || hostOf(it.url),
        url: it.url,
        snippet: it.snippet || '',
        host: hostOf(it.url),
        query: g.query,
      });
      if (sources.length >= 30) break;
    }
    if (sources.length >= 30) break;
  }

  // 抓取正文：多抓候选页，取前 N 个抓取成功的（部分站点会 403）
  const pageCount = Math.max(0, Math.min(5, Number(opts.pages) || 0));
  if (pageCount > 0 && sources.length) {
    const candidates = sources.slice(0, Math.min(sources.length, pageCount * 2 + 2));
    const fetched = await mapLimit(candidates, 3, (s) =>
      pageText(s.url, { signal: opts.signal, timeout: 8500 }).then((p) => ({ ...p, id: s.id }))
    );
    let used = 0;
    for (const p of fetched) {
      if (!p || used >= pageCount) continue;
      if ((p.text || '').length < 200) continue;
      const src = sources.find((s) => s.id === p.id);
      if (!src) continue;
      src.text = p.text;
      used += 1;
      if (!src.title || src.title === src.host) src.title = p.title || src.title;
    }
  }

  // 拼装给模型的资料
  const stamp = new Date().toLocaleString('zh-CN', { hour12: false });
  let budget = 14000;
  const blocks = [`【联网搜索结果】检索时间：${stamp}`];
  for (const s of sources) {
    if (budget <= 0) break;
    let block = `\n[${s.id}] ${s.title}\n链接：${s.url}\n`;
    if (s.snippet) block += `摘要：${s.snippet}\n`;
    if (s.text) {
      const room = Math.max(0, Math.min(4500, budget));
      const excerpt = s.text.slice(0, room);
      block += `正文摘录：${excerpt}\n`;
      budget -= excerpt.length;
    }
    budget -= 200;
    blocks.push(block);
  }
  blocks.push(
    '\n请优先依据以上资料回答；引用指定内容时在句末标注对应编号，如 [1][2]；资料不足或互相矛盾时请明确说明。'
  );

  return { sources, context: sources.length ? blocks.join('') : '', queries: qs };
}

module.exports = { searchWeb, pageText, hostOf };
