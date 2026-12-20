<div align="center">

# voice-tutor-rs

**Zemax OpticStudio 全双工光学设计语音助教 · Rust 原生重构版**

[![Release](https://img.shields.io/github/v/release/lezi1267/zemax-voice-tutor?label=Release&color=2572E8&style=flat-square)](https://github.com/lezi1267/zemax-voice-tutor/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-2021%20Edition-3DD68C?style=flat-square&logo=rust&logoColor=white)](Cargo.toml)
[![egui](https://img.shields.io/badge/UI-egui%200.31%20Frameless%20Dark-4EA8FF?style=flat-square)](src/ui/mod.rs)
[![ONNX](https://img.shields.io/badge/STT-SenseVoiceSmall%20INT8%20ONNX-F4BB4A?style=flat-square)](src/audio/stt.rs)

</div>

完全脱离 Python / PyTorch / Pipecat / Tkinter 运行时（原 [`../voice-tutor/`](../voice-tutor/) 完整保留），自动兼容既有 `.env`、`progress.json`、`data/`（知识库与镜头自动备份）及 [`../课程/`](../课程/) 课件。

## 界面预览（v0.2.1 全新暗色光学工作台）

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/ui-workbench.png" alt="对话与 ZOS-API 工具流界面" width="100%" /><br />
      <sub>无边框 DWM 圆角窗 · 自绘光学矢量图标 · 7 柱实时声波 · 双栏对话与 ZOS-API 遥测卡</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/ui-lessons.png" alt="10 课可视化课程抽屉" width="100%" /><br />
      <sub>双列课程进度抽屉 · 已完成自动打勾 · 毫秒级 STT/首音延迟监控 · 一键复制回复</sub>
    </td>
  </tr>
</table>

> 想先看界面效果？无需任何 API Key 或麦克风，直接运行 `.\voice-tutor-rs.exe --preview-ui` 即可离线体验。

---

## 快速上手

### 方式一：直接下载预编译包（推荐，零环境依赖）

1. 前往 [Releases](https://github.com/lezi1267/zemax-voice-tutor/releases/latest) 下载 `voice-tutor-rs-v0.2.1-win64.zip` 并解压。
2. 下载本地离线语音模型（SenseVoiceSmall INT8 228 MB + Silero VAD 2.3 MB，走 `hf-mirror`）：
   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts\download_models.ps1
   ```
3. 复制 `.env.example` 为 `.env`，填入你的 API Key（例如智谱 `GLM_API_KEY`、限时免费的小米 `MIMO_API_KEY` 等）。
4. 双击 `start-rs.bat` 启动（右键运行 [`install_shortcut_rs.ps1`](./install_shortcut_rs.ps1) 可创建桌面快捷方式）。

### 方式二：从源码编译

```powershell
cd voice-tutor-rs
powershell -ExecutionPolicy Bypass -File scripts\download_models.ps1
copy .env.example .env
cargo build --release   # 自动联动编译 23.5 KB 的 C# ZOS-API 隔离桥接进程 zemax-bridge.exe
.\start-rs.bat
```

- **连接 Zemax 实时读改**：打开 OpticStudio，点击 **编程 → 交互扩展**，将 `.env` 中 `ZEMAX_ENABLED=1`；点击窗口右上角 `△ Zemax` 可一键重连并自动解锁主窗口。
- **日常操作**：直接开口或打字提问，按 `Esc` 立即打断播报（`<15 ms` 静音），把 PDF / DOCX / MD / TXT / 分析截图拖进窗口即可自动学习入库。

---

## 多源模型与语音引擎配置一览

完整参数与默认值见 [`.env.example`](./.env.example)：

| 环节 | 支持引擎 | 说明 |
| --- | --- | --- |
| **语音识别 (STT)** | `sensevoice`（默认） / `mimo` | 默认纯 Rust 本地 **SenseVoiceSmall INT8 ONNX**（免费离线、录音不出本机）+ 光学领域同音词与课号纠偏；亦支持小米 `mimo-v2.5-asr`（断网或余额不足自动回退本地） |
| **大语言模型 (LLM)** | `glm`（默认） / `mimo` / `workbuddy` | 默认智谱 `glm-4.5-air`（免费档可用），支持小米 `mimo-v2.6-flash`；`ZEMAX_ENABLED=0` 时自动裁剪 13 个 ZOS-API 工具定义，每轮省 ~2200 tokens |
| **语音合成 (TTS)** | `mimo` / `minimax` / `edge` / `local` | 支持限时免费的小米 **`mimo-v2.5-tts`**（24kHz 流式 PCM16 + 风格控制）、MiniMax `t2a_v2`、Edge WebSocket，以及免 Key 的 **Windows WinRT 本地语音**自动兜底 |
| **屏幕读图与 OCR** | WinRT `zh-Hans-CN` + `glm-4.6v-flash` | 文字读屏走原生 WinRT OCR（~390 ms）；点列图/MTF 等图形几何走智谱免费视觉模型 |

---

## 架构升级与工程亮点

- **极致轻量与进程隔离**：主程序为单文件原生 Rust（~19 MB）；ZOS-API 通过 23.5 KB 独立编译的 .NET Framework 4.x 隔离桥接进程（`zemax-bridge.exe`）经 NDJSON-RPC 通信，Zemax 弹窗卡死时支持硬超时与自动重启桥接，绝不拖死主语音助手。
- **全链路本地 ONNX + 光学领域纠偏**：
  - 原生 WASAPI (`cpal`) + 无锁环形缓冲 (`ringbuf`) + 原子代际号 `<15 ms` 瞬间打断。
  - **Silero VAD v5 ONNX** + **播放感知智能防回声（Echo Guard）**：外放时根据扬声器实时 RMS 动态抬高打断阈值，有效缓解外放自打断，界面一键开关。
  - **纯 Rust SenseVoiceSmall INT8 ONNX**：内置纯 Rust 80 维 Kaldi Fbank + LFR(7,6) + CMVN + CTC 贪心解码，叠加零延迟**光学同音词与课号纠偏**（自动修正 `Zemax`、`近轴光学`、`磨镜者`、`彗差`、`像散`、`光阑`、`阿贝数`、`Quick Focus` 等高频误识）。
- **低首音延迟与智能上下文管理**：
  - 首子句快吐 + 后续整句分块（`TTS_AGGREGATION=clause`）+ **双槽前瞻预取 TTS**（播第 N 句的同时并发流式合成第 N+1 句，消除句间停顿）。
  - 自动折叠早期冗长的 LDE/分析工具输出，防止长课对话 TTFT 膨胀。
- **纯 Rust 原生 Windows 能力**：
  - Win32 驯窗解锁（`CreateToolhelp32Snapshot` + `EnumWindows` + `EnableWindow`）、COM `IUIAutomation` 控件定位、Per-Monitor-V2 DPI 感知 GDI 多屏截屏、WinRT 中文 OCR、60fps 双缓冲透明穿透式**小幽灵桌面指引叠加层**（彻底告别 Tkinter 跨线程崩溃）。
- **Optical Bench Obsidian 现代桌面工作台**：
  - 无边框原生 Windows 11 DWM 圆角窗 + 8 方向自由缩放 + 自定义矢量光学透镜任务栏图标。
  - 全自绘几何矢量图标（零 Emoji 乱码/缺字）、7 柱阻尼声波可视化、双列带进度条课程抽屉、初次开场快捷指令卡、一键复制助教回复、实时延迟遥测条、光学取景框风格拖放学习遮罩。

---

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

---

## 常用命令与基准测试

```powershell
# 全链路离线自检（配置 / Silero VAD / SenseVoice / 课件 / 知识库 / WinRT OCR / 桥接）
.\voice-tutor-rs.exe --self-check

# 离线界面预览（不连麦、不调云端 API，可选参数 empty / lessons / --shot out.png）
.\voice-tutor-rs.exe --preview-ui

# 单项基准测试
.\voice-tutor-rs.exe --bench-stt path\to\sample.wav
.\voice-tutor-rs.exe --bench-kb "为什么双胶合透镜能消色差"
.\voice-tutor-rs.exe --bench-ocr

# 单元测试与 Release 编译
cargo test
cargo build --release
```
