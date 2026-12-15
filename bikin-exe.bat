@echo off
rem Builds Mota and installs it as Mota.exe with a Desktop and Start menu shortcut.
rem Double-click this file again after pulling new code to update the app.
setlocal
cd /d "%~dp0"

echo Building Mota. The first build takes several minutes.
cargo build --release -p am-studio
if errorlevel 1 goto failed

set "APP=%LOCALAPPDATA%\Programs\Mota"
if not exist "%APP%" mkdir "%APP%"
copy /y "target\release\am-studio.exe" "%APP%\Mota.exe" >nul
if errorlevel 1 (
  echo Close Mota first, then run this again.
  goto failed
)

powershell -NoProfile -ExecutionPolicy Bypass -Command "$w = New-Object -ComObject WScript.Shell; foreach ($d in 'Desktop','Programs') { $s = $w.CreateShortcut((Join-Path ([Environment]::GetFolderPath($d)) 'Mota.lnk')); $s.TargetPath = $env:APP + '\Mota.exe'; $s.WorkingDirectory = $env:APP; $s.Save() }"

if not exist "%APP%\ffmpeg.exe" where ffmpeg >nul 2>nul || echo NOTE: no ffmpeg next to Mota.exe or on PATH, so video layers and export will not work.

echo.
echo Done. Open Mota from the Desktop shortcut.
pause
exit /b 0

:failed
echo.
echo Build did not finish.
pause
exit /b 1
