@echo off
setlocal
set "D=%~dp0"
.\t\wt.exe -d . cmd /k ""%D%agent-tui.exe" --adapter "%D%reasonix-adapter.exe" -- --host-bin "%D%reasonix-studio-host.exe""
if errorlevel 1 pause
