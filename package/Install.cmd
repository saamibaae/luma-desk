@echo off
setlocal
title Luma Desk setup
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -ExecutionPolicy RemoteSigned -File "%~dp0Setup.ps1" -Mode Install
set "LUMA_RESULT=%ERRORLEVEL%"
if not "%LUMA_RESULT%"=="0" (
    echo.
    echo Setup did not finish. Check the message above and extract the full package before retrying.
    pause
)
exit /b %LUMA_RESULT%
