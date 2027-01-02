@echo off
rem Windows-native entry mirroring the POSIX ./dev script.
setlocal
cd /d "%~dp0"
cargo run -q -p xtask -- %*
exit /b %ERRORLEVEL%
