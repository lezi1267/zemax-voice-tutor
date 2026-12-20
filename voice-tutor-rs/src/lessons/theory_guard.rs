use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

/// Minimum spoken characters before a theory lesson (101~199) can be marked finished.
pub const ENOUGH_CHARS: usize = 600;

struct Entry {
    _at: Instant,
    chars: usize,
}

#[derive(Clone, Default)]
pub struct TheoryGuard {
    pending: Arc<Mutex<HashMap<i32, Entry>>>,
}

impl TheoryGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_theory(n: i32) -> bool {
        (101..=199).contains(&n)
    }

    pub fn mark_read(&self, n: i32) {
        if !Self::is_theory(n) {
            return;
        }
        let mut g = self.pending.lock();
        if let Some(cur) = g.get(&n) {
            if cur.chars >= ENOUGH_CHARS {
                return;
            }
        }
        g.insert(
            n,
            Entry {
                _at: Instant::now(),
                chars: 0,
            },
        );
    }

    pub fn add_spoken(&self, text: &str) {
        let len = text.trim().chars().count();
        if len == 0 {
            return;
        }
        let mut g = self.pending.lock();
        for st in g.values_mut() {
            st.chars += len;
        }
    }

    pub fn allow_finish(&self, n: i32) -> Result<(), String> {
        if !Self::is_theory(n) {
            return Ok(());
        }
        let mut g = self.pending.lock();
        let Some(st) = g.get(&n) else {
            return Ok(());
        };
        if st.chars >= ENOUGH_CHARS {
            g.remove(&n);
            return Ok(());
        }
        Err(format!(
            "第{n}课你还没有讲。刚才只读了课件,一个字都没讲给学生听,所以这次不能记进度。\
             现在立刻把课件内容讲出来:用自己的话,从头讲到尾,分段说,不提问不口试。\
             讲完再调 finish_lesson。"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_theory_guard_blocks_until_enough_spoken() {
        let g = TheoryGuard::new();
        g.mark_read(101);
        assert!(g.allow_finish(101).is_err());
        g.add_spoken(&"光".repeat(300));
        assert!(g.allow_finish(101).is_err());
        g.add_spoken(&"学".repeat(310));
        assert!(g.allow_finish(101).is_ok());
        // Non-theory lessons are unaffected
        assert!(g.allow_finish(1).is_ok());
    }
}
