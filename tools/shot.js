'use strict';

/**
 * 截图 / 冒烟：用真实 Electron 窗口跑一遍应用再截图。
 *
 *   node_modules\electron\dist\electron.exe tools\shot.js out.png
 *   $env:SILO_SHOT_JS="document.documentElement.dataset.theme='dark'"; electron tools\shot.js dark.png
 *
 * 会使用独立的临时数据目录，不影响正式运行的数据。
 */

const path = require('path');

const ROOT = path.join(__dirname, '..');
process.env.SILO_DATA = process.env.SILO_DATA || path.join(ROOT, 'tmp-shot-data');
process.env.SILO_SHOT = path.resolve(process.argv[2] || path.join(ROOT, 'shot.png'));

require('../src/main/main.js');
