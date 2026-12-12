@echo off
cd /d "%~dp0"
python -m unittest -v
exit /b %ERRORLEVEL%
