@echo off
chcp 65001 >nul
title Silo 打包
setlocal
cd /d "%~dp0"

echo ============================================
echo   Silo 打包（Windows 10/11 x64）
echo ============================================
echo.

where node >nul 2>nul
if errorlevel 1 (
  echo [错误] 未检测到 Node.js，请先安装：https://nodejs.org/
  pause
  exit /b 1
)
if not exist "node_modules\electron-builder\package.json" (
  echo [错误] 依赖不完整，请先运行 install-dependencies.bat。
  pause
  exit /b 1
)

set "ELECTRON_MIRROR=https://npmmirror.com/mirrors/electron/"
set "ELECTRON_BUILDER_BINARIES_MIRROR=https://npmmirror.com/mirrors/electron-builder-binaries/"

node "tools\build.js"
if errorlevel 1 (
  echo.
  echo [失败] 打包失败，请查看上方日志。
  pause
  exit /b 1
)

echo.
echo [完成] release\ 下已生成目录与 zip。
pause
