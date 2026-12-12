@echo off
if not exist "%~dp0switch-model.exe" (
  echo 找不到 switch-model.exe，请放回本目录后重试
  pause
  exit /b 1
)
start "" "%~dp0switch-model.exe"
