@echo off
setlocal
cd /d "%~dp0"
if exist "jimat-studio.exe" (
    start "" "%~dp0jimat-studio.exe"
) else (
    echo [ERROR] jimat-studio.exe belum ditemukan di %~dp0
    pause
)
