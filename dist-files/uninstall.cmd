@echo off
chcp 65001 >nul
cd /d "%~dp0"
echo Alt Hub をアンインストールします（設定とバックアップは残ります）。
echo.
ahub.exe uninstall
echo.
pause
