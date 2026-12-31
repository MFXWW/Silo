@echo off
chcp 65001 >nul
title Silo 仅打包前端
setlocal
cd /d "%~dp0"

echo ============================================
echo   Silo 仅打包前端（不重新编译 Rust）
echo ============================================
echo.

powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\build-frontend.ps1"
if errorlevel 1 (
  echo.
  echo [失败] 前端打包失败，请查看上方日志。
  pause
  exit /b 1
)

echo.
echo [完成] 重启 Silo 后生效
pause
