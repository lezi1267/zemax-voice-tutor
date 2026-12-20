@echo off
chcp 65001 >nul
cd /d "%~dp0"
if exist "voice-tutor-rs.exe" (
    start "" "voice-tutor-rs.exe"
    exit /b 0
)
if defined CARGO_TARGET_DIR if exist "%CARGO_TARGET_DIR%\release\voice-tutor-rs.exe" (
    start "" "%CARGO_TARGET_DIR%\release\voice-tutor-rs.exe"
    exit /b 0
)
if exist "target\release\voice-tutor-rs.exe" (
    start "" "target\release\voice-tutor-rs.exe"
    exit /b 0
)
echo [voice-tutor-rs] 未找到已编译的可执行文件, 正在编译 Release 版本...
cargo build --release
if errorlevel 1 (
    pause
    exit /b 1
)
if defined CARGO_TARGET_DIR if exist "%CARGO_TARGET_DIR%\release\voice-tutor-rs.exe" (
    copy /Y "%CARGO_TARGET_DIR%\release\voice-tutor-rs.exe" "voice-tutor-rs.exe" >nul
) else if exist "target\release\voice-tutor-rs.exe" (
    copy /Y "target\release\voice-tutor-rs.exe" "voice-tutor-rs.exe" >nul
)
start "" "voice-tutor-rs.exe"
