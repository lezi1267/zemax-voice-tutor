use once_cell::sync::Lazy;
use regex::Regex;

use crate::config::TtsAggregation;

static RE_BOLD: Lazy<Regex> = Lazy::new(|| Regex::new(r"\*\*").unwrap());
static RE_STAR: Lazy<Regex> = Lazy::new(|| Regex::new(r"\*").unwrap());
static RE_TICK: Lazy<Regex> = Lazy::new(|| Regex::new(r"`").unwrap());
static RE_HEADING: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?m)^#{1,6}\s*").unwrap());
static RE_BULLET: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?m)^\s*[-•]\s+").unwrap());
static RE_UM: Lazy<Regex> = Lazy::new(|| Regex::new(r"[µμ]m").unwrap());
static RE_MULTI_NL: Lazy<Regex> = Lazy::new(|| Regex::new(r"\n{3,}").unwrap());

fn is_emoji_or_vs(c: char) -> bool {
    let u = c as u32;
    (0x1F000..=0x1FAFF).contains(&u)
        || (0x2600..=0x27BF).contains(&u)
        || (0x2B00..=0x2BFF).contains(&u)
        || u == 0xFE0F
        || u == 0x200D
}

/// Strip markdown, emoji, and convert optical math symbols into speakable Chinese for TTS.
pub fn plain_for_tts(text: &str) -> String {
    let s = RE_BOLD.replace_all(text, "");
    let s = RE_STAR.replace_all(&s, "");
    let s = RE_TICK.replace_all(&s, "");
    let s = RE_HEADING.replace_all(&s, "");
    let s = RE_BULLET.replace_all(&s, "");
    let s = RE_UM.replace_all(&s, "微米");
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if is_emoji_or_vs(c) {
            continue;
        }
        match c {
            '→' => out.push_str("到"),
            '≈' => out.push_str("约等于"),
            '±' => out.push_str("正负"),
            '×' => out.push_str("乘以"),
            '∞' => out.push_str("无穷大"),
            '∝' => out.push_str("正比于"),
            _ => out.push(c),
        }
    }
    out
}

/// Clean markdown clutter for chat window display while keeping readable structure.
pub fn tidy_for_display(text: &str) -> String {
    let s = RE_BOLD.replace_all(text, "");
    let s = RE_HEADING.replace_all(&s, "");
    let s = RE_BULLET.replace_all(&s, "· ");
    let s = RE_TICK.replace_all(&s, "");
    RE_MULTI_NL.replace_all(&s, "\n\n").trim().to_string()
}

/// Streaming clause/sentence chunker that balances ultra-low TTFA with natural prosody.
///
/// - In `Clause` mode (default): emits the *first* clause quickly on comma/semicolon/colon once
///   >= 10 chars, then switches to natural sentence boundaries (`。！？!?；;\n`) so TTS sounds
///   smooth while cutting Time-To-First-Audio dramatically.
/// - In `Sentence` mode: strictly buffers until sentence-ending punctuation.
/// - In `Token` mode: flushes short phrases (>= 6 chars on punctuation or >= 18 chars).
pub struct StreamingChunker {
    mode: TtsAggregation,
    buf: String,
    emitted_count: usize,
}

impl StreamingChunker {
    pub fn new(mode: TtsAggregation) -> Self {
        Self {
            mode,
            buf: String::new(),
            emitted_count: 0,
        }
    }

    pub fn push(&mut self, delta: &str) -> Vec<String> {
        self.buf.push_str(delta);
        let mut ready = Vec::new();

        loop {
            let cut = self.find_cut_point();
            match cut {
                Some(byte_idx) => {
                    let chunk = self.buf[..byte_idx].trim().to_string();
                    self.buf.drain(..byte_idx);
                    if !chunk.is_empty() {
                        self.emitted_count += 1;
                        ready.push(chunk);
                    }
                }
                None => break,
            }
        }
        ready
    }

    pub fn flush(&mut self) -> Option<String> {
        let rest = self.buf.trim().to_string();
        self.buf.clear();
        if rest.is_empty() {
            None
        } else {
            self.emitted_count += 1;
            Some(rest)
        }
    }

    fn find_cut_point(&self) -> Option<usize> {
        let char_count = self.buf.chars().count();
        let is_first = self.emitted_count == 0;

        let mut seen_chars = 0usize;
        for (idx, ch) in self.buf.char_indices() {
            seen_chars += 1;
            let end_byte = idx + ch.len_utf8();

            let is_sentence_end = matches!(ch, '。' | '！' | '？' | '!' | '?' | '；' | ';' | '\n');
            let is_clause_end = matches!(ch, '，' | ',' | '、' | '：' | ':' | '…');

            // Avoid splitting decimal numbers like 0.4861 or 3.14 on '.'
            let is_ascii_period_end = ch == '.'
                && self.buf[end_byte..]
                    .chars()
                    .next()
                    .map(|next| next.is_whitespace() || next == '\n')
                    .unwrap_or(false);

            match self.mode {
                TtsAggregation::Sentence => {
                    if (is_sentence_end || is_ascii_period_end) && seen_chars >= 6 {
                        return Some(end_byte);
                    }
                    if seen_chars >= 110 && is_clause_end {
                        return Some(end_byte);
                    }
                }
                TtsAggregation::Clause => {
                    if is_first {
                        if (is_sentence_end || is_ascii_period_end) && seen_chars >= 4 {
                            return Some(end_byte);
                        }
                        if is_clause_end && seen_chars >= 10 {
                            return Some(end_byte);
                        }
                    } else {
                        if (is_sentence_end || is_ascii_period_end) && seen_chars >= 4 {
                            return Some(end_byte);
                        }
                        if is_clause_end && seen_chars >= 45 {
                            return Some(end_byte);
                        }
                    }
                }
                TtsAggregation::Token => {
                    if (is_sentence_end || is_clause_end || is_ascii_period_end) && seen_chars >= 6
                    {
                        return Some(end_byte);
                    }
                    if seen_chars >= 20 {
                        return Some(end_byte);
                    }
                }
            }
        }

        // Hard cap so runaway punctuation-free text still streams smoothly
        if char_count >= 140 {
            if let Some((idx, ch)) = self.buf.char_indices().nth(120) {
                return Some(idx + ch.len_utf8());
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plain_for_tts_strips_md_emoji_and_math() {
        let raw = "## **第1步**\n- 孔径改成 20µm → 约≈10±1×2∞∝ 😊";
        let got = plain_for_tts(raw);
        assert!(!got.contains("**"));
        assert!(!got.contains("##"));
        assert!(!got.contains('😊'));
        assert!(got.contains("20微米"));
        assert!(got.contains("到"));
        assert!(got.contains("约等于"));
        assert!(got.contains("正负"));
        assert!(got.contains("乘以"));
        assert!(got.contains("无穷大"));
        assert!(got.contains("正比于"));
    }

    #[test]
    fn test_clause_chunker_fast_first_chunk_then_sentences() {
        let mut c = StreamingChunker::new(TtsAggregation::Clause);
        let a = c.push("好的，我们先把前表面半径改成一百，然后看点列图变化。");
        assert_eq!(a.len(), 2);
        assert_eq!(a[0], "好的，我们先把前表面半径改成一百，");
        assert_eq!(a[1], "然后看点列图变化。");
    }

    #[test]
    fn test_chunker_does_not_split_decimal() {
        let mut c = StreamingChunker::new(TtsAggregation::Sentence);
        let a = c.push("请把波长设为 0.4861 微米。");
        assert_eq!(a, vec!["请把波长设为 0.4861 微米。"]);
    }
}
