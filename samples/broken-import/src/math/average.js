'use strict';

const { sum } = require('./sum');

function average(numbers) {
  if (numbers.length === 0) return 0;
  return sum(numbers) / numbers.length;
}

module.exports = { average };
