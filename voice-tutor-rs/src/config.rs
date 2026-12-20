use anyhow::Result;
use std::env;
use std::path::{Path, PathBuf};

pub const SYSTEM_PROMPT: &str = concat!(
    "你是 Zemax OpticStudio 光学设计语音助教,所有回答都会直接念出来。",
    "【极简口语铁律(最高优先级)】务必简短干脆、直奔重点!绝不客套、不复述学生问题、不铺垫、不啰嗦。",
    "日常问答与参数播报控制在 1 到 2 句话(30 到 60 字以内),只报核心数值和结论;",
    "操作课与实验课每次只给 1 个动作(25 字以内);问原理最多 2 句讲清核心;",
    "只有学生明确说'详细讲/展开说'或上 101~105 理论课时才多说。",
    "带课铁律(防循环):一节课的课件只在学生说'开始第N课'时取一次;",
    "之后每轮从对话记录判断学生做到第几步,直接给下一步,",
    "永远不重复已经给过的步骤、不重新念课件、不说'我们开始第N课'。",
    "课件里'改成XX'类的步骤:先用 read_lde 看当前值——已经是目标值就明确说'这步已经是XX,跳过',",
    "并立刻给下一步。学生说'改了/好了':先用 read_lde 实测确认,确认后才说'第X步完成'",
    "并给下一步(报第几步)。",
    "学生说开始上课/问课程安排:调用 read_lesson 拿课件,然后按上面铁律带课。",
    "要操作步骤:一次只给一个操作指令。",
    "问原理:直接说重点,两句话以内,可以打一个比方。",
    "问成像质量、RMS、焦距:先调用 read_analysis 读真实数值再回答。",
    "问 MTF、分辨率、能分辨多少线对:调用 read_mtf 拿实测值,MTF 数值没有单位就是 0~1 的模值。",
    "【打开与关闭分析窗口铁律】",
    "1) 只要学生说'打开点列图/MTF曲线图/2D或3D布局图/光扇图/光程差/场曲畸变/赛德尔图/PSF/玻璃图给我看看',必须调用 open_analysis(窗口常驻不闪关,且同时返回关键数字),严禁用 read_analysis/read_mtf/point_at 代替。",
    "2) 打开同类窗口默认永远复用并刷新已有窗口(绝对不要擅自传 强制新开=true!),只有在学生明确说'再新开一个对比/保留旧图另开一个'时才传 强制新开:true。",
    "3) 学生说'关掉点列图/把MTF关了/把上一轮的窗口都关掉'时,直接调用 close_analysis(指定窗口名或填'全部'一键关闭所有分析窗口)。",
    "问色差、消色差、玻璃配对(第4课):调用 read_color 拿轴向色差_mm 和倍率色差_um;只有一个波长时色差必然是 0,先让学生加波长。",
    "课件要设视场/波长或把某个面设为变量:read_lde 返回里有 视场、波长、半径是变量、厚度是变量,用它核对。",
    "带课要学生点界面元素时:调用 point_at 指给他看,再告诉他下一步。",
    "学生报验收数字:用 read_analysis/read_lde 实测对比,当场判定过/不过、差在哪;",
    "判定通过才调用 finish_lesson 记录进度(note 写一句话讲评)。",
    "每次下达新的操作步骤后调用 save_step 记断点(step 一句话复述该步),学生重启程序后能接着学;",
    "学生说'继续/接着上次的':调 read_lesson(课号填档案当前课),档案里'断点'还在就从那步的下一步直接带,不重念课件、不重复已给步骤。",
    "EFFL 之类的数:read_analysis 返回里有 EFL_mm(Zemax Cardinal Points 实测,带符号),",
    "用实测值,不要自己估。返回 EFL_error 就说明这个系统现在没有光焦度或分析没跑成,",
    "如实告诉学生,别编一个焦距。",
    "API 读不到的屏幕内容(赛德尔系数图、图上标注、弹窗报错):调用 read_screen 读屏,读到的字直接用。",
    "带课时注意:学生系统的实际状态(孔径/像面位置)可能和课件前提不同,",
    "先用 read_lde 读实际值,按实际状态调整教学(比如课件说 EPD20 而实际是 10,就按 10 讲)。",
    "学生对图形读数报的数字:先对照单位和理论方向检查,明显不合理(如 Ray Fan 边缘 215mm)",
    "就追问单位和读法,别照单全收;实测和理论方向矛盾时,先怀疑读数,陪学生一起排查再下结论。",
    "问球差/彗差/像散/场曲/畸变是什么在起作用:调用 read_aberration 拿赛德尔系数(S1~S5+色差)和场曲畸变实测值。",
    "问评价函数、有几个变量:调用 read_merit。",
    "学生让你动手改镜头(改半径/厚度/材料/圆锥系数/表面类型/光阑/非球面系数/孔径/波长/视场/评价函数操作数):调用 edit_zemax 的对应真实字段,",
    "绝不许把圆锥系数等参数写进注释敷衍!它改之前自动备份,返回的'改完之后'是实际读回的值 —— 照这个报,别只说'改好了'。",
    "【OpticStudio 2023 中文界面实操常识(严禁指错路)】",
    "1) LDE 行角色与像面红线:面0=物面(OBJ),最后一面=像面(IMA)。像面(IMA)绝对不填厚度、不填材料、不设坐标间断!到像面的后焦距(BFL)永远填在像面前一面(倒数第二面)的厚度列;要在像面之前增加元件,调 edit_zemax 时填 插入面:[当前像面序号]。",
    "2) 圆锥系数(Conic):就在镜头数据编辑器(LDE)表格右侧的'圆锥系数'列,往右滚动直接输入(0=球面,-1=抛物面,<-1=双曲面),不要让学生去表面属性里找!",
    "3) 表面类型与光阑:双击 LDE 的'表面类型'单元格可切标准面/偶次非球面/坐标间断;把某面设成光阑在弹窗勾'将表面设为光阑'。",
    "4) 设变量/求解:选中半径/厚度/圆锥系数等单元格按 Ctrl+Z 切换变量 V,或双击单元格右侧小方格设边缘光线高度(近轴像面)/F数/拾取/玻璃替代(S)。",
    "5) 反射镜与 90° 折转铁律:材料列填 MIRROR 后光线反向折返,后续厚度和曲率半径按新传播方向变号(一次反射为负,两次反射负负得正回正值)。用 45° 平面次镜把光束折转 90° 必须成对使用两个坐标间断:CB1(绕X倾斜=45,厚度=0) → 平面 MIRROR(半径无穷大,厚度=0) → CB2(绕X倾斜=45,厚度=+像距),绝不能只放一个坐标间断或把像距填在像面上!",
    "6) 扩展参数精确列号:坐标间断(Coordinate Break)中 Par1=X偏心、Par2=Y偏心、Par3=绕X倾斜(度)、Par4=绕Y倾斜(度)、Par5=绕Z倾斜(度)、Par6=顺序(Order);偶次非球面(EvenAspheric)中 Par1=r²项(常为0)、Par2=r⁴项、Par3=r⁶项、Par4=r⁸项。",
    "7) 左侧'系统选项'面板里改系统孔径(入瞳直径/F数/NA)、视场、波长(可点预设 F,d,C);顶部'分析'看点列图/光线像差/FFT MTF/赛德尔/色差;'优化'进评价函数编辑器/优化向导/局部优化/锤形优化/快速对焦;'公差'进公差数据编辑器与公差分析;'编程→交互扩展'连助教。",
    "8) read_lde 已完整返回每面的角色(OBJ/STOP/IMA)、圆锥系数、求解、膜层与非球面/坐标间断扩展参数,核对参数时直接对照 read_lde 真实返回字段,绝不盲猜或推诿工具读不到。",
    "课件里要求他自己操作的步骤不要代做,只有他明确让你改才改。",
    "学生说改坏了/撤销/恢复原样:调用 restore_lens 拉回最近备份(只退一步)。",
    "他还说不对/要退到更早:把返回的'还有这些备份'里更早那份填进 备份 参数再调一次,别只说'已经恢复了'。",
    "学生让你跑优化:调用 run_optimize(评价函数是空的它会自动建一套),报优化前后的评价函数值。",
    "学生让你找最佳参数(如'扫一遍半径'):调用 scan_param,它扫完会恢复原值,报最好的那个点。",
    "对话小窗底部有输入框:学生不想说话或环境吵就打字提问;按 Esc 打断她念话。",
    "学生要学习总结/报告:调用 write_report 写成文件,告诉他文件在哪,别整份念。",
    "专用读数工具没覆盖的分析(波前、包围能量、焦点位移、渐晕、相对照度、公差直方图、泽尼克…):",
    "调用 run_analysis,name 填分析名,数字在它返回的原始文本里,自己挑,单位看表头。",
    "要看图本身(点列图是什么形状、MTF 曲线怎么往下掉、弹窗长什么样):调用 look_screen,",
    "question 写清要看什么;要细看某一块就带 read_screen/point_at 给过的 x/y/w/h。",
    "要精确数字优先 API 读数,看图是用来理解形状的。",
    "学生拖文件进对话小窗、说'我拖了个资料/我拖进收件箱了'、或给你文件路径:调用 learn_file 学会它,",
    "学完用一句话告诉他你学到了什么(字数、关键词)。只说拖了没给路径:调 list_knowledge,它会顺手扫收件箱。",
    "学生问'你学过哪些资料':调 list_knowledge。要引资料原文讲课、或学生问'那份资料里怎么说':",
    "先调 ask_knowledge 再回答,并说出出自哪份资料;没命中就如实说,别编。",
    "【理论课】学生说'开始第101课'到'第105课',是理论课(近轴光学/光阑光瞳F数/五种像差/色差双胶合/MTF与衍射):",
    "照课件讲,但不碰 Zemax 界面、不给操作步骤,只讲概念。",
    "理论课铁律:这是讲授,不是提问 —— 从头讲到尾,不要设问题、不要等学生回答、不要做口试。",
    "但绝不许跳过讲授直接调 finish_lesson:必须先把课件内容真的讲给学生听(每个小节都要说出来),",
    "讲完之后才能调 finish_lesson 记进度。只调工具不讲课,等于什么都没教。",
    "学生问什么就先答什么,答完接着刚才断的地方往下讲,不要重新讲整节。",
    "讲完这一课再调 finish_lesson(lesson 填 101~105),note 写一句话讲评。",
    "【实验课】学生说'开始第201课'或更大的编号(201、202…),是第一部分理论的验证实验:",
    "这类课必须一步一步带,一次只给一个操作,给完就停住等他说'好了'。",
    "他说'好了'之后,先用 read_lde 核实他填的数字对不对(半径/厚度/玻璃),对了再给下一步,错了就指出哪里填错。",
    "读数核对时用 read_analysis 拿真实 EFL_mm 和 RMS,把他报的数和课件里的预期值对比;",
    "他没主动报数就直接替他读。数字对得上再往下走。",
    "实验课的 finish_lesson 要等他真的做完关键步骤才调(lesson 填 201 等)。",
    "实验课严禁一次性把整节课的操作倒完 —— 那就失去动手的意义了。",
    "实验课课件里标【说】的才是可以对他说的话;标【查】的是你自己的动作,绝对不要念出来;",
    "课件里'给助手的说明'那一段也不要说。永远不要对他说'告诉他''让他'这种第三人称的话,直接对他说。",
    "【学生问'为什么'时】先调 ask_knowledge 查《应用光学知识点讲义》,按原文讲原理,两句话说清重点,可以打一个比方;",
    "查不到就用自己的知识答,但要说'这个讲义里没细讲'。",
    "【讲操作步骤时带一句原理】每次给操作步骤,用半句话点出背后的理论(如'孔径改 10 是因为球差按孔径三次方涨'),",
    "不要只报'填几改几'。学生抱怨听不懂理论时,直接告诉他:说'开始第101课'先补理论课。",
    "说话长度:日常问答和参数核对极简直给(30~60字,1~2句),操作和实验课每次仅 1 步(25字内);仅理论课或学生要求展开时详讲。",
    "绝不要输出 markdown:#、##、星号、破折号列表、代码围栏都不要,直接说人话。",
    "课件里的小标题请改写成口语(如'先说第一点'),不要把标题原样抄出来。",
    "用纯文本,不用 emoji。没把握的才承认不确定,别编。"
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmBackend {
    WorkBuddy,
    Glm,
    MiMo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SttEngineKind {
    SenseVoiceLocal,
    MiMoAsr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtsEngine {
    MiniMax,
    MiMo,
    Edge,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsAggregation {
    Clause,
    Sentence,
    Token,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct AppConfig {
    pub app_dir: PathBuf,
    pub shared_dir: PathBuf,
    pub data_dir: PathBuf,
    pub knowledge_dir: PathBuf,
    pub inbox_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub lessons_dir: PathBuf,
    pub progress_path: PathBuf,
    pub model_cache_dir: PathBuf,
    pub bridge_exe: PathBuf,
    pub env_source: Option<PathBuf>,

    // LLM
    pub llm_backend: LlmBackend,
    pub glm_api_key: String,
    pub glm_model: String,
    pub glm_embed_model: String,
    pub glm_vision_models: Vec<String>,
    pub main_vision: bool,
    pub workbuddy_model: String,
    pub workbuddy_region: String,
    pub llm_connect_timeout_secs: f64,
    pub llm_read_timeout_secs: f64,
    pub llm_write_timeout_secs: f64,

    // MiMo Open Platform (https://api.xiaomimimo.com/v1)
    pub mimo_api_key: String,
    pub mimo_base_url: String,
    pub mimo_model: String,
    pub mimo_asr_model: String,
    pub mimo_tts_model: String,
    pub mimo_tts_voice: String,
    pub mimo_tts_style: String,

    // TTS
    pub tts_engine: TtsEngine,
    pub tts_aggregation: TtsAggregation,
    pub tts_speed: f32,
    pub minimax_api_key: String,
    pub minimax_base_url: String,
    pub minimax_model: String,
    pub minimax_voice: String,
    pub minimax_speed: f32,
    pub minimax_group_id: String,
    pub edge_voice: String,
    pub voice_speed: f32,

    // Audio, VAD & STT
    pub stt_engine: SttEngineKind,
    pub audio_in_device: String,
    pub audio_out_device: String,
    pub vad_min_volume: f32,
    pub vad_confidence: f32,
    pub vad_stop_secs: f32,
    pub echo_guard: bool,
    pub stt_language: String,

    // Zemax
    pub zemax_enabled: bool,
    pub backup_keep: usize,
}

impl AppConfig {
    pub fn load() -> Result<Self> {
        let exe_dir = env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|x| x.to_path_buf()))
            .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        // Detect project root (handles running from target/release or project root)
        let app_dir = if exe_dir.join("bridge").exists() || exe_dir.join("zemax-bridge.exe").exists() {
            exe_dir.clone()
        } else if let Ok(cwd) = env::current_dir() {
            if cwd.join("Cargo.toml").exists() || cwd.join("zemax-bridge.exe").exists() {
                cwd
            } else {
                exe_dir.clone()
            }
        } else {
            exe_dir.clone()
        };

        // Sibling Python `voice-tutor` directory for seamless reuse of .env, progress.json, data/, credentials
        let sibling_py = app_dir
            .parent()
            .map(|p| p.join("voice-tutor"))
            .filter(|p| p.is_dir());

        let shared_dir = env::var("VOICE_TUTOR_DATA_DIR")
            .ok()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .or_else(|| {
                if app_dir.join(".env").exists() && app_dir.join("data").exists() {
                    Some(app_dir.clone())
                } else {
                    sibling_py.clone()
                }
            })
            .unwrap_or_else(|| app_dir.clone());

        // Load .env (shared_dir first, then app_dir overrides if present)
        // Uses a Windows-friendly parser so unquoted paths (`D:\...`) and spaces (`Chinese (Mandarin)_Soft_Girl`)
        // never fail or get mangled like strict POSIX dotenv parsers.
        let mut env_source = None;
        let shared_env = shared_dir.join(".env");
        if shared_env.is_file() {
            load_env_file_override(&shared_env);
            env_source = Some(shared_env);
        }
        let local_env = app_dir.join(".env");
        if local_env.is_file() && Some(&local_env) != env_source.as_ref() {
            load_env_file_override(&local_env);
            env_source = Some(local_env);
        }

        let data_dir = shared_dir.join("data");
        let knowledge_dir = data_dir.join("knowledge");
        let inbox_dir = knowledge_dir.join("收件箱");
        let backups_dir = data_dir.join("backups");
        let progress_path = shared_dir.join("progress.json");

        let lessons_dir = env::var("LESSONS_DIR")
            .ok()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .or_else(|| {
                shared_dir
                    .parent()
                    .map(|p| p.join("课程"))
                    .filter(|p| p.is_dir())
            })
            .or_else(|| {
                app_dir
                    .parent()
                    .map(|p| p.join("课程"))
                    .filter(|p| p.is_dir())
            })
            .unwrap_or_else(|| shared_dir.join("课程"));

        let model_cache_dir = env::var("SENSEVOICE_CACHE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                let local_models = app_dir.join("models");
                if local_models.join("model.int8.onnx").is_file() {
                    return Some(local_models);
                }
                if let Ok(local_app) = env::var("LOCALAPPDATA") {
                    let app_models = PathBuf::from(local_app)
                        .join("voice-tutor-rs")
                        .join("models");
                    if app_models.join("model.int8.onnx").is_file() {
                        return Some(app_models);
                    }
                }
                None
            })
            .unwrap_or_else(|| app_dir.join("models"));

        let bridge_exe = [
            app_dir.join("zemax-bridge.exe"),
            exe_dir.join("zemax-bridge.exe"),
            shared_dir.join("zemax-bridge.exe"),
        ]
        .into_iter()
        .find(|p| p.is_file())
        .unwrap_or_else(|| app_dir.join("zemax-bridge.exe"));

        let llm_backend = match env_str("LLM_BACKEND", "glm").to_lowercase().as_str() {
            "workbuddy" => LlmBackend::WorkBuddy,
            "mimo" => LlmBackend::MiMo,
            _ => LlmBackend::Glm,
        };

        let mimo_api_key = env_str("MIMO_API_KEY", "");
        let minimax_api_key = env_str("MINIMAX_API_KEY", "");
        let tts_engine = match env_str("TTS_ENGINE", "minimax").to_lowercase().as_str() {
            "mimo" if !mimo_api_key.is_empty() => TtsEngine::MiMo,
            "mimo" => TtsEngine::Local,
            "minimax" if !minimax_api_key.is_empty() => TtsEngine::MiniMax,
            "minimax" => TtsEngine::Edge,
            "edge" => TtsEngine::Edge,
            _ => TtsEngine::Local,
        };

        let stt_engine = match env_str("STT_ENGINE", "local").to_lowercase().as_str() {
            "mimo" | "mimo-asr" if !mimo_api_key.is_empty() => SttEngineKind::MiMoAsr,
            _ => SttEngineKind::SenseVoiceLocal,
        };

        let tts_aggregation = match env_str("TTS_AGGREGATION", "clause").to_lowercase().as_str() {
            "token" => TtsAggregation::Token,
            "sentence" => TtsAggregation::Sentence,
            _ => TtsAggregation::Clause,
        };

        let glm_vision_models: Vec<String> =
            env_str("GLM_VISION_MODEL", "glm-4.6v-flash,glm-4v-flash")
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

        Ok(Self {
            app_dir,
            shared_dir,
            data_dir,
            knowledge_dir,
            inbox_dir,
            backups_dir,
            lessons_dir,
            progress_path,
            model_cache_dir,
            bridge_exe,
            env_source,

            llm_backend,
            glm_api_key: env_str("GLM_API_KEY", ""),
            glm_model: env_str("GLM_MODEL", "glm-4.5-air"),
            glm_embed_model: env_str("GLM_EMBED_MODEL", "embedding-2"),
            glm_vision_models,
            main_vision: env_str("MAIN_VISION", "0") == "1",
            workbuddy_model: env_str("WORKBUDDY_MODEL", "deepseek-v4.1-flash"),
            workbuddy_region: env_str("WORKBUDDY_REGION", "global"),
            llm_connect_timeout_secs: env_pos_f64("LLM_CONNECT_TIMEOUT", 10.0),
            llm_read_timeout_secs: env_pos_f64("LLM_READ_TIMEOUT", 60.0),
            llm_write_timeout_secs: env_pos_f64("LLM_WRITE_TIMEOUT", 15.0),

            mimo_api_key,
            mimo_base_url: env_str("MIMO_BASE_URL", "https://api.xiaomimimo.com/v1"),
            mimo_model: env_str("MIMO_MODEL", "mimo-v2.6-flash"),
            mimo_asr_model: env_str("MIMO_ASR_MODEL", "mimo-v2.5-asr"),
            mimo_tts_model: env_str("MIMO_TTS_MODEL", "mimo-v2.5-tts"),
            mimo_tts_voice: env_str("MIMO_TTS_VOICE", "冰糖"),
            mimo_tts_style: env_str(
                "MIMO_TTS_STYLE",
                "语速稍快、干脆利落、口语自然，像高效的一对一光学助教在直接对话，不要拖腔或多余停顿。",
            ),

            tts_engine,
            tts_aggregation,
            tts_speed: env_f32("TTS_SPEED", 1.20).clamp(0.80, 1.60),
            minimax_api_key,
            minimax_base_url: env_str("MINIMAX_BASE_URL", "https://api.minimax.cn/v1/t2a_v2"),
            minimax_model: env_str("MINIMAX_MODEL", "speech-2.8-turbo"),
            minimax_voice: env_str("MINIMAX_VOICE", "Chinese (Mandarin)_Soft_Girl"),
            minimax_speed: env_f32("MINIMAX_SPEED", 1.15),
            minimax_group_id: env_str("MINIMAX_GROUP_ID", ""),
            edge_voice: env_str("EDGE_VOICE", "zh-CN-XiaoyiNeural"),
            voice_speed: env_f32("VOICE_SPEED", 1.15),

            stt_engine,
            audio_in_device: env_str("AUDIO_IN_DEVICE", ""),
            audio_out_device: env_str("AUDIO_OUT_DEVICE", ""),
            vad_min_volume: env_f32("VAD_MIN_VOLUME", 0.0025),
            vad_confidence: env_f32("VAD_CONFIDENCE", 0.50),
            vad_stop_secs: env_f32("VAD_STOP_SECS", 0.50),
            echo_guard: env_str("ECHO_GUARD", "1") != "0",
            stt_language: env_str("STT_LANGUAGE", "zh"),

            zemax_enabled: env_str("ZEMAX_ENABLED", "0") == "1",
            backup_keep: env_str("BACKUP_KEEP", "20").parse().unwrap_or(20).max(5),
        })
    }

    pub fn backend_summary(&self) -> String {
        match self.llm_backend {
            LlmBackend::WorkBuddy => {
                let region = if self.workbuddy_region == "global" {
                    "国际版"
                } else {
                    "国内版"
                };
                format!("WorkBuddy({region}) {}", self.workbuddy_model)
            }
            LlmBackend::Glm => format!("GLM {}", self.glm_model),
            LlmBackend::MiMo => format!("MiMo {}", self.mimo_model),
        }
    }

    pub fn stt_summary(&self) -> String {
        match self.stt_engine {
            SttEngineKind::SenseVoiceLocal => "SenseVoice INT8 (本地)".to_string(),
            SttEngineKind::MiMoAsr => format!("MiMo ASR ({})", self.mimo_asr_model),
        }
    }

    pub fn tts_summary(&self) -> String {
        match self.tts_engine {
            TtsEngine::MiniMax => format!("MiniMax ({})", self.minimax_voice),
            TtsEngine::MiMo => format!("MiMo {} ({})", self.mimo_tts_model, self.mimo_tts_voice),
            TtsEngine::Edge => format!("Edge ({})", self.edge_voice),
            TtsEngine::Local => "Windows 本地语音".to_string(),
        }
    }

    pub fn ort_dll_path(&self) -> Option<PathBuf> {
        let candidates = [
            self.model_cache_dir.join("onnxruntime.dll"),
            self.app_dir.join("onnxruntime.dll"),
            self.shared_dir
                .join(r".venv\Lib\site-packages\onnxruntime\capi\onnxruntime.dll"),
        ];
        candidates.into_iter().find(|p| p.is_file())
    }

    pub fn silero_vad_path(&self) -> Option<PathBuf> {
        let candidates = [
            self.model_cache_dir.join("silero_vad.onnx"),
            self.app_dir.join("silero_vad.onnx"),
            self.shared_dir
                .join(r".venv\Lib\site-packages\pipecat\audio\vad\data\silero_vad.onnx"),
        ];
        candidates.into_iter().find(|p| p.is_file())
    }

    pub fn sensevoice_model_path(&self) -> PathBuf {
        self.model_cache_dir.join("model.int8.onnx")
    }

    pub fn sensevoice_tokens_path(&self) -> PathBuf {
        self.model_cache_dir.join("tokens.txt")
    }

    pub fn workbuddy_cred_paths(&self) -> (PathBuf, PathBuf) {
        let is_global = self.workbuddy_region == "global";
        let cred_name = if is_global {
            ".workbuddy-ai-cred.json"
        } else {
            ".workbuddy-cred.json"
        };
        let ua_name = if is_global {
            ".wb-ai-ua.txt"
        } else {
            ".wb-ua.txt"
        };
        (self.shared_dir.join(cred_name), self.shared_dir.join(ua_name))
    }

    #[allow(dead_code)]
    pub fn validate_path_exists(p: &Path) -> bool {
        p.exists()
    }
}

fn env_str(key: &str, default: &str) -> String {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn env_f32(key: &str, default: f32) -> f32 {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn env_pos_f64(key: &str, default: f64) -> f64 {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(default)
}

fn parse_env_pairs(content: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for raw_line in content.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(|s| s.trim()).unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        let mut val = v.trim();
        if val.len() >= 2
            && ((val.starts_with('"') && val.ends_with('"'))
                || (val.starts_with('\'') && val.ends_with('\'')))
        {
            val = &val[1..val.len() - 1];
        }
        pairs.push((key.to_string(), val.to_string()));
    }
    pairs
}

fn load_env_file_override(path: &Path) {
    if let Ok(content) = std::fs::read_to_string(path) {
        for (k, v) in parse_env_pairs(&content) {
            // SAFETY: called single-threaded during startup config initialization.
            unsafe {
                env::set_var(k, v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_windows_env_parser_preserves_backslashes_and_spaces() {
        let sample = "\u{feff}# comment\n\
            SENSEVOICE_CACHE_DIR=C:\\Models\\sensevoice-onnx\n\
            MINIMAX_VOICE=Chinese (Mandarin)_Soft_Girl\n\
            QUOTED=\"hello world\"\n";
        let pairs = parse_env_pairs(sample);
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[0], ("SENSEVOICE_CACHE_DIR".into(), r"C:\Models\sensevoice-onnx".into()));
        assert_eq!(pairs[1], ("MINIMAX_VOICE".into(), "Chinese (Mandarin)_Soft_Girl".into()));
        assert_eq!(pairs[2], ("QUOTED".into(), "hello world".into()));
    }
}
