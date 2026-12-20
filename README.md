<div align="center">

# 光学设计语音助教 · Zemax Voice Tutor

**会说话、能听懂、能直接读改你 Zemax 镜头的全双工桌面语音助教 · 内置 10 课光学设计实操课件**

*A real-time full-duplex AI voice tutor for Zemax OpticStudio (Rust Native & Python editions) with live ZOS-API tools, optical screen guidance, and a 10-lesson curriculum.*

[![Latest Release](https://img.shields.io/github/v/release/lezi1267/zemax-voice-tutor?label=Release&color=2572E8&style=flat-square)](https://github.com/lezi1267/zemax-voice-tutor/releases/latest)
[![Rust Native](https://img.shields.io/badge/Rust-Native%2019MB-3DD68C?style=flat-square&logo=rust&logoColor=white)](voice-tutor-rs/)
[![Platform](https://img.shields.io/badge/Windows-10%20%2F%2011-0078D6?style=flat-square&logo=windows&logoColor=white)](https://github.com/lezi1267/zemax-voice-tutor/releases/latest)
[![OpticStudio](https://img.shields.io/badge/Zemax-ZOS--API%2022%20Tools-F4BB4A?style=flat-square)](voice-tutor-rs/bridge/ZemaxBridge.cs)
[![License](https://img.shields.io/badge/License-MIT-64748B?style=flat-square)](LICENSE)

[1 分钟快速上手](#-1-分钟快速上手推荐-rust-预编译版) · [界面与实录预览](#-界面与实录预览) · [核心能力](#-核心能力一览) · [Rust vs Python 实测](#-rust-原生版架构与实测性能) · [已知边界](#-已知边界与环境说明)

</div>

---

你对着麦克风开口，它本地听懂、结合你的当前镜头和课件思考、流式念出来，且随时可打断；带课时它能通过 ZOS-API 实时读取镜头参数、跑分析拿真实数值、必要时先备份再替你改镜头跑优化，还能在屏幕上派出小幽灵直接指给你点哪里。

- **双版本共存**：推荐全新的 **Rust 原生重构版 [`voice-tutor-rs/`](voice-tutor-rs/)**（免配 1.4 GB Python/PyTorch 环境、冷启动快 48.7×、现代暗色光学工作台界面），同时完整保留 **Python 原版 [`voice-tutor/`](voice-tutor/)** 供学习或回退。
- **隐私优先**：麦克风录音全程在本机通过 ONNX 模型转写，**录音不出本机**，只有转好的文字送往你自己的大模型接口。

---

## 界面与实录预览

<table>
  <tr>
    <td align="center" width="54%">
      <img src="demo.gif" alt="真实 OpticStudio 联动录屏" width="100%" /><br />
      <sub><b>真实 OpticStudio 联动实录（13s）</b>：实时回答并用屏幕指示指向“分析”菜单</sub>
    </td>
    <td align="center" width="46%">
      <img src="voice-tutor-rs/docs/ui-workbench.png" alt="Rust 原生光学工作台对话界面" width="100%" /><br />
      <sub><b>Rust 原生暗色光学工作台（v0.2.1）</b>：无边框圆角窗、自绘矢量图标、实时声波与 ZOS-API 工具卡片</sub>
    </td>
  </tr>
</table>

<details>
<summary>展开查看：Rust 版 10 课可视化课程目录抽屉截图</summary>
<p align="center">
  <img src="voice-tutor-rs/docs/ui-lessons.png" alt="Rust 版课程进度目录抽屉" width="460" />
</p>
</details>

---

## 1 分钟快速上手（推荐 Rust 预编译版）

无需安装 Python、PyTorch 或 Rust 工具链，直接下载预编译包即可体验：

1. **下载预编译包**：前往 [GitHub Releases](https://github.com/lezi1267/zemax-voice-tutor/releases/latest) 下载 `voice-tutor-rs-v0.2.1-win64.zip` 并解压（若从本仓库克隆，也可直接进入 [`voice-tutor-rs/`](voice-tutor-rs/) 目录）。
2. **一键下载本地离线语音模型**（SenseVoiceSmall INT8 228 MB + Silero VAD 2.3 MB，默认走 `hf-mirror` 镜像）：
   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts\download_models.ps1
   ```
3. **填写配置文件**：复制 `.env.example` 为 `.env`，按需填入 API Key：
   - **对话大模型（LLM）**：填智谱 `GLM_API_KEY`（[open.bigmodel.cn](https://open.bigmodel.cn/) 免费档即可），亦支持小米 MiMo 等后端。
   - **流式语音播报（TTS）**：支持限时免费的小米 `mimo-v2.5-tts`（填 `MIMO_API_KEY`）、MiniMax `t2a_v2`、Edge TTS，以及免 Key 的 Windows 本地离线语音自动兜底。
4. **双击启动**：运行 `start-rs.bat`（如需桌面快捷方式，右键运行 `install_shortcut_rs.ps1`）。

> **零门槛体验**：默认 `ZEMAX_ENABLED=0`（不依赖 OpticStudio），直接即可语音聊光学、跟学 10 课课件、拖入 PDF/截图建知识库、让它看屏幕。  
> **开启 Zemax 实时读改**（需你本人持有合法 OpticStudio 授权）：先打开 OpticStudio，点击 **编程 → 交互扩展**，把 `.env` 中 `ZEMAX_ENABLED` 改为 `1`，或在界面右上角点 **△ Zemax** 一键重连并自动解锁主窗口。

<details>
<summary>方式 B：从源码编译 Rust 版（需 Rust 1.80+ MSVC 工具链）</summary>

```powershell
cd voice-tutor-rs
powershell -ExecutionPolicy Bypass -File scripts\download_models.ps1
copy .env.example .env
cargo build --release
.\start-rs.bat
```
编译过程会通过 `build.rs` 自动构建 23.5 KB 的独立 C# ZOS-API 隔离桥接进程 `zemax-bridge.exe`。详见 [`voice-tutor-rs/README.md`](voice-tutor-rs/README.md)。
</details>

<details>
<summary>方式 C：运行 Python 原版（Windows + Python 3.13）</summary>

```cmd
cd voice-tutor
python -m venv .venv
.venv\Scripts\pip install -r requirements.txt -i https://pypi.tuna.tsinghua.edu.cn/simple
copy .env.example .env
.venv\Scripts\python bot.py
```

- 详细安装排错见 [`INSTALL.md`](INSTALL.md)，音色与原版说明见 [`voice-tutor/README.md`](voice-tutor/README.md)。
- 桌面快捷方式：`pwsh voice-tutor/install_shortcut.ps1`；试听音色：`voice-tutor\.venv\Scripts\python voice-tutor\make_samples.py`。
</details>

---

## 核心能力一览

| 模块 | 能帮你做什么 | 直接这样说 / 这样用 |
| --- | --- | --- |
| **全双工语音对话** | 本地低延迟转写 + 光学同音词纠偏 + 智能防回声 + `<15 ms` 随时打断 | 直接开口说话，或底部打字提问；按 `Esc` 立即静音打断 |
| **10 课系统带教** | 按课件循序渐进带实操、真数值验收、记录学习进度与断点续教、生成学习报告 | “开始第 1 课”“继续上次进度”“给我一份学习报告” |
| **Zemax 实时读数与分析** | 读取镜头数据表、点列图 RMS、有效焦距、五种像差/色差、场曲畸变、评价函数及任意分析 | “我填了什么”“RMS 和焦距多少”“什么像差最狠”“跑一下波前/MTF” |
| **安全动手改镜头与优化** | 改曲率半径/厚度/玻璃/波长、设变量、局部优化、扫参数；**每次动手前自动备份** | “帮我把第 2 面半径改成 63.7”“设为变量跑优化”“改坏了，恢复原样” |
| **屏幕视觉与小幽灵指路** | 60fps 透明穿透小幽灵在屏幕指点菜单；WinRT 中文 OCR 读字 + 视觉模型看分析图形状 | “点列图是什么形状”“MTF 曲线怎么往下掉”“这个弹窗写的什么” |
| **拖文件入库学习** | 拖拽 PDF / DOCX / MD / TXT / 截图进窗口，词袋 + 语义向量双路检索，不瞎编 | 把教材/讲义拖进窗口后问：“那份资料里关于双胶合怎么说？” |

---

## Rust 原生版架构与实测性能

```mermaid
flowchart LR
    Mic["🎙 WASAPI 麦克风"] --> VAD["Silero VAD v5\n+ 智能防回声"]
    VAD --> STT["SenseVoiceSmall INT8\n+ 光学同音词纠偏"]
    STT --> LLM["LLM 对话与工具调度\n(GLM / MiMo)"]
    LLM <--> Bridge["zemax-bridge.exe (23.5 KB)\n隔离 NDJSON-RPC · ZOS-API"]
    LLM <--> KB["本地知识库 + 10 课课件\n+ Win32 截屏 / WinRT OCR"]
    LLM --> TTS["双槽预取流式 TTS\n(MiMo / MiniMax / Edge / 本地)"]
    TTS --> Spk["🔊 WASAPI 扬声器\n(<15ms 原子打断)"]
```

在同台 Windows 笔记本 CPU 上使用相同 5.59s 中文音频、相同知识库与 2560×1080 全屏实测对比：

| 评测项 | Python 原版 (`voice-tutor`) | Rust 原生版 (`voice-tutor-rs`) | 实测提升 |
| --- | --- | --- | --- |
| SenseVoice 冷加载 | `68,265 ms` (含 PyTorch/FunASR) | **`1,400 ms`** | **快 48.7×** |
| SenseVoice 推理耗时 (5.59s 音频) | `573 ms` 首轮 / `364 ms` 热态 | **`104 ms` ~ `127 ms`** | **快 2.9× ~ 5.5×** |
| 知识库冷启动 + 首次查询 | `2,410 ms` | **`134 ms`** | **快 18.0×** |
| 2560×1080 全屏截图 | `696 ms` (PIL) | **`46 ms`** (Win32 GDI) | **快 15.3×** |
| 2560×1080 全屏中文 OCR | `3,408 ~ 4,135 ms` | **`390 ms`** (WinRT OCR) | **快 8.7× ~ 10.6×** |
| 运行时体积 | `.venv` 1.4 GB + 936 MB 模型 | **19 MB** 主程序 + 228 MB INT8 | **体量降 ~90%** |

> 更多 Rust 架构细节（进程隔离防 Zemax 卡死、多源 STT/TTS 自动兜底、光学纠偏与全部基准命令）请参阅 [`voice-tutor-rs/README.md`](voice-tutor-rs/README.md)。

---

## 目录结构

| 路径 | 说明 |
| --- | --- |
| [`voice-tutor-rs/`](voice-tutor-rs/) | **Rust 原生重构版（推荐）**：单文件主程序 + 23.5 KB C# ZOS-API 隔离桥接 + 现代暗色 `egui` 界面 + 多源流式 TTS |
| [`voice-tutor/`](voice-tutor/) | **Python 原版**：语音管线、视觉看图（`vision.py`）、混合检索知识库（`knowledge.py`）与 22 个工具 |
| [`课程/`](课程/) | [`学习路线.md`](课程/学习路线.md) 与第 1 课～第 10 课完整光学设计实操课件（单透镜 → 双胶合 → 库克三片式 → 公差 → ZOS-API） |
| [`zemax/`](zemax/) | 原版 Python 的 ZOS-API 封装、屏幕指引与窗口解锁模块 |
| [`INSTALL.md`](INSTALL.md) | 详细安装指南、首次模型下载说明与 OpticStudio 前置检查 |
| [`archive/`](archive/) | 历史一次性验证脚本存档（不参与运行） |

---

## 快速自检

```powershell
# Rust 版全链路离线自检（不消耗云端额度、不修改学习进度）
cd voice-tutor-rs
.\voice-tutor-rs.exe --self-check
.\voice-tutor-rs.exe --preview-ui   # 离线预览新版光学暗色窗口

# Python 版自检
cd voice-tutor
.venv\Scripts\python selftest.py
```

---

## 已知边界与环境说明

- **运行环境**：Windows 10 / 11；Zemax OpticStudio 2023 R1 实测可用（Python 版走 [ZOSPy](https://github.com/MREYE-LUMC/ZOSPy)，Rust 版走独立 .NET Framework 4.x `zemax-bridge.exe` 直连本机 `ZOSAPI.dll`）。
- **声学外放**：Rust 版内置播放感知**智能防回声（Echo Guard）**可大幅缓解外放自打断，但戴耳机仍能获得最佳全双工随时打断体验。
- **读数 vs 看图**：精确光学数值优先走 ZOS-API 读取；点列图形状、MTF 曲线趋势等走截屏视觉模型（`glm-4.6v-flash` 免费档），文字弹窗走本地 WinRT OCR。
- **拖入资料检索**：采用词袋 + 语义向量两路合分，无命中时会如实告知“资料里未提到”而不硬编；扫描版 PDF 可将关键页截图直接拖进窗口由视觉模型读取。
- **交互扩展单连接限制**：OpticStudio 交互扩展同一时刻仅允许一个客户端连接，启动助教后请勿同时挂载第二个 ZOS-API 客户端。
- **自动备份与优化约束**：任何修改镜头操作前均自动保存备份至 `voice-tutor\data\backups\`，随时说“恢复原样”可撤回；无焦距（EFFL）约束时局部优化可能引起焦距漂移，助教会主动提醒。
- **密钥安全**：本仓库不包含任何 API Key，所有密钥均保存在本地被 `.gitignore` 忽略的 `.env` 中。

## License

MIT — 详见 [LICENSE](LICENSE)。  
Zemax / OpticStudio 是 Ansys 的注册商标，本项目为独立开源学习工具，与 Ansys 无官方关联；使用 ZOS-API 功能需您自行持有合法的 OpticStudio 授权。
