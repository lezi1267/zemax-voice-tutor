pub mod theory_guard;
pub mod theory_speak;

use chrono::{Local, NaiveDateTime};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::llm::tool_schema;
use crate::lessons::theory_guard::TheoryGuard;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    pub lesson: i32,
    pub step: String,
    pub time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub time: String,
    pub lesson: i32,
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Progress {
    #[serde(default)]
    pub done: Vec<i32>,
    #[serde(default)]
    pub current: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<Checkpoint>,
    #[serde(default)]
    pub log: Vec<LogEntry>,
}

#[derive(Debug, Clone)]
pub struct LessonSummary {
    pub number: i32,
    pub title: String,
    pub done: bool,
}

#[derive(Clone)]
pub struct LessonManager {
    pub lessons_dir: PathBuf,
    pub progress_path: PathBuf,
    pub guard: TheoryGuard,
}

impl LessonManager {
    pub fn new(lessons_dir: PathBuf, progress_path: PathBuf) -> Self {
        Self {
            lessons_dir,
            progress_path,
            guard: TheoryGuard::new(),
        }
    }

    pub fn load_progress(&self) -> Progress {
        match std::fs::read_to_string(&self.progress_path) {
            Ok(raw) => match serde_json::from_str::<Progress>(&raw) {
                Ok(p) => p,
                Err(_) => {
                    // Preserve corrupted file as .json.bak before resetting
                    let bak = self.progress_path.with_extension("json.bak");
                    let _ = std::fs::copy(&self.progress_path, bak);
                    Progress::default()
                }
            },
            Err(_) => Progress::default(),
        }
    }

    pub fn save_progress(&self, prog: &Progress) {
        if let Some(parent) = self.progress_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = self.progress_path.with_extension("tmp");
        if let Ok(json_text) = serde_json::to_string_pretty(prog) {
            if std::fs::write(&tmp, json_text).is_ok() {
                if std::fs::rename(&tmp, &self.progress_path).is_err() {
                    // Windows rename fails if target exists in some setups: fallback copy + remove tmp
                    let _ = std::fs::copy(&tmp, &self.progress_path);
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }

    pub fn days_since_last(prog: &Progress) -> Option<f64> {
        let last = prog.log.last()?;
        let dt = NaiveDateTime::parse_from_str(&last.time, "%Y-%m-%d %H:%M").ok()?;
        let now = Local::now().naive_local();
        let diff_secs = (now - dt).num_seconds() as f64;
        Some((diff_secs / 86400.0 * 10.0).round() / 10.0)
    }

    pub fn greeting_prompt(&self) -> String {
        let prog = self.load_progress();
        if let Some(cp) = &prog.checkpoint {
            if cp.lesson != 0 && !prog.done.contains(&cp.lesson) {
                return format!(
                    "打招呼,说你记得他上次进行到第{}课'{}',问他要不要从这里继续;\
                     他说继续就调 read_lesson 后从这步的下一步直接带,不重念课件。",
                    cp.lesson, cp.step
                );
            }
        }
        if let Some(days) = Self::days_since_last(&prog) {
            if days >= 3.0 {
                return format!(
                    "打招呼,点出他隔了约{}天没来,提议先花两分钟复习上次第{}课的要点,再问他今天学什么。",
                    days as i64, prog.current
                );
            }
        }
        "用一句话跟学生打招呼,问准备好上课了吗。".to_string()
    }

    /// List all available lessons in `../课程/` for the desktop UI quick-launcher.
    pub fn list_available_lessons(&self) -> Vec<LessonSummary> {
        let prog = self.load_progress();
        let re = regex::Regex::new(r"第(\d+)课_?(.+)\.md$").unwrap();
        let mut items = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&self.lessons_dir) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if let Some(caps) = re.captures(&name) {
                    if let Ok(num) = caps[1].parse::<i32>() {
                        let title = caps[2].replace('_', " ");
                        items.push(LessonSummary {
                            number: num,
                            title,
                            done: prog.done.contains(&num),
                        });
                    }
                }
            }
        }
        items.sort_by_key(|x| x.number);
        items
    }

    pub fn find_lesson_file(&self, n: i32) -> Option<PathBuf> {
        if n <= 0 {
            return None;
        }
        let needle = format!("第{n}课");
        let mut files: Vec<PathBuf> = std::fs::read_dir(&self.lessons_dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension().and_then(|x| x.to_str()) == Some("md")
                    && p.file_name()
                        .and_then(|x| x.to_str())
                        .map(|s| s.contains(&needle))
                        .unwrap_or(false)
            })
            .collect();
        files.sort();
        files.into_iter().next()
    }

    pub fn tool_read_lesson(&self, args: &Value) -> Value {
        let n = args["lesson"].as_i64().unwrap_or(0) as i32;
        let overview = std::fs::read_to_string(self.lessons_dir.join("学习路线.md"))
            .unwrap_or_else(|_| "没找到 学习路线.md".to_string());
        let content = self
            .find_lesson_file(n)
            .and_then(|p| std::fs::read_to_string(p).ok());

        let prog = self.load_progress();
        let is_theory = TheoryGuard::is_theory(n);
        let recent: Vec<&LogEntry> = prog.log.iter().rev().take(3).rev().collect();

        let lesson_text = content.clone().unwrap_or_else(|| {
            if n != 0 {
                format!("还没有第{n}课的课件(学习游戏目录下 第{n}课*.md)。")
            } else {
                "学生没说课号,把课程表念给学生,问他想上哪课。".to_string()
            }
        });

        let mut res = json!({
            "课程表": overview,
            "本课课件": lesson_text,
            "学习档案": {
                "已完成": prog.done,
                "当前推进到第几课": prog.current,
                "断点": prog.checkpoint,
                "距上次学习天数": Self::days_since_last(&prog),
                "最近记录": recent,
            }
        });

        if content.is_some() && is_theory {
            self.guard.mark_read(n);
            res["下一步"] = json!(
                "现在立刻把上面『本课课件』的内容讲给学生听 —— 照着讲,用自己的话,从头讲到尾,不要提问、不要口试。\
                 讲完这一整节之后,才调用 finish_lesson 记进度。注意:只调用工具而不讲课 = 失败,学生什么也没学到。"
            );
        } else if content.is_some() {
            res["下一步"] = json!(
                "按课件带学生一步一步操作:一次只给一个操作指令,学生做完说好了再给下一步。"
            );
        }
        res
    }

    pub fn tool_save_step(&self, args: &Value) -> Value {
        let n = args["lesson"].as_i64().unwrap_or(0) as i32;
        let step: String = args["step"]
            .as_str()
            .unwrap_or("")
            .trim()
            .chars()
            .take(120)
            .collect();

        let mut prog = self.load_progress();
        if let Some(old) = &prog.checkpoint {
            if n != 0 && old.lesson == n && old.step == step {
                return json!({ "ok": true, "说明": "断点没变,不用重复记" });
            }
        }
        if n != 0 {
            prog.checkpoint = Some(Checkpoint {
                lesson: n,
                step: step.clone(),
                time: Local::now().format("%Y-%m-%d %H:%M").to_string(),
            });
            self.save_progress(&prog);
            json!({ "ok": true, "已记断点": format!("第{n}课:{step}") })
        } else {
            json!({ "ok": true, "已记断点": "课号无效,没记" })
        }
    }

    pub fn tool_finish_lesson(&self, args: &Value) -> Value {
        let n = args["lesson"].as_i64().unwrap_or(0) as i32;
        let note: String = args["note"]
            .as_str()
            .unwrap_or("")
            .trim()
            .chars()
            .take(120)
            .collect();
        if n == 0 {
            return json!({ "error": "课号无效,没记进度" });
        }
        if let Err(why) = self.guard.allow_finish(n) {
            return json!({ "error": why, "还没记进度": true });
        }
        self.record_finished(n, &note);
        let prog = self.load_progress();
        let has_next = self.find_lesson_file(n + 1).is_some();
        json!({
            "ok": true,
            "已记录": if note.is_empty() { format!("第{n}课完成") } else { format!("第{n}课完成({note})") },
            "累计完成": prog.done,
            "下一课": format!("第{}课课件{}", n + 1, if has_next { "已就绪,可以继续" } else { "还没写,如实告诉学生" }),
        })
    }

    pub fn record_finished(&self, n: i32, note: &str) {
        let mut prog = self.load_progress();
        if !prog.done.contains(&n) {
            prog.done.push(n);
        }
        prog.current = prog.current.max(n);
        prog.checkpoint = None;
        let entry = LogEntry {
            time: Local::now().format("%Y-%m-%d %H:%M").to_string(),
            lesson: n,
            note: note.chars().take(120).collect(),
        };
        if !prog
            .log
            .iter()
            .any(|e| e.lesson == n && e.note == entry.note)
        {
            prog.log.push(entry);
        }
        self.save_progress(&prog);
    }

    pub fn report_text(&self) -> String {
        let p = self.load_progress();
        let mut done = p.done.clone();
        done.sort();
        let done_str = if done.is_empty() {
            "还没有".to_string()
        } else {
            done.iter()
                .map(|n| format!("第{n}课"))
                .collect::<Vec<_>>()
                .join("、")
        };

        let mut lines = vec![
            "# 光学设计学习报告".to_string(),
            String::new(),
            format!("生成时间:{}", Local::now().format("%Y-%m-%d %H:%M")),
            format!("已完成:{done_str}(推进到第 {} 课)", p.current),
            format!("学习记录:{} 条", p.log.len()),
        ];
        if let Some(cp) = &p.checkpoint {
            lines.push(format!("未完成的断点:第{}课 —— {}", cp.lesson, cp.step));
        }
        lines.push(String::new());
        lines.push("## 每课讲评".to_string());
        if p.log.is_empty() {
            lines.push("(还没有验收记录)".to_string());
        } else {
            for e in &p.log {
                lines.push(format!("- {} 第{}课:{}", e.time, e.lesson, e.note));
            }
        }
        lines.join("\n") + "\n"
    }

    pub fn tool_write_report(&self) -> Value {
        let p = self.load_progress();
        let path = self.lessons_dir.join("学习报告.md");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let text = self.report_text();
        if let Err(e) = std::fs::write(&path, text) {
            return json!({ "error": format!("写入报告失败: {e}") });
        }
        let mut done = p.done.clone();
        done.sort();
        json!({
            "ok": true,
            "文件": path.display().to_string(),
            "已完成": done,
            "断点": p.checkpoint,
            "提示": "报告已写成文件,告诉学生文件在哪,别把整份念一遍",
        })
    }

    pub fn tool_schemas() -> Vec<Value> {
        vec![
            tool_schema(
                "read_lesson",
                "读取课程表、某一课的课件和学习档案。学生说'开始第N课''下一课''今天学什么''课程安排''我上次学到哪'时调用(lesson 填课号,没说填 0),然后按课件带学生做:一次只说一步。",
                json!({
                    "lesson": { "type": "integer", "description": "课号,如 1、2。学生没说具体课号时填 0,只看课程表和档案" }
                }),
                &["lesson"],
            ),
            tool_schema(
                "finish_lesson",
                "学生通过某课的验收(报的数字与实测一致)时调用,把这一课记入学习档案。note 填一句话讲评(如'RMS偏大,建议复习球差')。没通过就别调用,直接告诉他差在哪。",
                json!({
                    "lesson": { "type": "integer", "description": "通过的课号" },
                    "note": { "type": "string", "description": "一句话讲评,可为空" }
                }),
                &["lesson"],
            ),
            tool_schema(
                "save_step",
                "给学生下达一个新的操作步骤后调用,记录教学断点——程序重启后能从这里接着教,学生不丢进度。step 用一句话复述刚下达的步骤(如'第2步:后表面半径改成-100')。答疑、评价、闲聊不用调。",
                json!({
                    "lesson": { "type": "integer", "description": "当前课号" },
                    "step": { "type": "string", "description": "一句话描述刚下达的步骤" }
                }),
                &["lesson", "step"],
            ),
            tool_schema(
                "write_report",
                "根据学习档案生成一份 学习报告.md(已完成课程、每课讲评、当前断点)。学生说'给我一份学习报告''总结一下我学到哪了''我要发给别人'时调用。",
                json!({}),
                &[],
            ),
        ]
    }
}

#[allow(dead_code)]
pub fn is_valid_dir(p: &Path) -> bool {
    p.is_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_progress_atomic_roundtrip_and_dedup() {
        let dir = std::env::temp_dir().join(format!("vt_rs_lessons_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mgr = LessonManager::new(dir.clone(), dir.join("progress.json"));

        mgr.record_finished(2, "双凸优于平凸");
        mgr.record_finished(2, "双凸优于平凸"); // duplicate must be ignored
        mgr.record_finished(3, "优化完成");
        mgr.record_finished(2, "双凸优于平凸"); // non-adjacent duplicate must also be ignored

        let prog = mgr.load_progress();
        assert_eq!(prog.done, vec![2, 3]);
        assert_eq!(prog.current, 3);
        assert_eq!(prog.log.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
