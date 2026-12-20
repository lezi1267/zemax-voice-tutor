# 创建桌面快捷方式「光学设计助教 (Rust版)」
# 用法: 右键本文件 → 使用 PowerShell 运行
$desktop = [Environment]::GetFolderPath('Desktop')
$exe = Join-Path $PSScriptRoot 'voice-tutor-rs.exe'
$target = if (Test-Path $exe) { $exe } else { Join-Path $PSScriptRoot 'start-rs.bat' }

$sh = (New-Object -ComObject WScript.Shell).CreateShortcut("$desktop\光学设计助教(Rust版).lnk")
$sh.TargetPath = $target
$sh.WorkingDirectory = $PSScriptRoot
$sh.WindowStyle = 7
$sh.Description = 'Zemax OpticStudio 全双工语音助教 (Rust 高性能版)'
$sh.Save()
Write-Host "已创建桌面快捷方式: $desktop\光学设计助教(Rust版).lnk -> $target"
