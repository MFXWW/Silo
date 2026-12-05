@echo off
chcp 65001 >nul
cd /d "%~dp0"

echo ============================================
echo   Silo 开发环境检查
echo ============================================
echo.

where cargo >nul 2>nul
if errorlevel 1 if defined CARGO_HOME if exist "%CARGO_HOME%\bin\cargo.exe" set "PATH=%CARGO_HOME%\bin;%PATH%"
where cargo >nul 2>nul
if errorlevel 1 if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
where cargo >nul 2>nul
if errorlevel 1 (
  echo [错误] 未检测到 Rust 工具链。
  echo        请先安装：https://rustup.rs/  ^(选择 x86_64-pc-windows-msvc^)
  pause
  exit /b 1
)

call cargo --version
call rustc --version
echo.
echo 正在安装/校验 Tauri CLI...
call npm install --no-audit --no-fund
if errorlevel 1 (
  echo [错误] npm install 失败，请检查网络后重试。
  pause
  exit /b 1
)

echo.
echo 依赖就绪：
echo   npm run dev          启动开发版
echo   npm run build        打包便携版
echo   configure-silo.bat   终端修改设置
pause
