//! Monitor media for the remote role: UDP packets, meter frames, meter-proxy noise, Opus
//! (or PCM16 off Linux) audio, jitter buffer, resampling and bandwidth modes.

pub mod bench;
pub mod codec;
pub mod jitter;
pub mod meters;
pub mod mode;
pub mod packet;
pub mod proxy;
pub mod remote;
pub mod resample;
pub mod site;

/// Media sample rate (Opus native rate).
pub const RATE: u32 = 48_000;
/// 20 ms frames.
pub const FRAME: usize = 960;
