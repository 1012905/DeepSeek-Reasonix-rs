@echo off
REM anti-doubao-sandbox build: configure + compile + collect into dist\
SETLOCAL
CD /d "%~dp0"

where cmake >nul 2>nul
IF ERRORLEVEL 1 (
  ECHO CMake not found in PATH
  EXIT /b 1
)
where gcc >nul 2>nul
IF ERRORLEVEL 1 (
  ECHO MinGW gcc not found in PATH
  EXIT /b 1
)

IF NOT EXIST build MKDIR build
cmake -S . -B build -G "MinGW Makefiles" -DCMAKE_BUILD_TYPE=Release
IF ERRORLEVEL 1 GOTO fail

cmake --build build -j %NUMBER_OF_PROCESSORS%
IF ERRORLEVEL 1 GOTO fail

IF NOT EXIST dist MKDIR dist
COPY /y build\doubao-injector.exe dist\ >nul
IF ERRORLEVEL 1 GOTO fail
COPY /y build\anti-doubao-sandbox.dll dist\ >nul
IF ERRORLEVEL 1 GOTO fail

ECHO.
ECHO BUILD OK
DIR /b dist
EXIT /b 0

:fail
ECHO.
ECHO BUILD FAILED
EXIT /b 1
