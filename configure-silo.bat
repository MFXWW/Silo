@echo off
chcp 65001 >nul
cd /d "%~dp0"

set "SILO_EXE=%~dp0Silo.exe"
if not exist "%SILO_EXE%" set "SILO_EXE=%~dp0silo.exe"
if not exist "%SILO_EXE%" set "SILO_EXE=%~dp0src-tauri\target\release\silo.exe"
if not exist "%SILO_EXE%" (
  echo 未找到 Silo.exe，请先运行 build.bat 打包。
  pause
  exit /b 1
)

"%SILO_EXE%" --config %*
set "CODE=%ERRORLEVEL%"
if "%~1"=="" pause
exit /b %CODE%
