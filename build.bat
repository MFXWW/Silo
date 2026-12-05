@echo off
chcp 65001 >nul
title Silo 打包
setlocal
cd /d "%~dp0"

echo ============================================
echo   Silo 打包（Windows 10/11 x64 · Tauri 2）
echo ============================================
echo.

where cargo >nul 2>nul
if errorlevel 1 if defined CARGO_HOME if exist "%CARGO_HOME%\bin\cargo.exe" set "PATH=%CARGO_HOME%\bin;%PATH%"
where cargo >nul 2>nul
if errorlevel 1 if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
where cargo >nul 2>nul
if errorlevel 1 (
  echo [错误] 未检测到 Rust 工具链，请先安装：https://rustup.rs/
  pause
  exit /b 1
)
if not exist "node_modules\@tauri-apps\cli" (
  echo [提示] 未找到 Tauri CLI，正在安装...
  call npm install --no-audit --no-fund
  if errorlevel 1 (
    echo [错误] 依赖安装失败，请检查网络后重试。
    pause
    exit /b 1
  )
)

powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\build-portable.ps1"
if errorlevel 1 (
  echo.
  echo [失败] 打包失败，请查看上方日志。
  pause
  exit /b 1
)

echo.
echo [完成] 免安装便携版：release\Silo-^<版本^>-win-x64\ 及同名 zip
pause
