//! Audio I/O. The backend owns the audio clock and calls the processor once per block.
//!
//! Buffers are planar and flat: channel `c` of a buffer with `frames` frames is
//! `data[c * frames .. (c + 1) * frames]`. No allocation per block.

pub mod buffer;
pub mod hw;
pub mod playback;
pub mod rt;
pub mod sim;
pub mod stats;

use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub use buffer::{AudioBuf, AudioBufMut};
pub use stats::StreamStats;

/// Supported engine sample rates.
pub const SAMPLE_RATES: [u32; 3] = [44_100, 48_000, 96_000];

/// Default block size for a rate: 64 at 44.1/48 kHz, 128 at 96 kHz.
pub fn default_block_size(sample_rate: u32) -> usize {
    if sample_rate > 48_000 {
        128
    } else {
        64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamConfig {
    pub sample_rate: u32,
    pub block_size: usize,
    pub inputs: usize,
    pub outputs: usize,
}

impl StreamConfig {
    pub fn block_period_ns(&self) -> u64 {
        self.block_size as u64 * 1_000_000_000 / self.sample_rate as u64
    }
}

/// Real-time thread settings. `priority` 0 = normal scheduling.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RtConfig {
    /// SCHED_FIFO priority (1-99). 0 = do not change.
    pub priority: i32,
    /// CPU core to pin the audio thread to.
    pub core: Option<usize>,
}

/// Called from the audio thread once per block. Must not allocate, lock, log or make syscalls.
pub trait AudioProcess: Send + 'static {
    fn process(&mut self, input: AudioBuf<'_>, output: AudioBufMut<'_>);
}

/// A running stream. Dropping it stops the audio thread.
pub trait RunningStream: Send {
    fn stats(&self) -> Arc<StreamStats>;
    fn stop(self: Box<Self>);
}

/// An audio backend: `sim`, `dante` or `alsa`.
pub trait AudioBackend: Send {
    fn name(&self) -> &'static str;
    fn start(
        self: Box<Self>,
        cfg: StreamConfig,
        rt: RtConfig,
        process: Box<dyn AudioProcess>,
    ) -> anyhow::Result<Box<dyn RunningStream>>;
}
