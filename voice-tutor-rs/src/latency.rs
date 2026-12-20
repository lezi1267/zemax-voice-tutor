use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use tracing::info;

#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct LatencySnapshot {
    pub turn: u64,
    pub source: String,
    pub stt_ms: Option<f64>,
    pub first_text_ms: Option<f64>,
    pub first_audio_ms: Option<f64>,
    pub playback_started_ms: Option<f64>,
    pub tool_ms: Option<f64>,
}

struct Inner {
    turn: u64,
    start: Option<Instant>,
    source: String,
    marks: HashMap<String, f64>,
    tool_starts: HashMap<String, Instant>,
    snapshot: LatencySnapshot,
}

#[derive(Clone)]
pub struct LatencyTracker {
    inner: Arc<Mutex<Inner>>,
}

impl Default for LatencyTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl LatencyTracker {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                turn: 0,
                start: None,
                source: String::new(),
                marks: HashMap::new(),
                tool_starts: HashMap::new(),
                snapshot: LatencySnapshot::default(),
            })),
        }
    }

    pub fn begin(&self, source: &str) {
        let mut g = self.inner.lock();
        g.turn += 1;
        g.start = Some(Instant::now());
        g.source = source.to_string();
        g.marks.clear();
        g.tool_starts.clear();
        g.snapshot = LatencySnapshot {
            turn: g.turn,
            source: g.source.clone(),
            ..Default::default()
        };
    }

    pub fn clear_pending(&self) {
        let mut g = self.inner.lock();
        g.start = None;
    }

    pub fn mark(&self, stage: &str) {
        let mut g = self.inner.lock();
        let Some(start) = g.start else { return };
        if g.marks.contains_key(stage) {
            return;
        }
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        g.marks.insert(stage.to_string(), elapsed_ms);
        match stage {
            "transcript" => g.snapshot.stt_ms = Some(elapsed_ms),
            "first_text" => g.snapshot.first_text_ms = Some(elapsed_ms),
            "first_audio" => g.snapshot.first_audio_ms = Some(elapsed_ms),
            "playback_started" => g.snapshot.playback_started_ms = Some(elapsed_ms),
            _ => {}
        }
        info!(
            "LATENCY turn={} stage={} elapsed_ms={:.1}",
            g.turn, stage, elapsed_ms
        );
    }

    pub fn tool_start(&self, call_id: &str) {
        let mut g = self.inner.lock();
        if g.start.is_some() {
            g.tool_starts.insert(call_id.to_string(), Instant::now());
        }
        drop(g);
        self.mark("tool_started");
    }

    pub fn tool_finish(&self, call_id: &str) {
        let mut g = self.inner.lock();
        if let Some(started) = g.tool_starts.remove(call_id) {
            let dur_ms = started.elapsed().as_secs_f64() * 1000.0;
            g.snapshot.tool_ms = Some(dur_ms);
            info!(
                "LATENCY turn={} stage=tool_duration elapsed_ms={:.1}",
                g.turn, dur_ms
            );
        }
        drop(g);
        self.mark("tool_finished");
    }

    pub fn mark_interrupted(&self) {
        self.mark("interrupted");
        self.clear_pending();
    }

    pub fn snapshot(&self) -> LatencySnapshot {
        self.inner.lock().snapshot.clone()
    }
}
