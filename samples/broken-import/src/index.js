'use strict';

// BUG: 目录名是 math，不是 maths
const { sum } = require('./maths/sum');
const { average } = require('./math/average');

function total(numbers) {
  return sum(numbers);
}

module.exports = { sum, average, total };
