@echo off
setlocal
if "%~1"=="" (
  powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0setup-mcp.ps1" -RegisterUser
) else (
  powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0setup-mcp.ps1" %*
)
set "rc=%errorlevel%"
if "%~1"=="" pause
exit /b %rc%
