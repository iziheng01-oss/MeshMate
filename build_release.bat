@echo off
chcp 65001 >nul
cd /d "%~dp0"
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
echo ========================================
echo   MeshLite 一键构建 Release (.exe + 安装包)
echo ========================================
call npm.cmd run tauri -- build
if %errorlevel% neq 0 (
    echo.
    echo [错误] 构建失败，请查看上方日志。
    pause
    exit /b %errorlevel%
)
echo.
echo [完成] 构建产物位于:
echo   绿色单文件: %~dp0src-tauri\target\release\mesh-lite.exe
echo   安装程序:   %~dp0src-tauri\target\release\bundle\nsis\MeshLite_4.1.0_x64-setup.exe
echo.
pause
