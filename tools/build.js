'use strict';

/**
 * 打包：Windows x64 免解压目录版（release/Silo-<version>-win-x64）+ zip。
 *
 * 只产出一种形态：解压一次后双击 Silo.exe 秒开。
 * 发行目录里附带 configure-silo.bat（借用包内 Electron 的 Node 运行，无需另装 Node）。
 */

const path = require('path');
const fs = require('fs');
const { execFileSync } = require('child_process');

const builder = require('electron-builder');
const { Arch } = require('builder-util');
const pkg = require('../package.json');

const ROOT = path.resolve(__dirname, '..');
const OUT_DIR = 'release';

function buildReadme() {
  return `Silo ${pkg.version}（Windows 10 / 11 · x64）
============================================

【启动】
  双击本目录下的 Silo.exe。无需安装、无需 Node 运行时；
  整个文件夹可以随意移动（含 U 盘），目录内文件请勿单独删除或挪动。

【数据位置】
  本目录已附带 data\\config.json（默认设置），首次启动后还会生成：
    sessions.json  任务记录
    images\\       对话图片
    window.json    窗口位置大小
    app.log        启动日志（排查问题用）
  若本目录不可写，会自动回退到 %APPDATA%\\Silo\\data。

【修改设置】
  在应用里按 Ctrl+, 打开设置即可直接修改并即时生效。
  也可以在命令行用本目录的「configure-silo.bat」（无需另装 Node）：
    "configure-silo.bat" show
    "configure-silo.bat" set model deepseek-flash
    "configure-silo.bat" key
  API Key 加密存储，不会以明文写入 data\config.json。

【键盘】
  Tab 侧栏 / Ctrl+K 命令面板 / Ctrl+, 设置 / Ctrl+/ 快捷键 / Esc 停止或关闭浮层。

【提示】
  首次运行若被 Windows SmartScreen 拦截，点「更多信息 → 仍要运行」。
`;
}

/** 把配置工具、依赖模块、默认配置和启动脚本放进发行目录 */
function addConfigTool(dest) {
  const toolsDir = path.join(dest, 'tools');
  const mainDir = path.join(dest, 'src', 'main');
  fs.mkdirSync(toolsDir, { recursive: true });
  fs.mkdirSync(mainDir, { recursive: true });
  fs.copyFileSync(path.join(ROOT, 'tools', 'silo-config.js'), path.join(toolsDir, 'silo-config.js'));
  // PowerShell 5.1 需要 UTF-8 BOM 才能正确解析中文
  const ps1 = fs.readFileSync(path.join(ROOT, 'tools', 'config-menu.ps1'), 'utf8').replace(/^\uFEFF/, '');
  fs.writeFileSync(path.join(toolsDir, 'config-menu.ps1'), '\uFEFF' + ps1, 'utf8');
  for (const f of ['config.js', 'secret.js']) {
    fs.copyFileSync(path.join(ROOT, 'src', 'main', f), path.join(mainDir, f));
  }

  // 默认 config.json 放在 exe 同级 data\，可在首次启动前直接用配置工具修改
  const { DEFAULTS } = require('../src/main/config');
  const dataDir = path.join(dest, 'data');
  fs.mkdirSync(dataDir, { recursive: true });
  const cfg = { ...DEFAULTS };
  delete cfg.apiKey;
  fs.writeFileSync(path.join(dataDir, 'config.json'), JSON.stringify(cfg, null, 2), 'utf8');

  const bat = [
    '@echo off',
    'chcp 65001 >nul',
    'title Silo Config',
    'setlocal',
    'cd /d "%~dp0"',
    'powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\\config-menu.ps1" -AppDir "%~dp0." %*',
    'set "CODE=%ERRORLEVEL%"',
    'if not "%CODE%"=="0" pause',
    'endlocal & exit /b %CODE%',
    '',
  ].join('\r\n');
  fs.writeFileSync(path.join(dest, 'configure-silo.bat'), bat, 'utf8');
}

function find7za() {
  const base = process.env.LOCALAPPDATA;
  if (!base) return null;
  const cacheRoot = path.join(base, 'electron-builder', 'Cache');
  if (!fs.existsSync(cacheRoot)) return null;
  const stack = [cacheRoot];
  while (stack.length) {
    const cur = stack.pop();
    let entries = [];
    try {
      entries = fs.readdirSync(cur, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const e of entries) {
      const p = path.join(cur, e.name);
      if (e.isDirectory()) stack.push(p);
      else if (e.name.toLowerCase() === '7za.exe') return p;
    }
  }
  return null;
}

function zipFolder(cwd, name, zipPath) {
  const sevenZip = find7za();
  if (sevenZip) {
    // -mx=9 会显著拉长压缩时间，-mx=7 + 多线程在体积/耗时之间折中
    execFileSync(sevenZip, ['a', '-tzip', '-mx=7', '-mmt=on', '-y', zipPath, name], { cwd, stdio: 'inherit' });
    return;
  }
  // 兜底：PowerShell 自带 Compress-Archive
  execFileSync(
    'powershell',
    [
      '-NoProfile',
      '-Command',
      `Compress-Archive -LiteralPath '${path.join(cwd, name)}' -DestinationPath '${zipPath}' -CompressionLevel Optimal -Force`,
    ],
    { stdio: 'inherit' }
  );
}

async function main() {
  const folderName = `Silo-${pkg.version}-win-x64`;

  console.log(`[build] 构建 ${folderName}…`);
  await builder.build({
    projectDir: ROOT,
    targets: builder.Platform.WINDOWS.createTarget(['dir'], Arch.x64),
    config: pkg.build,
  });

  const outRoot = path.join(ROOT, OUT_DIR);
  const unpacked = path.join(outRoot, 'win-unpacked');
  const dest = path.join(outRoot, folderName);
  if (!fs.existsSync(unpacked)) throw new Error(`构建后未找到 ${unpacked}`);

  fs.rmSync(dest, { recursive: true, force: true });
  fs.renameSync(unpacked, dest);

  addConfigTool(dest);

  // 说明文件写 UTF-8 BOM，避免老版记事本乱码
  fs.writeFileSync(path.join(dest, 'README.txt'), '\ufeff' + buildReadme().replace(/\n/g, '\r\n'), 'utf8');

  const zipPath = path.join(outRoot, `${folderName}.zip`);
  fs.rmSync(zipPath, { force: true });
  zipFolder(outRoot, folderName, zipPath);

  const mb = (n) => (n / 1024 / 1024).toFixed(1) + ' MB';
  console.log('[build] 完成：');
  console.log('  目录   ' + dest);
  console.log('  压缩包 ' + zipPath + '（' + mb(fs.statSync(zipPath).size) + '）');
}

main().catch((e) => {
  console.error('[build] 构建失败:', (e && e.stack) || e);
  process.exit(1);
});
