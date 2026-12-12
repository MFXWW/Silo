'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

// 这一行在修复前会抛 Cannot find module './maths/sum'
const { total } = require('../src/index');

test('index 导出的 total 与 sum 一致', () => {
  assert.equal(total([4, 5, 6]), 15);
});
