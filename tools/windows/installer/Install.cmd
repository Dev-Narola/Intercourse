@echo off
rem Installs Intercourse for this Windows user (see install.ps1).
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*
if errorlevel 1 (
    echo.
    echo Intercourse wasn't installed.
    pause
    exit /b 1
)
timeout /t 5 >nul
