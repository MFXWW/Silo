'use strict';

/**
 * Silo 设置管理（终端工具）
 *
 * 应用的模型相关设置保存在 data/config.json；界面内可直接修改，本工具是命令行替代入口。
 * 本工具是唯一推荐的修改入口：
 *   npm run config                 交互式菜单
 *   node tools/silo-config.js show
 *   node tools/silo-config.js set model deepseek-reasoner
 *   node tools/silo-config.js set temperature 0.7
 *   node tools/silo-config.js key            （隐藏输入，设置/更换 API Key）
 *   node tools/silo-config.js clear-key
 *   node tools/silo-config.js reset          （恢复默认值，保留 Key）
 *
 * API Key 写入前会加密（Electron 下 safeStorage / 纯 Node 下 AES-256-GCM），
 * 文件中只保留密文 apiKeyEnc。
 */

const fs = require('fs');
const path = require('path');
const readline = require('readline');

const ROOT = path.join(__dirname, '..');

/* ---------------- 参数与数据目录 ---------------- */

function parseArgs(argv) {
  const out = { dataDir: '', positional: [] };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === '--data' || a === '-d') out.dataDir = argv[++i] || '';
    else if (a.startsWith('--data=')) out.dataDir = a.slice(7);
    else out.positional.push(a);
  }
  return out;
}

const ARGS = parseArgs(process.argv.slice(2));

// 打包目录里由 ELECTRON_RUN_AS_NODE 调用：提示语换成可直接双击的脚本名
const CLI = process.env.ELECTRON_RUN_AS_NODE ? 'configure-silo.bat' : 'node tools/silo-config.js';

if (ARGS.dataDir) {
  process.env.SILO_DATA = path.resolve(ARGS.dataDir);
} else if (!process.env.SILO_DATA) {
  // 免安装版可能把配置放在 %APPDATA%\Silo\data
  const localCfg = path.join(ROOT, 'data', 'config.json');
  const appDataCfg = path.join(process.env.APPDATA || '', 'Silo', 'data', 'config.json');
  if (!fs.existsSync(localCfg) && process.env.APPDATA && fs.existsSync(appDataCfg)) {
    process.env.SILO_DATA = path.dirname(appDataCfg);
  }
}

const { CONFIG_PATH, DATA_DIR, DEFAULTS, readFileConfig, normalize, maskKey } = require('../src/main/config');
const { encryptKey, decryptKey } = require('../src/main/secret');

/* ---------------- 字段定义 ---------------- */

const FIELDS = [
  { id: 'baseUrl', label: 'API 地址', type: 'string' },
  { id: 'model', label: '模型', type: 'string' },
  { id: 'visionModel', label: '图片理解模型', type: 'string' },
  { id: 'visionBaseUrl', label: '图片理解 API 地址', type: 'string' },
  { id: 'temperature', label: '温度', type: 'number' },
  { id: 'maxTokens', label: '最大输出 tokens', type: 'number' },
  { id: 'systemPrompt', label: '系统提示词', type: 'string' },
  { id: 'searchResults', label: '搜索结果数', type: 'number' },
  { id: 'searchPages', label: '抓取正文页数', type: 'number' },
];

const ALIASES = {
  'base-url': 'baseUrl',
  baseurl: 'baseUrl',
  'api-url': 'baseUrl',
  model: 'model',
  'vision-model': 'visionModel',
  visionmodel: 'visionModel',
  'image-model': 'visionModel',
  'vision-base-url': 'visionBaseUrl',
  visionbaseurl: 'visionBaseUrl',
  'vision-url': 'visionBaseUrl',
  'image-url': 'visionBaseUrl',
  temperature: 'temperature',
  temp: 'temperature',
  'max-tokens': 'maxTokens',
  maxtokens: 'maxTokens',
  'system-prompt': 'systemPrompt',
  systemprompt: 'systemPrompt',
  'search-results': 'searchResults',
  searchresults: 'searchResults',
  'search-pages': 'searchPages',
  searchpages: 'searchPages',
};

const byId = (id) => FIELDS.find((f) => f.id === id);

/* ---------------- 读 / 写 ---------------- */

function loadRaw() {
  return readFileConfig() || {};
}

/** 把补丁合并进配置，只保留已知字段；Key 始终以密文形式保留 */
function buildConfig(raw, patch) {
  const merged = normalize({ ...raw, ...patch });
  const out = {};
  for (const f of FIELDS) out[f.id] = merged[f.id];

  if (patch && Object.prototype.hasOwnProperty.call(patch, '__clearKey')) {
    // 不写入 apiKeyEnc
  } else if (patch && typeof patch.__newKey === 'string' && patch.__newKey) {
    const enc = encryptKey(patch.__newKey, DATA_DIR);
    if (enc) out.apiKeyEnc = enc;
  } else if (raw.apiKeyEnc && typeof raw.apiKeyEnc === 'object') {
    out.apiKeyEnc = raw.apiKeyEnc; // 保留原密文（可能由应用用 DPAPI 写入，终端无法解密）
  } else if (typeof raw.apiKey === 'string' && raw.apiKey.trim()) {
    // 旧版明文配置：顺手迁移为密文
    const enc = encryptKey(raw.apiKey.trim(), DATA_DIR);
    if (enc) out.apiKeyEnc = enc;
  }
  return out;
}

function writeConfig(cfg) {
  fs.mkdirSync(DATA_DIR, { recursive: true });
  if (fs.existsSync(CONFIG_PATH)) {
    try {
      fs.copyFileSync(CONFIG_PATH, CONFIG_PATH + '.bak');
    } catch {}
  }
  const tmp = CONFIG_PATH + '.tmp';
  fs.writeFileSync(tmp, JSON.stringify(cfg, null, 2), 'utf8');
  fs.renameSync(tmp, CONFIG_PATH);
}

function keyState(raw) {
  if (raw.apiKeyEnc && typeof raw.apiKeyEnc === 'object') {
    const plain = decryptKey(raw.apiKeyEnc, DATA_DIR);
    if (plain) return `已加密保存（${maskKey(plain)}）`;
    return '已加密保存（由应用写入，终端无法读取明文）';
  }
  if (typeof raw.apiKey === 'string' && raw.apiKey.trim()) {
    return `明文（${maskKey(raw.apiKey.trim())}），下次保存会自动加密`;
  }
  return '未设置';
}

/* ---------------- 输出 ---------------- */

function printSummary(raw) {
  const c = normalize(raw);
  const width = Math.max(...FIELDS.map((f) => displayWidth(f.label)));
  console.log('');
  console.log('  Silo 设置');
  console.log('  ─────────────────────────────');
  for (const f of FIELDS) {
    const val = f.id === 'systemPrompt' ? (c.systemPrompt ? `${c.systemPrompt.slice(0, 40)}${c.systemPrompt.length > 40 ? '…' : ''}` : '（空）') : String(c[f.id]);
    console.log(`  ${f.label}${' '.repeat(width - displayWidth(f.label))}  ${val}`);
  }
  console.log(`  API Key${' '.repeat(Math.max(0, width - displayWidth('API Key')))}  ${keyState(raw)}`);
  console.log('  ─────────────────────────────');
  console.log(`  配置文件：${CONFIG_PATH}`);
  console.log('  修改后需重启 Silo 才生效');
  console.log('');
}

function displayWidth(s) {
  let w = 0;
  for (const ch of String(s)) w += /[\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe4f\uff00-\uff60\uffe0-\uffe6]/.test(ch) ? 2 : 1;
  return w;
}

/* ---------------- 输入 ---------------- */

function ask(question) {
  return new Promise((resolve) => {
    const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
    rl.question(question, (ans) => {
      rl.close();
      resolve(ans.trim());
    });
  });
}

/** 隐藏输入（显示为 *）；非 TTY 时按普通行读取 */
function askSecret(question) {
  if (!process.stdin.isTTY) return ask(question);
  return new Promise((resolve) => {
    process.stdout.write(question + '\n');
    const stdin = process.stdin;
    stdin.setRawMode(true);
    stdin.resume();
    stdin.setEncoding('utf8');
    let val = '';

    const cleanup = () => {
      stdin.removeListener('data', onData);
      stdin.setRawMode(false);
      stdin.pause();
    };
    const onData = (chunk) => {
      for (const ch of chunk) {
        if (ch === '\r' || ch === '\n' || ch === '\u0004') {
          cleanup();
          process.stdout.write('\n');
          return resolve(val.trim());
        }
        if (ch === '\u0003') {
          cleanup();
          process.stdout.write('\n已取消\n');
          process.exit(130);
        }
        if (ch === '\u007f' || ch === '\b') {
          if (val) {
            val = val.slice(0, -1);
            process.stdout.write('\b \b');
          }
          continue;
        }
        if (ch === '\u001b') continue; // 忽略方向键等转义
        if (ch >= ' ') {
          val += ch;
          process.stdout.write('*');
        }
      }
    };
    stdin.on('data', onData);
  });
}

/* ---------------- 操作 ---------------- */

function setField(id, value) {
  const field = byId(id);
  if (!field) throw new Error(`未知字段：${id}`);
  if (field.type === 'number' && !Number.isFinite(Number(value))) {
    throw new Error(`${field.label} 需要是数字，收到：${value || '（空）'}`);
  }
  const raw = loadRaw();
  const merged = normalize({ ...raw, [field.id]: value });
  writeConfig(buildConfig(raw, { [field.id]: merged[field.id] }));
  console.log(`已更新 ${field.label} -> ${merged[field.id] === '' ? '（空）' : merged[field.id]}`);
}

function saveKey(key) {
  if (!key) throw new Error('Key 不能为空');
  const raw = loadRaw();
  writeConfig(buildConfig(raw, { __newKey: key }));
  console.log(`API Key 已加密保存：${maskKey(key)}`);
}

function clearKey() {
  const raw = loadRaw();
  writeConfig(buildConfig(raw, { __clearKey: true }));
  console.log('API Key 已删除');
}

function resetAll() {
  const raw = loadRaw();
  const defaults = {};
  for (const f of FIELDS) defaults[f.id] = DEFAULTS[f.id];
  writeConfig(buildConfig(raw, defaults));
  console.log('已恢复默认设置（API Key 保留）');
}

function usage() {
  console.log(`
Silo 设置管理（命令行入口；应用内 Ctrl+, 亦可直接修改）

用法：
  ${CLI} [--data <目录>]            交互式菜单
  ${CLI} show                       查看当前设置
  ${CLI} path                       显示配置文件路径
  ${CLI} set <字段> <值>            修改单个字段
  ${CLI} key [值]                   设置/更换 API Key（不带值则隐藏输入）
  ${CLI} clear-key                  删除 API Key
  ${CLI} reset                      恢复默认值（保留 Key）

字段：${FIELDS.map((f) => f.id).join(' / ')}

示例：
  ${CLI} set model deepseek-reasoner
  ${CLI} set vision-model Qwen/Qwen2.5-VL-72B-Instruct
  ${CLI} set vision-url https://api.siliconflow.cn/v1
  ${CLI} set temperature 0.7
  ${CLI} set system-prompt "回答尽量简洁"

说明：
  - 设置保存在 ${CONFIG_PATH}
  - 图片理解模型/地址留空时，带图片的对话会沿用主模型与主地址
  - API Key 始终以密文（apiKeyEnc）保存
  - 修改后需重启 Silo 才生效
`);
}

/* ---------------- 交互式菜单 ---------------- */

async function interactive() {
  for (;;) {
    const raw = loadRaw();
    printSummary(raw);
    console.log('  1 API 地址   2 模型         3 图片理解模型');
    console.log('  4 图片 API   5 温度         6 最大 tokens');
    console.log('  7 系统提示词 8 搜索结果数   9 抓取页数');
    console.log('  k 设置 API Key   d 删除 API Key   r 恢复默认   q 退出');
    console.log('');
    const choice = (await ask('请选择> ')).toLowerCase();
    if (!choice || choice === 'q') return;

    try {
      switch (choice) {
        case '1':
          await editField('baseUrl', 'API 地址（留空用默认）');
          break;
        case '2':
          await editField('model', '模型名');
          break;
        case '3':
          await editField('visionModel', '图片理解模型名（留空跟随主模型）');
          break;
        case '4':
          await editField('visionBaseUrl', '图片理解 API 地址（留空跟随主地址）');
          break;
        case '5':
          await editField('temperature', '温度 0~2');
          break;
        case '6':
          await editField('maxTokens', '最大输出 tokens');
          break;
        case '7': {
          const cur = normalize(raw).systemPrompt;
          console.log(cur ? `当前：\n${cur}\n` : '当前：（空）');
          const v = await ask('输入新的系统提示词（直接回车保持，输入 - 恢复默认）> ');
          if (v === '-') setField('systemPrompt', '');
          else if (v) setField('systemPrompt', v);
          break;
        }
        case '8':
          await editField('searchResults', '搜索结果数 3~10');
          break;
        case '9':
          await editField('searchPages', '抓取正文页数 0~5');
          break;
        case 'k': {
          const k = await askSecret('粘贴 API Key（输入不回显，回车确认）> ');
          if (k) saveKey(k);
          break;
        }
        case 'd':
          clearKey();
          break;
        case 'r': {
          const ok = (await ask('确认恢复默认设置？(y/N) > ')).toLowerCase();
          if (ok === 'y' || ok === 'yes') resetAll();
          break;
        }
        default:
          console.log('无此选项');
      }
    } catch (e) {
      console.error('操作失败：' + e.message);
    }
  }
}

async function editField(id, title) {
  const raw = loadRaw();
  const cur = normalize(raw)[id];
  const hint = cur === '' ? '（空）' : cur;
  console.log(`当前 ${byId(id).label}：${hint}`);
  const v = await ask(`${title}（直接回车保持）> `);
  if (v) setField(id, v);
}

/* ---------------- 入口 ---------------- */

async function main() {
  const [cmd, ...rest] = ARGS.positional;
  if (!cmd) return interactive();

  switch (cmd.toLowerCase()) {
    case 'show':
    case 'list':
    case 'view':
      printSummary(loadRaw());
      return;
    case 'path':
      console.log(CONFIG_PATH);
      return;
    case 'set': {
      const name = rest[0];
      const value = rest.slice(1).join(' ');
      const id = ALIASES[String(name || '').toLowerCase()] || (byId(name) && name);
      if (!id) throw new Error(`未知字段：${name || '（空）'}\n可用字段：${FIELDS.map((f) => f.id).join(' / ')}`);
      setField(id, value);
      printSummary(loadRaw());
      return;
    }
    case 'key':
    case 'set-key': {
      // 打包版没有可用的控制台 stdin：由菜单脚本通过 SILO_CONFIG_KEY 传入
      const val =
        rest.join(' ').trim() ||
        String(process.env.SILO_CONFIG_KEY || '').trim() ||
        (await askSecret('粘贴 API Key（输入不回显，回车确认）> '));
      saveKey(val);
      printSummary(loadRaw());
      return;
    }
    case 'clear-key':
    case 'del-key':
      clearKey();
      printSummary(loadRaw());
      return;
    case 'reset':
      resetAll();
      printSummary(loadRaw());
      return;
    case 'help':
    case '-h':
    case '--help':
      usage();
      return;
    default:
      usage();
      throw new Error(`未知命令：${cmd}`);
  }
}

main().catch((e) => {
  console.error('\n' + (e && e.message ? e.message : e));
  process.exit(1);
});



