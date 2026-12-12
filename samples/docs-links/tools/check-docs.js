#!/usr/bin/env node
'use strict';

const fs = require('fs');
const path = require('path');

const ROOT = process.cwd();
const SKIP_DIRS = new Set(['node_modules', '.git', 'target', 'dist', 'build', 'out']);
const issues = [];

function walk(dir, out) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) continue;
      walk(path.join(dir, entry.name), out);
    } else if (entry.isFile() && entry.name.toLowerCase().endsWith('.md')) {
      out.push(path.join(dir, entry.name));
    }
  }
}

function rel(p) {
  return path.relative(ROOT, p).split(path.sep).join('/');
}

function slug(text) {
  return text
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s_-]/gu, '')
    .replace(/\s+/g, '-');
}

function headingSlugs(file) {
  const slugs = new Set();
  for (const line of fs.readFileSync(file, 'utf8').split(/\r?\n/)) {
    const m = /^#{1,6}\s+(.+?)\s*#*\s*$/.exec(line);
    if (m) slugs.add(slug(m[1]));
  }
  return slugs;
}

const files = [];
walk(ROOT, files);
files.sort();

for (const file of files) {
  const text = fs.readFileSync(file, 'utf8');
  const links = /\[[^\]]*\]\(([^)\s]+)\)/g;
  let m;
  while ((m = links.exec(text))) {
    let target = m[1];
    if (/^(https?:|mailto:)/i.test(target)) continue;

    let hash = '';
    const at = target.indexOf('#');
    if (at >= 0) {
      hash = target.slice(at + 1);
      target = target.slice(0, at);
    }

    let targetFile = file;
    if (target) {
      try { target = decodeURIComponent(target); } catch (_) { /* keep raw */ }
      targetFile = path.resolve(path.dirname(file), target);
      if (!fs.existsSync(targetFile)) {
        issues.push(`${rel(file)}: 链接指向不存在的文件 -> ${target}`);
        continue;
      }
    }

    if (hash) {
      let decoded = hash;
      try { decoded = decodeURIComponent(hash); } catch (_) { /* keep raw */ }
      if (!headingSlugs(targetFile).has(slug(decoded))) {
        issues.push(`${rel(file)}: 锚点不存在 -> ${rel(targetFile)}#${decoded}`);
      }
    }
  }
}

// 更新日志的版本条目必须按日期从新到旧排列
const changelog = path.join(ROOT, 'docs', 'CHANGELOG.md');
if (fs.existsSync(changelog)) {
  const entries = [];
  for (const line of fs.readFileSync(changelog, 'utf8').split(/\r?\n/)) {
    const m = /^##\s+(v?\d+\.\d+\.\d+)\s+-\s+(\d{4}-\d{2}-\d{2})\s*$/.exec(line);
    if (m) entries.push({ version: m[1], date: m[2] });
  }
  for (let i = 1; i < entries.length; i++) {
    if (entries[i].date > entries[i - 1].date) {
      issues.push(
        `docs/CHANGELOG.md: ${entries[i].version} (${entries[i].date}) 排在 ` +
        `${entries[i - 1].version} (${entries[i - 1].date}) 之后，日期应从新到旧`
      );
    }
  }
}

if (issues.length) {
  for (const issue of issues) console.error('FAIL  ' + issue);
  console.error(`\n共 ${issues.length} 个问题。`);
  process.exit(1);
}

console.log(`OK  ${files.length} 个 Markdown 文件，链接与锚点全部有效，更新日志顺序正确。`);
