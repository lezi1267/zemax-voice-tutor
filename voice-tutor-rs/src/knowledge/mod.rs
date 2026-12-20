use anyhow::{anyhow, Result};
use base64::Engine;
use chrono::Local;
use jieba_rs::Jieba;
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use crate::config::AppConfig;
use crate::llm::tool_schema;
use crate::llm::vision::VisionClient;

const EMBED_URL: &str = "https://open.bigmodel.cn/api/paas/v4/embeddings";
const CHUNK_CHARS: usize = 700;

static JIEBA: Lazy<Jieba> = Lazy::new(Jieba::new);
static RE_SLUG: Lazy<Regex> = Lazy::new(|| Regex::new(r"[^\w\u{4e00}-\u{9fff}-]+").unwrap());
static RE_XML_TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"<[^>]+>").unwrap());
static RE_BLANK_PARA: Lazy<Regex> = Lazy::new(|| Regex::new(r"\r?\n\s*\r?\n").unwrap());
static RE_FLOAT_NUM: Lazy<Regex> = Lazy::new(|| Regex::new(r"\d\.\d").unwrap());

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnowledgeChunk {
    pub terms: Vec<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vec: Option<Vec<f32>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnowledgeDoc {
    pub name: String,
    pub path: String,
    pub mtime: f64,
    pub learned: String,
    pub chars: usize,
    pub keywords: Vec<String>,
    pub outline: Vec<String>,
    pub chunks: Vec<KnowledgeChunk>,
}

/// Pre-decoded in-memory representation so queries run in sub-millisecond time without re-parsing JSON.
#[derive(Clone)]
struct CachedDoc {
    doc: KnowledgeDoc,
    decoded_vecs: Vec<Option<Vec<i8>>>,
    term_sets: Vec<HashSet<String>>,
}

#[derive(Clone)]
pub struct KnowledgeBase {
    pub knowledge_dir: PathBuf,
    pub inbox_dir: PathBuf,
    glm_api_key: String,
    embed_model: String,
    http: reqwest::Client,
    vision: VisionClient,
    cache: Arc<RwLock<HashMap<PathBuf, (f64, CachedDoc)>>>,
}

impl KnowledgeBase {
    pub fn new(cfg: &AppConfig, vision: VisionClient) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(45))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            knowledge_dir: cfg.knowledge_dir.clone(),
            inbox_dir: cfg.inbox_dir.clone(),
            glm_api_key: cfg.glm_api_key.clone(),
            embed_model: cfg.glm_embed_model.clone(),
            http,
            vision,
            cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn new_offline(knowledge_dir: PathBuf, vision: VisionClient) -> Self {
        let inbox_dir = knowledge_dir.join("收件箱");
        Self {
            knowledge_dir,
            inbox_dir,
            glm_api_key: String::new(),
            embed_model: "embedding-2".to_string(),
            http: reqwest::Client::new(),
            vision,
            cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    fn load_docs(&self) -> Vec<CachedDoc> {
        let Ok(rd) = std::fs::read_dir(&self.knowledge_dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        files.sort();

        let mut result = Vec::with_capacity(files.len());
        let mut cache = self.cache.write();
        // Drop deleted files from cache
        let active: HashSet<&PathBuf> = files.iter().collect();
        cache.retain(|k, _| active.contains(k));

        for f in files {
            let mtime = file_mtime(&f).unwrap_or(0.0);
            if let Some((cached_mtime, cached)) = cache.get(&f) {
                if (*cached_mtime - mtime).abs() < 1e-6 {
                    result.push(cached.clone());
                    continue;
                }
            }
            if let Ok(raw) = std::fs::read_to_string(&f) {
                if let Ok(doc) = serde_json::from_str::<KnowledgeDoc>(&raw) {
                    let decoded_vecs = doc.chunks.iter().map(decode_chunk_vec).collect();
                    let term_sets = doc
                        .chunks
                        .iter()
                        .map(|c| c.terms.iter().cloned().collect())
                        .collect();
                    let cd = CachedDoc {
                        doc,
                        decoded_vecs,
                        term_sets,
                    };
                    cache.insert(f, (mtime, cd.clone()));
                    result.push(cd);
                }
            }
        }
        result
    }

    pub async fn learn(&self, raw_path: &str) -> Value {
        let cleaned = raw_path.trim().trim_matches('"');
        let p = PathBuf::from(cleaned);
        if !p.is_file() {
            return json!({ "error": format!("文件不存在:{}", p.display()) });
        }
        let _ = std::fs::create_dir_all(&self.knowledge_dir);
        let _ = std::fs::create_dir_all(&self.inbox_dir);

        let mtime = file_mtime(&p).unwrap_or(0.0);
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("doc")
            .to_string();
        let doc_path = self.knowledge_dir.join(format!("{}.json", slug(&stem)));

        if doc_path.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&doc_path) {
                if let Ok(old) = serde_json::from_str::<KnowledgeDoc>(&raw) {
                    if old.path == p.display().to_string() && (old.mtime - mtime).abs() < 1e-3 {
                        return json!({
                            "ok": true,
                            "已学过": old.name,
                            "提示": "文件没变,直接 ask_knowledge 问它"
                        });
                    }
                }
            }
        }

        let text = match self.extract_text(&p).await {
            Ok(t) => t,
            Err(e) => {
                return json!({ "error": format!("{} 读不了:{}", p.file_name().unwrap_or_default().to_string_lossy(), e) });
            }
        };

        let chunk_texts = split_chunks(&text);
        if chunk_texts.is_empty() {
            return json!({ "error": format!("{} 里没抽出内容", p.file_name().unwrap_or_default().to_string_lossy()) });
        }

        let mut freq: HashMap<String, usize> = HashMap::new();
        let mut stored: Vec<KnowledgeChunk> = Vec::with_capacity(chunk_texts.len());
        for c in &chunk_texts {
            let terms = extract_terms(c);
            for w in &terms {
                *freq.entry(w.clone()).or_insert(0) += 1;
            }
            stored.push(KnowledgeChunk {
                terms,
                text: c.clone(),
                q: None,
                vec: None,
            });
        }

        let mut has_vecs = false;
        if let Some(vecs) = self.embed_texts(&chunk_texts).await {
            if vecs.len() == stored.len() {
                for (chunk, v) in stored.iter_mut().zip(vecs.iter()) {
                    chunk.q = Some(encode_vec_int8_b64(v));
                }
                has_vecs = true;
            }
        }

        let mut kw_pairs: Vec<(String, usize)> = freq.into_iter().collect();
        kw_pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let keywords: Vec<String> = kw_pairs.into_iter().take(12).map(|(w, _)| w).collect();
        let outline = extract_headings(&text);
        let char_count = text.chars().count();

        let doc = KnowledgeDoc {
            name: stem.clone(),
            path: p.display().to_string(),
            mtime,
            learned: Local::now().format("%Y-%m-%d %H:%M").to_string(),
            chars: char_count,
            keywords: keywords.clone(),
            outline: outline.clone(),
            chunks: stored,
        };

        let tmp = doc_path.with_extension("tmp");
        if let Ok(serialized) = serde_json::to_string(&doc) {
            if std::fs::write(&tmp, serialized).is_ok() {
                if std::fs::rename(&tmp, &doc_path).is_err() {
                    let _ = std::fs::copy(&tmp, &doc_path);
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }

        json!({
            "ok": true,
            "学了": doc.name,
            "字数": doc.chars,
            "知识块": doc.chunks.len(),
            "关键词": keywords,
            "目录": outline,
            "向量": if has_vecs { "已存" } else { "没存上(检索退回纯词袋)" },
            "提示": "要引用它回答问题时调 ask_knowledge(学生的问题)"
        })
    }

    pub async fn scan_inbox(&self) -> Vec<Value> {
        if !self.inbox_dir.is_dir() {
            return Vec::new();
        }
        let known: HashSet<String> = self
            .load_docs()
            .into_iter()
            .map(|d| d.doc.path)
            .collect();

        let mut files: Vec<PathBuf> = std::fs::read_dir(&self.inbox_dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && !p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .starts_with('.')
            })
            .collect();
        files.sort();

        let mut done = Vec::new();
        for f in files {
            let p_str = f.display().to_string();
            if !known.contains(&p_str) {
                let mut r = self.learn(&p_str).await;
                if let Some(obj) = r.as_object_mut() {
                    obj.insert(
                        "文件".to_string(),
                        json!(f.file_name().unwrap_or_default().to_string_lossy()),
                    );
                }
                done.push(r);
            }
        }
        done
    }

    pub async fn list_knowledge(&self) -> Value {
        let new_files = self.scan_inbox().await;
        let docs = self.load_docs();
        let list: Vec<Value> = docs
            .iter()
            .map(|d| {
                json!({
                    "名称": d.doc.name,
                    "字数": d.doc.chars,
                    "关键词": d.doc.keywords.iter().take(8).cloned().collect::<Vec<_>>(),
                })
            })
            .collect();

        json!({
            "新学的": if new_files.is_empty() { json!("收件箱里没有新文件") } else { json!(new_files) },
            "已学资料": if list.is_empty() { json!("还没有") } else { json!(list) },
            "收件箱": self.inbox_dir.display().to_string(),
        })
    }

    pub async fn query(&self, question: &str, k: usize) -> Value {
        let docs = self.load_docs();
        if docs.is_empty() {
            return json!({
                "error": "还没学过任何资料:让学生把文件拖进 voice-tutor\\data\\knowledge\\收件箱\\,或给我路径"
            });
        }
        let q_terms: HashSet<String> = extract_terms(question).into_iter().collect();
        let q_vec = self
            .embed_texts(&[question.to_string()])
            .await
            .and_then(|mut v| if v.len() == 1 { v.pop() } else { None })
            .map(|v| quantize_vec_int8(&v));

        if q_terms.is_empty() && q_vec.is_none() {
            return json!({ "error": "问题里没认出可检索的词,换个说法" });
        }

        // Compute document frequency (DF) across all chunks
        let mut df: HashMap<&str, usize> = HashMap::new();
        for d in &docs {
            for c in &d.doc.chunks {
                for w in &c.terms {
                    *df.entry(w.as_str()).or_insert(0) += 1;
                }
            }
        }

        struct Cand<'a> {
            kw: f64,
            cos: f64,
            score: f64,
            source: &'a str,
            chunk_idx: usize,
            text: &'a str,
        }

        let mut cands: Vec<Cand> = Vec::new();
        for d in &docs {
            for (i, c) in d.doc.chunks.iter().enumerate() {
                let mut kw = 0.0_f64;
                let tset = &d.term_sets[i];
                for w in &q_terms {
                    if tset.contains(w) {
                        let d_cnt = *df.get(w.as_str()).unwrap_or(&1) as f64;
                        kw += 1.0 / (1.0 + d_cnt);
                    }
                }
                let cos = match (&q_vec, &d.decoded_vecs[i]) {
                    (Some(qv), Some(cv)) if qv.len() == cv.len() => int8_dot_cos(qv, cv),
                    _ => 0.0,
                };
                if kw > 0.0 || cos != 0.0 {
                    cands.push(Cand {
                        kw,
                        cos,
                        score: 0.0,
                        source: &d.doc.name,
                        chunk_idx: i,
                        text: &c.text,
                    });
                }
            }
        }

        if cands.is_empty() {
            return json!({
                "命中": [],
                "说明": "学过的资料里没有这个词,如实告诉学生,别编"
            });
        }

        let cos_lo = cands.iter().map(|c| c.cos).fold(f64::INFINITY, f64::min);
        let cos_hi = cands.iter().map(|c| c.cos).fold(f64::NEG_INFINITY, f64::max);
        let kw_max = cands.iter().map(|c| c.kw).fold(0.0_f64, f64::max);

        for c in &mut cands {
            let kw_norm = if kw_max > 0.0 { c.kw / kw_max } else { 0.0 };
            let cos_norm = if cos_hi - cos_lo > 1e-3 {
                (c.cos - cos_lo) / (cos_hi - cos_lo)
            } else {
                0.0
            };
            c.score = 0.5 * kw_norm + 0.5 * cos_norm;
        }

        cands.sort_by(|a, b| b.score.total_cmp(&a.score));

        let hits: Vec<Value> = cands
            .iter()
            .take(k.max(1))
            .map(|c| {
                let preview: String = c.text.chars().take(1200).collect();
                json!({
                    "来源": c.source,
                    "块": c.chunk_idx,
                    "相关度": (c.score * 100.0).round() / 100.0,
                    "词分": (c.kw * 100.0).round() / 100.0,
                    "向量分": (c.cos * 100.0).round() / 100.0,
                    "原文": preview,
                })
            })
            .collect();

        let mut out = json!({
            "命中": hits,
            "检索": if q_vec.is_some() { "词 + 向量" } else { "纯词(向量不可用)" },
            "提示": "按原文回答,并告诉学生是出自《来源》这份资料"
        });
        if kw_max == 0.0 && cos_hi < 0.42 {
            out["提醒"] = json!(format!(
                "相关度很低(词没命中,语义只有 {:.2}):这份资料多半没讲到,如实告诉学生,别硬引",
                cos_hi
            ));
        }
        out
    }

    async fn embed_texts(&self, texts: &[String]) -> Option<Vec<Vec<f32>>> {
        if self.glm_api_key.is_empty() || texts.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(texts.len());
        for batch in texts.chunks(16) {
            let body = json!({
                "model": self.embed_model,
                "input": batch,
            });
            let resp = self
                .http
                .post(EMBED_URL)
                .bearer_auth(&self.glm_api_key)
                .json(&body)
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let v: Value = resp.json().await.ok()?;
            let mut rows = v["data"].as_array()?.clone();
            rows.sort_by_key(|r| r["index"].as_u64().unwrap_or(0));
            for row in rows {
                let emb: Vec<f32> = row["embedding"]
                    .as_array()?
                    .iter()
                    .filter_map(|x| x.as_f64().map(|f| f as f32))
                    .collect();
                out.push(emb);
            }
        }
        Some(out)
    }

    async fn extract_text(&self, path: &Path) -> Result<String> {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        match ext.as_str() {
            "txt" | "md" | "csv" | "json" | "py" | "log" | "yaml" | "yml" => {
                let bytes = std::fs::read(path)?;
                Ok(String::from_utf8_lossy(&bytes).into_owned())
            }
            "docx" => {
                let p = path.to_path_buf();
                tokio::task::spawn_blocking(move || extract_docx(&p)).await?
            }
            "pdf" => {
                let p = path.to_path_buf();
                tokio::task::spawn_blocking(move || extract_pdf(&p)).await?
            }
            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" => {
                self.vision
                    .ask_file(
                        path,
                        "把这张图的内容读出来:标题、坐标轴、曲线形状、表格和所有数值。",
                    )
                    .await
            }
            _ => Err(anyhow!(
                "不支持的文件类型 .{ext}:支持 文本/md/docx/pdf/图片"
            )),
        }
    }

    pub fn tool_schemas() -> Vec<Value> {
        vec![
            tool_schema(
                "learn_file",
                "学习一份资料:学生拖文件进对话小窗、说'我拖进收件箱了'、或给你一个文件路径(如课件、Zemax 手册章节、教材 PDF、截图)时调用,path 填完整路径。学会后就能按它讲课。",
                json!({
                    "path": { "type": "string", "description": "文件完整路径" }
                }),
                &["path"],
            ),
            tool_schema(
                "list_knowledge",
                "看学过哪些资料,顺便把收件箱里新拖进来的文件学掉。学生问'你学过什么资料''我拖的文件学会了吗'时调用。",
                json!({}),
                &[],
            ),
            tool_schema(
                "ask_knowledge",
                "在学过的资料里检索:学生问'你给我的那份资料里怎么说…''按课件第X节…',或你讲课要引原文时调用。返回最相关的原文块和来源;没命中就如实说,别编。",
                json!({
                    "question": { "type": "string", "description": "要查的问题或关键词" },
                    "top": { "type": "integer", "description": "返回几块,默认 3" }
                }),
                &["question"],
            ),
        ]
    }
}

fn extract_docx(path: &Path) -> Result<String> {
    let file = std::fs::File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut xml_file = archive.by_name("word/document.xml")?;
    let mut xml = String::new();
    xml_file.read_to_string(&mut xml)?;
    let with_nl = xml.replace("</w:p>", "\n");
    Ok(RE_XML_TAG.replace_all(&with_nl, "").into_owned())
}

fn extract_pdf(path: &Path) -> Result<String> {
    let text = pdf_extract::extract_text(path)
        .map_err(|e| anyhow!("PDF 解析失败: {e}"))?;
    if text.trim().is_empty() {
        return Err(anyhow!(
            "这份 PDF 抽不出文字:是扫描件。把关键页截图拖进来,我改用眼睛看"
        ));
    }
    Ok(text)
}

fn file_mtime(path: &Path) -> Option<f64> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(dur.as_secs_f64())
}

fn slug(s: &str) -> String {
    let rep = RE_SLUG.replace_all(s, "_");
    let trimmed = rep.trim_matches('_');
    let out: String = trimmed.chars().take(60).collect();
    if out.is_empty() {
        "doc".to_string()
    } else {
        out
    }
}

pub fn extract_terms(text: &str) -> Vec<String> {
    let mut set: HashSet<String> = HashSet::new();
    for w in JIEBA.cut(text, false) {
        let trimmed = w.trim();
        if trimmed.chars().count() >= 2 {
            set.insert(trimmed.to_lowercase());
        }
    }
    let mut out: Vec<String> = set.into_iter().collect();
    out.sort();
    out
}

fn split_chunks(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    for para in RE_BLANK_PARA.split(text) {
        let para = para.trim();
        if para.is_empty() {
            continue;
        }
        if !cur.is_empty() && cur.chars().count() + para.chars().count() > CHUNK_CHARS {
            parts.push(std::mem::take(&mut cur));
            cur = para.to_string();
        } else {
            if !cur.is_empty() {
                cur.push('\n');
            }
            cur.push_str(para);
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

fn extract_headings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines().take(400) {
        let s = line
            .trim()
            .trim_matches(&['#', '*', ' '][..])
            .trim_end_matches(&['。', ',', '.', ':', '：'][..]);
        let len = s.chars().count();
        if (4..=40).contains(&len) && !RE_FLOAT_NUM.is_match(s) && !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
        if out.len() >= 12 {
            break;
        }
    }
    out
}

pub fn quantize_vec_int8(vec: &[f32]) -> Vec<i8> {
    let norm = vec.iter().map(|&x| x * x).sum::<f32>().sqrt();
    vec.iter()
        .map(|&x| {
            let n = if norm > 0.0 { x / norm } else { x };
            (n * 127.0).round().clamp(-127.0, 127.0) as i8
        })
        .collect()
}

pub fn encode_vec_int8_b64(vec: &[f32]) -> String {
    let q = quantize_vec_int8(vec);
    let bytes: Vec<u8> = q.into_iter().map(|v| v as u8).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn decode_chunk_vec(c: &KnowledgeChunk) -> Option<Vec<i8>> {
    if let Some(b64) = &c.q {
        let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
        return Some(raw.into_iter().map(|b| b as i8).collect());
    }
    if let Some(v) = &c.vec {
        return Some(quantize_vec_int8(v));
    }
    None
}

pub fn int8_dot_cos(a: &[i8], b: &[i8]) -> f64 {
    let dot: i64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| (x as i64) * (y as i64))
        .sum();
    (dot as f64) / (127.0 * 127.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[tokio::test]
    async fn test_knowledge_docx_md_and_hybrid_search() {
        let tmp = std::env::temp_dir().join(format!("vt_rs_kb_{}", uuid::Uuid::new_v4()));
        let kb_dir = tmp.join("knowledge");
        std::fs::create_dir_all(&kb_dir).unwrap();

        let cfg_dummy = AppConfig::load().unwrap();
        let vision = VisionClient::new(&cfg_dummy);
        let kb = KnowledgeBase::new_offline(kb_dir.clone(), vision);

        // Create a real docx
        let docx_path = tmp.join("消色差入门.docx");
        {
            let f = std::fs::File::create(&docx_path).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("word/document.xml", opts).unwrap();
            z.write_all(
                b"<w:document><w:body><w:p><w:r><w:t>\xe6\xb6\x88\xe8\x89\xb2\xe5\xb7\xae\xe5\x8f\x8c\xe8\x83\xb6\xe5\x90\x88\xe9\x80\x8f\xe9\x95\x9c</w:t></w:r></w:p>\
                  <w:p><w:r><w:t>\xe7\x94\xa8\xe5\x86\x95\xe7\x89\x8c\xe7\x8e\xbb\xe7\x92\x83\xe5\x92\x8c\xe7\x81\xab\xe7\x9f\xb3\xe7\x8e\xbb\xe7\x92\x83\xe9\x85\x8d\xe5\xaf\xb9,\xe9\x98\xbf\xe8\xb4\x9d\xe6\x95\xb0\xe4\xb8\x80\xe9\xab\x98\xe4\xb8\x80\xe4\xbd\x8e,\xe6\x8a\x8a\xe8\xbd\xb4\xe5\x90\x91\xe8\x89\xb2\xe5\xb7\xae\xe5\x8e\x8b\xe5\x88\xb0\xe6\x8e\xa5\xe8\xbf\x91\xe9\x9b\xb6\xe3\x80\x82</w:t></w:r></w:p></w:body></w:document>"
            ).unwrap();
            z.finish().unwrap();
        }
        let md_path = tmp.join("牛顿望远镜.md");
        std::fs::write(
            &md_path,
            "# 牛顿望远镜\n\n反射镜没有色差,主镜是抛物面。\n\n副镜是平面,45 度折光。\n",
        )
        .unwrap();

        let r1 = kb.learn(&docx_path.display().to_string()).await;
        assert_eq!(r1["ok"], true, "r1={r1}");
        let r2 = kb.learn(&md_path.display().to_string()).await;
        assert_eq!(r2["ok"], true, "r2={r2}");

        // Second learn recognizes unchanged file
        let r1_again = kb.learn(&docx_path.display().to_string()).await;
        assert!(r1_again.get("已学过").is_some());

        let hit = kb.query("火石玻璃配对压色差", 3).await;
        assert_eq!(hit["命中"][0]["来源"], "消色差入门");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
