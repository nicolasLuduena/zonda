@echo off
setlocal
set "SCRIPT=%~dp0blood.py"
python --version >nul 2>nul
if %errorlevel%==0 (
    python "%SCRIPT%" %*
    exit /b %errorlevel%
)
py -3 --version >nul 2>nul
if %errorlevel%==0 (
    py -3 "%SCRIPT%" %*
    exit /b %errorlevel%
)
python3 --version >nul 2>nul
if %errorlevel%==0 (
    python3 "%SCRIPT%" %*
    exit /b %errorlevel%
)
echo blood.cmd: Python 3 is required to run %SCRIPT% >&2
exit /b 1
