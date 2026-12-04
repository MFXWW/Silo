@echo off
chcp 65001 >nul
cd /d "%~dp0"

echo ============================================
echo   Silo 依赖安装
echo ============================================
echo.

where node >nul 2>nul
if errorlevel 1 (
  echo [错误] 未检测到 Node.js，请先安装：https://nodejs.org/
  pause
  exit /b 1
)

set "ELECTRON_MIRROR=https://npmmirror.com/mirrors/electron/"
set "npm_config_electron_mirror=https://npmmirror.com/mirrors/electron/"

echo 正在安装依赖（使用 npmmirror 镜像）...
call npm install --no-audit --no-fund
if errorlevel 1 (
  echo.
  echo [错误] 依赖安装失败，请检查网络后重试。
  pause
  exit /b 1
)

echo.
echo 安装完成。现在可以双击 start-silo.vbs 启动，或运行 npm start。
pause
