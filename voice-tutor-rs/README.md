# voice-tutor-rs

Zemax OpticStudio 全双工光学设计语音助教 —— **Rust 原生重构升级版**。

完全脱离 Python / PyTorch / Pipecat / Tkinter 运行时（原 `../voice-tutor/` 完整保留作为安全回退），自动兼容现有 `.env`、`progress.json`、`data/`（知识库与镜头备份）及 `../课程/` 课件。

## 快速上手

```powershell
cd voice-tutor-rs

# 1. 下载本地 ONNX 模型（SenseVoiceSmall INT8 228 MB + Silero VAD 2.3 MB，走 hf-mirror）
powershell -ExecutionPolicy Bypass -File scripts\download_models.ps1

# 2. 复制配置模板并填入所需 API Key（例如 GLM_API_KEY、限时免费的 MIMO_API_KEY 等）
copy .env.example .env

# 3. 编译并启动（自动同时编译 23.5 KB 的 C# ZOS-API 隔离桥接进程 zemax-bridge.exe）
cargo build --release
.\start-rs.bat
```

- 如需桌面快捷方式：右键运行 [`install_shortcut_rs.ps1`](./install_shortcut_rs.ps1)。
- 如需读写/修改 Zemax 镜头：打开 OpticStudio 并点击 **编程 → 交互扩展**，将 `.env` 中 `ZEMAX_ENABLED=1`；界面右上角点击 `⚡ 连 Zemax` 可一键重连并自动解锁主窗口。
- 直接说话或打字提问，按 `Esc` 立即打断播报（`<15 ms` 静音）；拖拽 PDF / DOCX / MD / TXT / 截图到窗口即可自动学习入库。

## 架构升级与改进亮点

- **零 Python 依赖的轻量化架构**：主程序为单文件原生 Rust（~19 MB）；ZOS-API 通过 23.5 KB 独立编译的 .NET Framework 4.x 隔离桥接进程（`zemax-bridge.exe`）经 NDJSON-RPC 通信，Zemax 卡死可硬超时并自动重启桥接进程，绝不拖死主语音助手。
- **全链路本地 ONNX 加速 + 光学领域纠偏**：
  - 原生 WASAPI (`cpal`) 采集/播放 + 无锁环形缓冲 (`ringbuf`) + 原子代际号 `<15 ms` 瞬间打断。
  - **Silero VAD v5 ONNX** + **播放感知智能防回声（Echo Guard）**：外放时根据扬声器实时 RMS 动态抬高打断阈值，有效缓解外放自打断问题，且 UI 一键开关。
  - **纯 Rust SenseVoiceSmall INT8 ONNX**：内置纯 Rust 80 维 Kaldi Fbank + LFR(7,6) + CMVN + CTC 贪心解码，叠加零延迟**光学领域同音词与课号纠偏**（自动纠正 `Zemax`、`近轴光学`、`磨镜者`、`彗差`、`像散`、`光阑`、`阿贝数`、`Quick Focus` 等高频误识）。
- **更低首音延迟的流式对话与预取 TTS**：
  - **首子句快吐 + 后续整句分块**（`TTS_AGGREGATION=clause` 默认，亦兼容 `sentence` / `token`）。
  - **两槽前瞻预取 TTS 管线**：播放第 N 句的同时并发流式合成第 N+1 句，消除句间停顿；支持 **小米 MiMo `mimo-v2.5-tts`（限时免费，流式 24kHz PCM16 + 自然语言风格控制）**、**MiniMax `t2a_v2` 流式 PCM**、**Edge WebSocket**，并内置 **Windows WinRT 本地语音**离线自动兜底。
  - **多源 STT 与 LLM 支持**：语音转文字支持本地 **SenseVoiceSmall INT8 ONNX**（免费离线）及 **小米 `mimo-v2.5-asr`**（断网/余额不足自动回退本地）；LLM 支持 **智谱 GLM** / **小米 MiMo (`mimo-v2.6-flash`)** / **WorkBuddy**，完整配置见 [`.env.example`](./.env.example)。
  - **智能上下文折叠 + 动态工具裁剪**：自动折叠早期冗长的 LDE/分析工具输出防止长课 TTFT 膨胀；`ZEMAX_ENABLED=0` 时自动省略 13 个 ZOS-API 工具 schema，纯聊天省 ~2200 tokens。
- **纯 Rust 原生 Windows 能力**：
  - Win32 驯窗与解锁（`CreateToolhelp32Snapshot` + `EnumWindows` + `EnableWindow`，无 `tasklist` 子进程）。
  - COM `IUIAutomation` 控件定位与交互扩展自动重连（替代 `pywinauto`）。
  - Per-Monitor-V2 DPI 感知多屏 GDI 截屏 + 原生 Windows WinRT 中文 OCR (`zh-Hans-CN`)。
  - 60fps 双缓冲分层透明穿透式**小幽灵桌面指引叠加层**（替代 Tkinter，彻底告别 `Tcl_AsyncDelete` 跨线程崩溃）。
- **现代 `egui` 浮动桌面工作台**：实时麦克风电平/VAD 指示条、毫秒级延迟遥测条（STT / 首字 / 首音）、课程快速抽屉（带已完成 ✓ 标记）、置顶/静音/防回声/重连 Zemax 一键切换、原生文件拖放学习。

## Python vs Rust 同机同输入实测对比

在 Windows 笔记本 CPU 上使用相同 5.59s 中文音频、相同知识库与 2560×1080 全屏实测：

| 评测项 | 原 Python (`voice-tutor`) | 新 Rust (`voice-tutor-rs`) | 实测提升 |
| --- | --- | --- | --- |
| SenseVoice 转写一致性 | 基准文本 | **100% 逐字等价**（+光学纠偏） | **精度持平且光学术语更稳** |
| SenseVoice 冷加载 | `68,265 ms` (含 torch/funasr) | **`1,400 ms`** | **快 48.7×** |
| SenseVoice 推理耗时 (5.59s WAV) | `573.1 ms` 首轮 / `364.3 ms` 热态 | **`103.5 ms`** 首轮 / **`126.8 ms`** 热态 | **快 2.9× ~ 5.5×** |
| 知识库冷启动 + 首次查询 | `2,409.6 ms` | **`133.5 ms`** | **快 18.0×** |
| 知识库热查询 | `1.73 ms` (每次重读 JSON) | **`1.12 ms`** (内存缓存) | **快 1.5×** |
| 2560×1080 全屏截图 | `695.6 ms` (PIL) | **`45.6 ms`** (Win32 GDI) | **快 15.3×** |
| 2560×1080 全屏中文 OCR | `4,135 ms` 冷 / `3,408 ms` 热 | **`390.4 ms`** (WinRT OCR) | **快 8.7× ~ 10.6×** |
| 运行时体积 | `.venv` 1.4 GB + 936 MB FP32 | **19 MB** + 23.5 KB 桥接 + 228 MB INT8 | **免 Python，体量降 ~90%** |

## 常用命令行与自检

```powershell
# 全链路离线自检（配置/Silero VAD/SenseVoice/课件/知识库/WinRT OCR/桥接）
.\voice-tutor-rs.exe --self-check

# 单项基准测试
.\voice-tutor-rs.exe --bench-stt path\to\sample.wav
.\voice-tutor-rs.exe --bench-kb "为什么双胶合透镜能消色差"
.\voice-tutor-rs.exe --bench-ocr

# 单元测试与 Release 编译
cargo test
cargo build --release
```
