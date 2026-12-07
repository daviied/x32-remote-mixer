//! `x32rm bench`: runs the full graph offline and measures block time.

use std::time::Instant;

use audio::{AudioBuf, AudioBufMut, AudioProcess};

use crate::graph::{Graph, Param};
use crate::io::IoProfile;
use crate::BUSES;

#[derive(Clone, Copy, Debug)]
pub struct BenchResult {
    pub profile: IoProfile,
    pub sample_rate: u32,
    pub block_size: usize,
    pub blocks: usize,
    pub period_ns: u64,
    pub mean_ns: u64,
    pub p99_ns: u64,
    pub max_ns: u64,
}

impl BenchResult {
    pub fn load_mean_pct(&self) -> f64 {
        self.mean_ns as f64 * 100.0 / self.period_ns as f64
    }
    pub fn load_p99_pct(&self) -> f64 {
        self.p99_ns as f64 * 100.0 / self.period_ns as f64
    }
}

/// Runs `seconds` of audio through a graph with every feature on: all sends, mono, pan,
/// two soloed channels, and one fader moving every block (smoothers busy).
pub fn run(profile: IoProfile, sample_rate: u32, block: usize, seconds: f64) -> BenchResult {
    dsp::denormal::flush_to_zero();
    let (mut g, mut ctl) = Graph::new(profile, sample_rate, block);
    let n_in = profile.inputs();
    let n_out = profile.outputs();
    for ch in 0..n_in as u8 {
        let _ = ctl.params.push(Param::Pan {
            ch,
            pan: (ch as f32 / n_in as f32) * 2.0 - 1.0,
        });
        let _ = ctl.params.push(Param::MonoLevel { ch, gain: 0.5 });
        for bus in 0..BUSES as u8 {
            let _ = ctl.params.push(Param::Send {
                ch,
                bus,
                gain: 0.25,
            });
        }
        // Drain while filling so the queue never overflows.
        g.process(
            AudioBuf::new(&vec![0.0; n_in * block], n_in, block),
            AudioBufMut::new(&mut vec![0.0; n_out * block], n_out, block),
        );
    }
    let _ = ctl.params.push(Param::Solo { ch: 0, on: true });
    let _ = ctl.params.push(Param::Solo { ch: 1, on: true });

    let mut rng = 0x9E37_79B9u32;
    let input: Vec<f32> = (0..n_in * block)
        .map(|_| {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            (rng as f32 / u32::MAX as f32 - 0.5) * 0.5
        })
        .collect();
    let mut output = vec![0.0; n_out * block];
    let blocks = ((seconds * sample_rate as f64) / block as f64)
        .ceil()
        .max(1.0) as usize;
    let mut times = Vec::with_capacity(blocks);
    for k in 0..blocks {
        let _ = ctl.params.push(Param::Fader {
            ch: (k % n_in) as u8,
            gain: if k % 2 == 0 { 0.5 } else { 1.0 },
        });
        while ctl.meters.pop().is_ok() {}
        let t0 = Instant::now();
        g.process(
            AudioBuf::new(&input, n_in, block),
            AudioBufMut::new(&mut output, n_out, block),
        );
        times.push(t0.elapsed().as_nanos() as u64);
    }
    std::hint::black_box(&output);
    times.sort_unstable();
    let mean = times.iter().sum::<u64>() / times.len() as u64;
    let p99 = times[((times.len() as f64 * 0.99) as usize).min(times.len() - 1)];
    BenchResult {
        profile,
        sample_rate,
        block_size: block,
        blocks,
        period_ns: block as u64 * 1_000_000_000 / sample_rate as u64,
        mean_ns: mean,
        p99_ns: p99,
        max_ns: *times.last().unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bench_runs() {
        let r = run(IoProfile::In32Out2, 48_000, 64, 0.05);
        assert_eq!(r.blocks, 38);
        assert!(r.mean_ns > 0 && r.p99_ns >= r.mean_ns.min(r.p99_ns) && r.max_ns >= r.p99_ns);
    }
}
