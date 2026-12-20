use once_cell::sync::Lazy;
use regex::Regex;
use std::path::Path;

static RE_THEORY_CMD: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"第?\s*(10[1-5])\s*课|理论课\s*(10[1-5])").unwrap());

static RE_SKIP: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!(
        r"^\s*(?:",
        r">|",
        r"#\s*【|",
        r"#\s*理论课\s*T\d|",
        r"\-\s*\*\*顺序不能反|",
        r"\-\s*\*\*这是讲授|",
        r"\-\s*一次可以把整节|",
        r"\-\s*不要念标题符号|",
        r"\-\s*内容长,但一次讲完|",
        r"\-\s*一次讲完。学生插话|",
        r"调用 finish_lesson|",
        r"然后告诉学生|",
        r"告诉学生:",
        r")"
    ))
    .unwrap()
});

static RE_SECTION: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^##\s*(?:[一二三四五六七八九十]+、)?(.+)$").unwrap());
static RE_BOLD_CAP: Lazy<Regex> = Lazy::new(|| Regex::new(r"\*\*(.+?)\*\*").unwrap());
static RE_CODE_CAP: Lazy<Regex> = Lazy::new(|| Regex::new(r"`(.+?)`").unwrap());
static RE_LINK_CAP: Lazy<Regex> = Lazy::new(|| Regex::new(r"\[(.+?)\]\(.+?\)").unwrap());
static RE_BULLET: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?m)^\s*[-•]\s+").unwrap());
static RE_BLANK_SPLIT: Lazy<Regex> = Lazy::new(|| Regex::new(r"\r?\n\s*\r?\n").unwrap());

/// Detect a theory lecture trigger ("开始第101课" / "理论课103").
pub fn parse_theory_cmd(text: &str) -> Option<i32> {
    let caps = RE_THEORY_CMD.captures(text)?;
    let num_str = caps.get(1).or_else(|| caps.get(2))?.as_str();
    num_str.parse::<i32>().ok()
}

pub fn load_theory_markdown(lessons_dir: &Path, n: i32) -> Option<String> {
    let needle = format!("第{n}课");
    let mut entries: Vec<_> = std::fs::read_dir(lessons_dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.extension().and_then(|x| x.to_str()) == Some("md")
                && p.file_name()
                    .and_then(|x| x.to_str())
                    .map(|name| name.contains(&needle))
                    .unwrap_or(false)
        })
        .collect();
    entries.sort();
    entries
        .first()
        .and_then(|p| std::fs::read_to_string(p).ok())
}

fn clean_md(text: &str) -> String {
    let s = RE_BOLD_CAP.replace_all(text, "$1");
    let s = RE_CODE_CAP.replace_all(&s, "$1");
    let s = RE_LINK_CAP.replace_all(&s, "$1");
    let s = RE_BULLET.replace_all(&s, "");
    s.trim().to_string()
}

pub fn parse_sections(raw: &str) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    let mut cur_title: Option<String> = None;
    let mut cur_paras: Vec<String> = Vec::new();

    for block in RE_BLANK_SPLIT.split(raw) {
        let block = block.trim();
        if block.is_empty() || RE_SKIP.is_match(block) {
            continue;
        }
        let mut lines = block.lines();
        let first_line = lines.next().unwrap_or("");
        if let Some(caps) = RE_SECTION.captures(first_line) {
            if let Some(title) = cur_title.take() {
                if !cur_paras.is_empty() {
                    out.push((title, std::mem::take(&mut cur_paras)));
                }
            }
            cur_title = Some(clean_md(caps.get(1).map(|m| m.as_str()).unwrap_or("")));
            cur_paras.clear();
            let rest: String = lines.collect::<Vec<_>>().join("\n");
            let cleaned = clean_md(&rest);
            if !cleaned.is_empty() {
                cur_paras.push(cleaned);
            }
            continue;
        }
        if cur_title.is_none() {
            continue;
        }
        let cleaned = clean_md(block);
        if cleaned.chars().count() > 10 {
            cur_paras.push(cleaned);
        }
    }
    if let Some(title) = cur_title {
        if !cur_paras.is_empty() {
            out.push((title, cur_paras));
        }
    }
    out
}

/// Build speakable sections for direct theory-lecture playback (split into clean natural clauses
/// so barge-in stops immediately without dropping content!).
pub fn build_lecture_segments(lessons_dir: &Path, n: i32) -> Vec<String> {
    let Some(raw) = load_theory_markdown(lessons_dir, n) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (title, paras) in parse_sections(&raw) {
        out.push(format!("下面说{title}。"));
        for p in paras {
            let mut s = p.trim().to_string();
            if s.is_empty() {
                continue;
            }
            if !s.ends_with(['。', '！', '？', '!', '?', '…']) {
                s.push('。');
            }
            out.push(s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_theory_cmd() {
        assert_eq!(parse_theory_cmd("开始第101课"), Some(101));
        assert_eq!(parse_theory_cmd("理论课 105"), Some(105));
        assert_eq!(parse_theory_cmd("开始第1课"), None);
        assert_eq!(parse_theory_cmd("开始第201课"), None);
    }

    #[test]
    fn test_parse_sections_skips_teacher_notes() {
        let md = "# 【理论课 T1】\n> 给助手的说明\n\n## 一、近轴光学\n\n光线靠着光轴走，小角度下 sin 近似等于角度本身。\n";
        let secs = parse_sections(md);
        assert_eq!(secs.len(), 1);
        assert_eq!(secs[0].0, "近轴光学");
        assert!(secs[0].1[0].contains("小角度"));
    }
}
