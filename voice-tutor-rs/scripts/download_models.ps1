# 一键下载 voice-tutor-rs 所需的本地 ONNX 模型（默认使用国内 hf-mirror 镜像）
# 用法: powershell -ExecutionPolicy Bypass -File scripts\download_models.ps1 [-CacheDir "<模型目录>"]
param(
    [string]$CacheDir = $(
        if ($env:SENSEVOICE_CACHE_DIR) { $env:SENSEVOICE_CACHE_DIR }
        else { Join-Path (Split-Path -Parent $PSScriptRoot) "models" }
    ),
    [string]$HfEndpoint = $(if ($env:HF_ENDPOINT) { $env:HF_ENDPOINT } else { "https://hf-mirror.com" })
)

$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force -Path $CacheDir | Out-Null

$svBase = "$HfEndpoint/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17/resolve/main"
$vadUrl = "$HfEndpoint/onnx-community/silero-vad/resolve/main/onnx/model.onnx"

Write-Host "[1/3] 下载 SenseVoiceSmall INT8 ONNX (228 MB) 与词表..." -ForegroundColor Cyan
if (-not (Test-Path "$CacheDir\tokens.txt")) {
    curl.exe -sSL --retry 3 "$svBase/tokens.txt" -o "$CacheDir\tokens.txt"
}
if (-not (Test-Path "$CacheDir\model.int8.onnx") -or ((Get-Item "$CacheDir\model.int8.onnx").Length -lt 100000000)) {
    curl.exe -SL --retry 3 "$svBase/model.int8.onnx" -o "$CacheDir\model.int8.onnx"
}

Write-Host "[2/3] 下载 Silero VAD v5 ONNX (2.3 MB)..." -ForegroundColor Cyan
if (-not (Test-Path "$CacheDir\silero_vad.onnx")) {
    curl.exe -SL --retry 3 "$vadUrl" -o "$CacheDir\silero_vad.onnx"
}

Write-Host "[3/3] 检查 onnxruntime.dll..." -ForegroundColor Cyan
if (-not (Test-Path "$CacheDir\onnxruntime.dll")) {
    Write-Host "提示: 未在 $CacheDir 找到 onnxruntime.dll，请从 GitHub microsoft/onnxruntime Releases (win-x64 >= 1.20) 下载并放入 $CacheDir\onnxruntime.dll。" -ForegroundColor Yellow
} else {
    Write-Host "onnxruntime.dll 已就绪。" -ForegroundColor Green
}

Get-ChildItem $CacheDir | Select-Object Name, Length | Format-Table -AutoSize
Write-Host "全部就绪！运行 cargo build --release 或 .\start-rs.bat 启动。" -ForegroundColor Green
