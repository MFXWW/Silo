@echo off
chcp 65001 >nul
cd /d "%~dp0"
where node >nul 2>nul
if errorlevel 1 (
  echo 未找到 Node.js，请先安装 Node.js 18+ 或运行 install-dependencies.bat。
  pause
  exit /b 1
)
node "%~dp0tools\silo-config.js" %*
echo.
pause
