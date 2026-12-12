#!/usr/bin/env node
'use strict';

// 用例库 checkout 之后的验收脚本：
// - 中文/空格/深层路径必须存在，内容完好；
// - 二进制文件字节数必须一致；
// - build/ 与 dist/ 必须被默认排除。

const fs = require('fs');
const path = require('path');

const root = path.resolve(__dirname, '..');
const problems = [];

function check(name, fn) {
  try {
    fn();
    console.log('ok    ' + name);
  } catch (err) {
    problems.push(name + ': ' + err.message);
    console.error('FAIL  ' + name + ': ' + err.message);
  }
}

function mustExist(rel) {
  if (!fs.existsSync(path.join(root, rel))) throw new Error('缺少 ' + rel);
}

check('中文 + 空格文件名', () => {
  mustExist('docs/设计 说明.md');
  mustExist('src/中文模块.js');
  mustExist('assets/图 1.txt');
});

check('深层目录', () => {
  const deep = path.join(root, 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'deep.txt');
  if (!fs.existsSync(deep)) throw new Error('缺少 deep.txt');
  if (fs.readFileSync(deep, 'utf8').trim() !== 'deep-ok') throw new Error('deep.txt 内容不对');
});

check('二进制文件', () => {
  const blob = path.join(root, 'assets', 'blob.bin');
  if (!fs.existsSync(blob)) throw new Error('缺少 blob.bin');
  const size = fs.statSync(blob).size;
  if (size !== 256) throw new Error('blob.bin 应为 256 字节，实际 ' + size);
});

check('默认排除 build/ 与 dist/', () => {
  if (fs.existsSync(path.join(root, 'build'))) throw new Error('build/ 不应被检出');
  if (fs.existsSync(path.join(root, 'dist'))) throw new Error('dist/ 不应被检出');
});

check('many/ 文件数量', () => {
  const many = path.join(root, 'many');
  if (!fs.existsSync(many)) throw new Error('缺少 many/');
  const count = fs.readdirSync(many).filter((n) => n.endsWith('.txt')).length;
  if (count !== 12) throw new Error('many/ 应有 12 个 txt，实际 ' + count);
});

if (problems.length) {
  console.error(`\n共 ${problems.length} 项失败。`);
  process.exit(1);
}
console.log('\nOK  用例库 checkout 结果符合预期。');
