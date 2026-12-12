@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\cases.ps1" %*
exit /b %ERRORLEVEL%
