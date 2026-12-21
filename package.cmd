@echo off
rem Builds the release app and collects what ships with it into dist\FramePulse.
cd /d "%~dp0"
cargo test || exit /b 1
cargo build --release || exit /b 1
if exist dist\FramePulse rmdir /s /q dist\FramePulse
mkdir dist\FramePulse\tools dist\FramePulse\licenses || exit /b 1
copy target\release\framepulse-rs.exe dist\FramePulse\FramePulse.exe || exit /b 1
copy tools\PresentMon-2.6.1-x64.exe dist\FramePulse\tools\ || exit /b 1
copy licenses\*.txt dist\FramePulse\licenses\ || exit /b 1
copy LICENSE dist\FramePulse\LICENSE.txt || exit /b 1
"%LOCALAPPDATA%\Programs\Inno Setup 6\ISCC.exe" /Qp installer\framepulse.iss || exit /b 1
