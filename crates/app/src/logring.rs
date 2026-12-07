//! Logger: env_logger to stderr (journald) plus the last lines in memory for the web UI.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const KEEP: usize = 500;

#[derive(Default)]
pub struct LogRing {
    lines: Mutex<VecDeque<String>>,
}

impl LogRing {
    pub fn push(&self, s: String) {
        let mut l = self.lines.lock().unwrap();
        if l.len() >= KEEP {
            l.pop_front();
        }
        l.push_back(s);
    }

    pub fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().iter().cloned().collect()
    }
}

struct Tee {
    inner: env_logger::Logger,
    ring: Arc<LogRing>,
}

impl log::Log for Tee {
    fn enabled(&self, m: &log::Metadata) -> bool {
        self.inner.enabled(m)
    }

    fn log(&self, r: &log::Record) {
        if !self.inner.matches(r) {
            return;
        }
        self.inner.log(r);
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (h, m, s) = ((t / 3600) % 24, (t / 60) % 60, t % 60);
        self.ring.push(format!(
            "{h:02}:{m:02}:{s:02}Z {:<5} {}: {}",
            r.level(),
            r.target(),
            r.args()
        ));
    }

    fn flush(&self) {
        self.inner.flush();
    }
}

/// Installs the logger (RUST_LOG, default "info"). Returns the in-memory ring.
pub fn init() -> Arc<LogRing> {
    let inner =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).build();
    let level = inner.filter();
    let ring = Arc::new(LogRing::default());
    if log::set_boxed_logger(Box::new(Tee {
        inner,
        ring: ring.clone(),
    }))
    .is_ok()
    {
        log::set_max_level(level);
    }
    ring
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_lines() {
        let r = LogRing::default();
        for i in 0..KEEP + 10 {
            r.push(i.to_string());
        }
        let l = r.lines();
        assert_eq!(l.len(), KEEP);
        assert_eq!(l[0], "10");
    }
}
