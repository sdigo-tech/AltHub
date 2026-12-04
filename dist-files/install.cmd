@echo off
chcp 65001 >nul
cd /d "%~dp0"
echo Alt Hub をインストールします。
echo 公式の G HUB が動いていると、Alt Hub は機器に書き込みません。先に G HUB を終了してください。
echo.
ahub.exe install
echo.
pause
