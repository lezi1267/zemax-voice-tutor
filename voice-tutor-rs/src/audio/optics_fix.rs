use once_cell::sync::Lazy;
use regex::Regex;

/// Optical design / Zemax homophone & terminology normalizer (< 0.1 ms, zero extra RAM).
/// Fixes common SenseVoiceSmall Chinese homophones, rare optics jargon, mixed Chinese-digit
/// numbers (`三0` -> `30`), and lesson number slips (`第1个01课` -> `第101课`).
static PHRASE_FIXES: &[(&str, &str)] = &[
    // Software & editor names
    ("Z mark", "Zemax"),
    ("z mark", "Zemax"),
    ("Z max", "Zemax"),
    ("z max", "Zemax"),
    ("Z-max", "Zemax"),
    ("泽麦克斯", "Zemax"),
    ("贼麦克斯", "Zemax"),
    ("泽麦克思", "Zemax"),
    ("quick focus", "Quick Focus"),
    ("Quick focus", "Quick Focus"),
    ("ray fan", "Ray Fan"),
    ("Ray fan", "Ray Fan"),
    // Core optical theory & aberrations
    ("镜轴光学", "近轴光学"),
    ("进轴光学", "近轴光学"),
    ("禁轴光学", "近轴光学"),
    ("静轴光学", "近轴光学"),
    ("近周光学", "近轴光学"),
    ("魔镜者", "磨镜者"),
    ("模镜者", "磨镜者"),
    ("墨镜者", "磨镜者"),
    ("会差", "彗差"),
    ("汇差", "彗差"),
    ("慧差", "彗差"),
    ("惠差", "彗差"),
    ("向伞", "像散"),
    ("像伞", "像散"),
    ("相散", "像散"),
    ("象散", "像散"),
    ("求差", "球差"),
    ("秋差", "球差"),
    ("场区", "场曲"),
    ("长曲", "场曲"),
    ("机变", "畸变"),
    ("基变", "畸变"),
    ("赛德而", "赛德尔"),
    ("赛得尔", "赛德尔"),
    ("塞德尔", "赛德尔"),
    ("光栏", "光阑"),
    ("光兰", "光阑"),
    ("光蓝", "光阑"),
    ("入童", "入瞳"),
    ("出童", "出瞳"),
    ("阿倍数", "阿贝数"),
    ("阿碑数", "阿贝数"),
    ("阿贝尔数", "阿贝数"),
    ("爱里班", "爱里斑"),
    ("艾里班", "爱里斑"),
    ("爱丽斑", "爱里斑"),
    ("消色察", "消色差"),
    ("小色差", "消色差"),
    ("双胶盒", "双胶合"),
    ("双交合", "双胶合"),
    ("冕牌", "冕牌"),
    ("免牌玻璃", "冕牌玻璃"),
    ("火石拨璃", "火石玻璃"),
    ("典列图", "点列图"),
    ("点裂图", "点列图"),
    ("点内图", "点列图"),
    ("点列兔", "点列图"),
    ("向面", "像面"),
    ("项面", "像面"),
    ("我搜MTF", "我说MTF"),
    ("NDF曲线", "MTF曲线"),
    ("NDF窗口", "MTF窗口"),
    ("NDF图", "MTF图"),
    ("MDF曲线", "MTF曲线"),
    ("MDF窗口", "MTF窗口"),
    ("MDF图", "MTF图"),
    ("坐标断点", "坐标间断"),
    ("光山图", "光扇图"),
    ("焦具", "焦距"),
    ("焦巨", "焦距"),
    ("光焦杜", "光焦度"),
    ("折设率", "折射率"),
    ("半口经", "半口径"),
    ("视常", "视场"),
    ("评价函书", "评价函数"),
    ("泽尼科", "泽尼克"),
    ("库克三片室", "库克三片式"),
    ("双高思", "双高斯"),
    ("匹兹法", "匹兹伐"),
    ("讨一下优化", "跑一下优化"),
    ("泡一下优化", "跑一下优化"),
    ("炮一下优化", "跑一下优化"),
    ("我电好了", "我填好了"),
    ("电好了", "填好了"),
    ("天好了", "填好了"),
    ("填了复一", "填了负一"),
    ("填复一", "填负一"),
    ("改成复一", "改成负一"),
    ("圆锥细数", "圆锥系数"),
    ("圆锥系树", "圆锥系数"),
    ("圆锥西数", "圆锥系数"),
    ("偶次非球面", "偶次非球面"),
    ("偶次飞球面", "偶次非球面"),
    ("坐标间段", "坐标间断"),
];

static RE_ZEMAX_CASE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\b(?:z\s*mark|z\s*max|zemax|zmax|z\s*marks)\b").unwrap());
static RE_LESSON_SPURIOUS_GE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"第\s*([12])\s*个\s*(0\d)\s*课").unwrap());
static RE_MIXED_TENS: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"([一二三四五六七八九])0").unwrap());
static RE_CN_SURFACE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"第([一二三四五六七八九十])面").unwrap());
static RE_CN_LESSON_SINGLE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"第([一二三四五六七八九十])[课克刻]").unwrap());
static RE_ARABIC_LESSON_KE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(第?)\s*(\d{1,3})\s*[克刻]").unwrap());

fn cn_digit_to_ascii(c: &str) -> &'static str {
    match c {
        "一" => "1",
        "二" => "2",
        "三" => "3",
        "四" => "4",
        "五" => "5",
        "六" => "6",
        "七" => "7",
        "八" => "8",
        "九" => "9",
        "十" => "10",
        _ => "",
    }
}

/// Apply lightweight, deterministic optical-domain post-correction to an ASR transcript.
pub fn normalize_optics_transcript(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return s;
    }

    // 1. Normalize Zemax variants first (case-insensitive)
    s = RE_ZEMAX_CASE.replace_all(&s, "Zemax").into_owned();

    // 2. Fix spurious "个" inside 3-digit lesson numbers ("第1个01课" -> "第101课")
    s = RE_LESSON_SPURIOUS_GE
        .replace_all(&s, "第${1}${2}课")
        .into_owned();

    // 3. Fix mixed Chinese+Arabic tens ("三0线对" -> "30线对")
    s = RE_MIXED_TENS
        .replace_all(&s, |caps: &regex::Captures| {
            format!("{}0", cn_digit_to_ascii(&caps[1]))
        })
        .into_owned();

    // 4. Normalize single-digit surface & lesson numbers ("第二面" -> "第2面", "第一课" -> "第1课")
    s = RE_CN_SURFACE
        .replace_all(&s, |caps: &regex::Captures| {
            format!("第{}面", cn_digit_to_ascii(&caps[1]))
        })
        .into_owned();
    s = RE_CN_LESSON_SINGLE
        .replace_all(&s, |caps: &regex::Captures| {
            format!("第{}课", cn_digit_to_ascii(&caps[1]))
        })
        .into_owned();
    // Fix common homophone "1克 / 第1克 / 第101克" -> "第1课 / 第101课" in optical tutoring
    s = RE_ARABIC_LESSON_KE
        .replace_all(&s, |caps: &regex::Captures| {
            let num: u32 = caps[2].parse().unwrap_or(0);
            if (1..=10).contains(&num) || (101..=106).contains(&num) || (201..=205).contains(&num) {
                format!("第{num}课")
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();

    // 5. Domain homophone & optical phrase dictionary
    for &(wrong, right) in PHRASE_FIXES {
        if s.contains(wrong) {
            s = s.replace(wrong, right);
        }
    }

    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_optics_homophone_and_number_fixes() {
        assert_eq!(
            normalize_optics_transcript("开始第1个01课给我讲一下镜轴光学和魔镜者公式。"),
            "开始第101课给我讲一下近轴光学和磨镜者公式。"
        );
        assert_eq!(
            normalize_optics_transcript("帮我把第二面半径改成63.7材料换成BK7。"),
            "帮我把第2面半径改成63.7材料换成BK7。"
        );
        assert_eq!(
            normalize_optics_transcript("有效焦距EFL和三0线对的MTF怎么样？"),
            "有效焦距EFL和30线对的MTF怎么样？"
        );
        assert_eq!(
            normalize_optics_transcript("看看球差会差向伞和轴向色差消掉了吗？"),
            "看看球差彗差像散和轴向色差消掉了吗？"
        );
        assert_eq!(
            normalize_optics_transcript("在Z mark里帮我讨一下优化，再做一次quick focus对焦。"),
            "在Zemax里帮我跑一下优化，再做一次Quick Focus对焦。"
        );
        assert_eq!(normalize_optics_transcript("1克。"), "第1课。");
        assert_eq!(normalize_optics_transcript("开始第一克"), "开始第1课");
        assert_eq!(normalize_optics_transcript("讲一下第101克"), "讲一下第101课");
        // Non-lesson gram weight stays untouched
        assert_eq!(normalize_optics_transcript("镜片重50克"), "镜片重50克");
    }
}
