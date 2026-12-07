//! `sim` backend: test tones, pink noise or WAV file playback on a simulated sample clock.
//! For x86 development, CI and X32-Edit tests. No audio hardware needed.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::{
    AudioBackend, AudioBuf, AudioBufMut, AudioProcess, RtConfig, RunningStream, StreamConfig,
    StreamStats,
};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SimSource {
    /// One sine per channel, a semitone apart from 110 Hz.
    #[default]
    Tones,
    Pink,
    Silence,
    /// Loop a WAV file. File channel `c % n` feeds input `c`.
    File,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SimConfig {
    pub source: SimSource,
    pub file: Option<PathBuf>,
    /// Level of tones and noise, dBFS RMS.
    pub level_db: f32,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            source: SimSource::Tones,
            file: None,
            level_db: -18.0,
        }
    }
}

/// Scales the pink filter output to unit RMS (measured).
const PINK_NORM: f32 = 0.553;

/// Input signal generator. Allocates only in `new`.
pub struct Generator {
    source: SimSource,
    gain: f32,
    phase: Vec<f64>,
    inc: Vec<f64>,
    pink: Vec<[f32; 7]>,
    rng: u32,
    file: Vec<Vec<f32>>,
    file_pos: usize,
}

impl Generator {
    pub fn new(sim: &SimConfig, cfg: &StreamConfig) -> anyhow::Result<Self> {
        let n = cfg.inputs;
        let inc = (0..n)
            .map(|c| 110.0 * 2f64.powf(c as f64 / 12.0) / cfg.sample_rate as f64)
            .collect();
        let mut file = Vec::new();
        if sim.source == SimSource::File {
            let path = sim
                .file
                .as_ref()
                .context("sim.source = file needs sim.file")?;
            file = load_wav(path)?;
            anyhow::ensure!(!file.is_empty() && !file[0].is_empty(), "WAV file is empty");
        }
        Ok(Self {
            source: sim.source,
            gain: dsp::gain::db_to_lin(sim.level_db),
            phase: vec![0.0; n],
            inc,
            pink: vec![[0.0; 7]; n],
            rng: 0x1234_5678,
            file,
            file_pos: 0,
        })
    }

    #[inline]
    fn white(&mut self) -> f32 {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    pub fn fill(&mut self, out: &mut AudioBufMut<'_>) {
        let frames = out.frames();
        match self.source {
            SimSource::Silence => out.fill(0.0),
            SimSource::Tones => {
                // Sine RMS = peak / sqrt(2).
                let peak = self.gain * std::f32::consts::SQRT_2;
                for c in 0..out.channels() {
                    let (mut ph, inc) = (self.phase[c], self.inc[c]);
                    for s in out.channel_mut(c) {
                        *s = (ph * std::f64::consts::TAU).sin() as f32 * peak;
                        ph += inc;
                        if ph >= 1.0 {
                            ph -= 1.0;
                        }
                    }
                    self.phase[c] = ph;
                }
            }
            SimSource::Pink => {
                for c in 0..out.channels() {
                    for i in 0..frames {
                        let w = self.white();
                        let b = &mut self.pink[c];
                        // Paul Kellet's refined pink filter (public domain).
                        b[0] = 0.99886 * b[0] + w * 0.0555179;
                        b[1] = 0.99332 * b[1] + w * 0.0750759;
                        b[2] = 0.96900 * b[2] + w * 0.153852;
                        b[3] = 0.86650 * b[3] + w * 0.3104856;
                        b[4] = 0.55000 * b[4] + w * 0.5329522;
                        b[5] = -0.7616 * b[5] - w * 0.0168980;
                        let p = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
                        b[6] = w * 0.115926;
                        out.channel_mut(c)[i] = p * PINK_NORM * self.gain;
                    }
                }
            }
            SimSource::File => {
                let len = self.file[0].len();
                let nch = self.file.len();
                for c in 0..out.channels() {
                    let src = &self.file[c % nch];
                    let mut pos = self.file_pos;
                    for s in out.channel_mut(c) {
                        *s = src[pos];
                        pos += 1;
                        if pos == len {
                            pos = 0;
                        }
                    }
                }
                self.file_pos = (self.file_pos + frames) % len;
            }
        }
    }
}

/// Reads a WAV file (int or float) as one `Vec` per channel.
pub fn load_wav(path: &std::path::Path) -> anyhow::Result<Vec<Vec<f32>>> {
    let mut r = hound::WavReader::open(path).with_context(|| format!("open {}", path.display()))?;
    let spec = r.spec();
    let nch = spec.channels as usize;
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()?
        }
    };
    let mut ch = vec![Vec::with_capacity(samples.len() / nch); nch];
    for (i, s) in samples.into_iter().enumerate() {
        ch[i % nch].push(s);
    }
    Ok(ch)
}

/// Buffers and generator for one stream. Shared by the threaded backend and `render`.
struct Core {
    cfg: StreamConfig,
    gen: Generator,
    input: Vec<f32>,
    output: Vec<f32>,
    process: Box<dyn AudioProcess>,
}

impl Core {
    fn new(
        sim: &SimConfig,
        cfg: StreamConfig,
        process: Box<dyn AudioProcess>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            gen: Generator::new(sim, &cfg)?,
            input: vec![0.0; cfg.inputs * cfg.block_size],
            output: vec![0.0; cfg.outputs * cfg.block_size],
            cfg,
            process,
        })
    }

    #[inline]
    fn block(&mut self) {
        let (n, b) = (self.cfg.inputs, self.cfg.block_size);
        self.gen.fill(&mut AudioBufMut::new(&mut self.input, n, b));
        self.process.process(
            AudioBuf::new(&self.input, n, b),
            AudioBufMut::new(&mut self.output, self.cfg.outputs, b),
        );
    }
}

/// Runs `blocks` blocks with no clock and returns the processor and the last output block.
/// For tests and offline checks.
pub fn render(
    sim: &SimConfig,
    cfg: StreamConfig,
    process: Box<dyn AudioProcess>,
    blocks: usize,
) -> anyhow::Result<(Box<dyn AudioProcess>, Vec<f32>)> {
    let mut core = Core::new(sim, cfg, process)?;
    for _ in 0..blocks {
        core.block();
    }
    Ok((core.process, core.output))
}

pub struct SimBackend {
    pub sim: SimConfig,
}

struct SimStream {
    stop: Arc<AtomicBool>,
    stats: Arc<StreamStats>,
    thread: Option<JoinHandle<()>>,
}

impl RunningStream for SimStream {
    fn stats(&self) -> Arc<StreamStats> {
        self.stats.clone()
    }
    fn stop(mut self: Box<Self>) {
        self.halt();
    }
}

impl SimStream {
    fn halt(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for SimStream {
    fn drop(&mut self) {
        self.halt();
    }
}

impl AudioBackend for SimBackend {
    fn name(&self) -> &'static str {
        "sim"
    }

    fn start(
        self: Box<Self>,
        cfg: StreamConfig,
        rt: RtConfig,
        process: Box<dyn AudioProcess>,
    ) -> anyhow::Result<Box<dyn RunningStream>> {
        let mut core = Core::new(&self.sim, cfg, process)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(StreamStats::default());
        stats
            .block_period_ns
            .store(cfg.block_period_ns(), Ordering::Relaxed);
        let (stop2, stats2) = (stop.clone(), stats.clone());
        let thread = std::thread::Builder::new()
            .name("x32rm-sim-audio".into())
            .spawn(move || {
                for w in crate::rt::setup_audio_thread(&rt) {
                    log::warn!("sim audio thread: {w}");
                }
                stats2.running.store(true, Ordering::Relaxed);
                let period = Duration::from_nanos(cfg.block_period_ns());
                let mut start = Instant::now();
                let mut frames: u64 = 0;
                while !stop2.load(Ordering::Relaxed) {
                    let t0 = Instant::now();
                    core.block();
                    stats2.record(t0.elapsed().as_nanos() as u64);
                    frames += cfg.block_size as u64;
                    // Simulated hardware clock: block k is due at start + k * block / rate.
                    let due = start
                        + Duration::from_nanos(frames * 1_000_000_000 / cfg.sample_rate as u64);
                    let now = Instant::now();
                    if now > due + period {
                        stats2.xruns.fetch_add(1, Ordering::Relaxed);
                        start = now
                            - Duration::from_nanos(frames * 1_000_000_000 / cfg.sample_rate as u64);
                    } else if due > now {
                        std::thread::sleep(due - now);
                    }
                }
                stats2.running.store(false, Ordering::Relaxed);
            })?;
        Ok(Box::new(SimStream {
            stop,
            stats,
            thread: Some(thread),
        }))
    }
}

/// Writes channels as a 32-bit float WAV file.
pub fn write_wav(path: &std::path::Path, ch: &[Vec<f32>], rate: u32) -> anyhow::Result<()> {
    let spec = hound::WavSpec {
        channels: ch.len() as u16,
        sample_rate: rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec)
        .with_context(|| format!("create {}", path.display()))?;
    let n = ch.iter().map(Vec::len).max().unwrap_or(0);
    for i in 0..n {
        for c in ch {
            w.write_sample(c.get(i).copied().unwrap_or(0.0))?;
        }
    }
    w.finalize()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Copy;
    impl AudioProcess for Copy {
        fn process(&mut self, input: AudioBuf<'_>, mut output: AudioBufMut<'_>) {
            for c in 0..output.channels() {
                output.channel_mut(c).copy_from_slice(input.channel(c));
            }
        }
    }

    fn cfg(n: usize) -> StreamConfig {
        StreamConfig {
            sample_rate: 48_000,
            block_size: 64,
            inputs: n,
            outputs: n,
        }
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn tones_have_requested_level() {
        let sim = SimConfig {
            level_db: -18.0,
            ..Default::default()
        };
        // 0.5 s of channel 0 (110 Hz: many whole periods).
        let c = StreamConfig {
            block_size: 24_000,
            ..cfg(2)
        };
        let (_, out) = render(&sim, c, Box::new(Copy), 1).unwrap();
        let db = dsp::gain::lin_to_db(rms(&out[..24_000]));
        assert!((db + 18.0).abs() < 0.1, "{db}");
    }

    #[test]
    fn pink_level_is_near_target() {
        let sim = SimConfig {
            source: SimSource::Pink,
            level_db: -18.0,
            ..Default::default()
        };
        let c = StreamConfig {
            block_size: 96_000,
            ..cfg(1)
        };
        let (_, out) = render(&sim, c, Box::new(Copy), 1).unwrap();
        let db = dsp::gain::lin_to_db(rms(&out));
        assert!((db + 18.0).abs() < 2.0, "{db}");
    }

    #[test]
    fn file_playback_loops() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..10 {
            w.write_sample(i as f32).unwrap();
            w.write_sample(-(i as f32)).unwrap();
        }
        w.finalize().unwrap();
        let sim = SimConfig {
            source: SimSource::File,
            file: Some(path),
            level_db: 0.0,
        };
        let c = StreamConfig {
            block_size: 16,
            ..cfg(3)
        };
        let (_, out) = render(&sim, c, Box::new(Copy), 1).unwrap();
        assert_eq!(
            &out[..12],
            &[0., 1., 2., 3., 4., 5., 6., 7., 8., 9., 0., 1.]
        );
        assert_eq!(out[16 + 3], -3.0);
        // Channel 2 uses file channel 0.
        assert_eq!(out[32 + 3], 3.0);
    }

    #[test]
    fn threaded_stream_runs_and_stops() {
        let be = Box::new(SimBackend {
            sim: SimConfig::default(),
        });
        let s = be
            .start(cfg(8), RtConfig::default(), Box::new(Copy))
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let st = s.stats();
        let n = st.blocks.load(Ordering::Relaxed);
        // 100 ms = 75 blocks at 48 kHz/64. Allow wide margin for CI.
        assert!(n > 20 && n < 200, "{n}");
        s.stop();
        assert!(!st.running.load(Ordering::Relaxed));
    }
}
