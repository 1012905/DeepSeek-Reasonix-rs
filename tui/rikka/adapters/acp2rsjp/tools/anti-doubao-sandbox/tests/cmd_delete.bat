@echo off
ping -n 6 127.0.0.1 >nul
del /f /q "%~1"
exit /b %errorlevel%
