'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');

const { sum } = require('../src/math/sum');
const { average } = require('../src/math/average');

test('sum 累加数组，空数组为 0', () => {
  assert.equal(sum([1, 2, 3]), 6);
  assert.equal(sum([]), 0);
});

test('average 求平均，空数组为 0', () => {
  assert.equal(average([2, 4]), 3);
  assert.equal(average([]), 0);
});
