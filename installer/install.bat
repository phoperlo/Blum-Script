@echo off
setlocal
if exist "%~dp0BlumScriptSetup.exe" (
  start "" "%~dp0BlumScriptSetup.exe" %*
  endlocal & exit /b 0
)
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*
set "RC=%ERRORLEVEL%"
if not "%RC%"=="0" (
  echo.
  echo Installation failed with code %RC%.
)
echo.
pause
endlocal & exit /b %RC%
