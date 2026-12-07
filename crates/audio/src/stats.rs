//! Lock-free stream statistics, written by the audio thread and read by the web UI.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[derive(Default, Debug)]
pub struct StreamStats {
    pub running: AtomicBool,
    pub blocks: AtomicU64,
    pub xruns: AtomicU64,
    /// Process time of the last block, ns.
    pub last_ns: AtomicU64,
    /// Max process time since the last `take_max`, ns.
    pub max_ns: AtomicU64,
    /// Exponential average of process time / block period, in 1/10000 (0.01 %).
    pub load_e4: AtomicU64,
    pub block_period_ns: AtomicU64,
}

impl StreamStats {
    /// Called by the audio thread after each block.
    #[inline]
    pub fn record(&self, process_ns: u64) {
        self.blocks.fetch_add(1, Relaxed);
        self.last_ns.store(process_ns, Relaxed);
        self.max_ns.fetch_max(process_ns, Relaxed);
        let period = self.block_period_ns.load(Relaxed).max(1);
        let inst = process_ns.saturating_mul(10_000) / period;
        let old = self.load_e4.load(Relaxed);
        // alpha = 1/64
        self.load_e4.store((old * 63 + inst) / 64, Relaxed);
    }

    pub fn load_percent(&self) -> f64 {
        self.load_e4.load(Relaxed) as f64 / 100.0
    }

    pub fn take_max_ns(&self) -> u64 {
        self.max_ns.swap(0, Relaxed)
    }
}
