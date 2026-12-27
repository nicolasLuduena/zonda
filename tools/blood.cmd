@echo off
setlocal
set "SCRIPT=%~dp0blood.py"
python --version >nul 2>nul
if %errorlevel%==0 goto :run_python
py -3 --version >nul 2>nul
if %errorlevel%==0 goto :run_py
python3 --version >nul 2>nul
if %errorlevel%==0 goto :run_python3
echo blood.cmd: Python 3 is required to run %SCRIPT% >&2
exit /b 1

:run_python
python "%SCRIPT%" %*
exit /b %errorlevel%

:run_py
py -3 "%SCRIPT%" %*
exit /b %errorlevel%

:run_python3
python3 "%SCRIPT%" %*
exit /b %errorlevel%
