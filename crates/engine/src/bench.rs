//! `x32rm bench`: runs the full graph offline and measures block time.

use std::time::Instant;

use audio::{AudioBuf, AudioBufMut, AudioProcess};

use crate::graph::{Control, Graph, Param, Strip, Workers, MATRICES};
use crate::io::IoProfile;
use crate::strip::{KeyFilt, Tap};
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

/// Every strip feature on: trim, delay, HPF 24 dB, gate, compressor, all EQ bands, pan, mono,
/// all 16 sends (mixed taps), bus/matrix/main dynamics and EQ, all matrix sends, two solos,
/// and one fader moving every block (smoothers busy).
pub fn setup(profile: IoProfile, ctl: &mut Control, g: &mut Graph, block: usize) {
    use dsp::dynamics::{DynSet, GateMode, GateSet};
    use dsp::eq::{BandSet, EqType, HpSlope};
    let n_in = profile.inputs();
    let n_out = profile.outputs();
    let drain = |g: &mut Graph| {
        g.process(
            AudioBuf::new(&vec![0.0; n_in * block], n_in, block),
            AudioBufMut::new(&mut vec![0.0; n_out * block], n_out, block),
        )
    };
    let dynset = DynSet {
        on: true,
        thr: -30.0,
        rms: true,
        ..Default::default()
    };
    let eq = |s: Strip, bands: u8, out: &mut Vec<Param>| {
        for band in 0..bands {
            let set = BandSet {
                kind: EqType::Peq,
                f: 100.0 * (band as f32 + 1.0).powi(2),
                g: 3.0,
                q: 2.0,
            };
            out.push(Param::EqBand {
                strip: s,
                band,
                set,
            });
        }
    };
    for ch in 0..n_in as u8 {
        let s = Strip::Input(ch);
        let mut p = vec![
            Param::Trim { ch, gain: 1.2 },
            Param::Delay {
                ch,
                on: true,
                ms: 5.0,
            },
            Param::Hpf {
                ch,
                on: true,
                slope: HpSlope::Db24,
                f: 80.0,
            },
            Param::Gate {
                ch,
                set: GateSet {
                    on: true,
                    mode: GateMode::Exp3,
                    thr: -60.0,
                    ..Default::default()
                },
                key: 0,
                kf: KeyFilt {
                    on: true,
                    kind: 6,
                    f: 1000.0,
                },
            },
            Param::Dyn {
                strip: s,
                set: dynset,
                pre_eq: false,
                key: 0,
                kf: KeyFilt::default(),
            },
            Param::Pan {
                strip: s,
                pan: (ch as f32 / n_in as f32) * 2.0 - 1.0,
            },
            Param::MonoLevel {
                strip: s,
                gain: 0.5,
            },
        ];
        eq(s, 4, &mut p);
        for bus in 0..BUSES as u8 {
            p.push(Param::Send {
                ch,
                bus,
                gain: 0.25,
                tap: if bus % 2 == 0 { Tap::Post } else { Tap::Pre },
            });
        }
        for x in p {
            let _ = ctl.params.push(x);
        }
        // Drain while filling so the queue never overflows.
        drain(g);
    }
    let outs: Vec<Strip> = (0..BUSES as u8)
        .map(Strip::Bus)
        .chain((0..MATRICES as u8).map(Strip::Mtx))
        .chain([Strip::MainSt, Strip::MainM])
        .collect();
    for s in outs {
        let mut p = vec![Param::Dyn {
            strip: s,
            set: dynset,
            pre_eq: false,
            key: 0,
            kf: KeyFilt::default(),
        }];
        eq(s, 6, &mut p);
        if let Strip::Bus(_) = s {
            p.push(Param::LrOn { strip: s, on: true });
        }
        if !matches!(s, Strip::Mtx(_)) {
            for mtx in 0..MATRICES as u8 {
                p.push(Param::MtxSend {
                    src: s,
                    mtx,
                    l: 0.3,
                    r: 0.3,
                    tap: Tap::Post,
                });
            }
        }
        for x in p {
            let _ = ctl.params.push(x);
        }
        drain(g);
    }
    let _ = ctl.params.push(Param::Solo {
        strip: Strip::Input(0),
        on: true,
        afl: false,
    });
    let _ = ctl.params.push(Param::Solo {
        strip: Strip::Input(1),
        on: true,
        afl: true,
    });
    // FX 1..4 in send mode (two reverbs, delay, chorus) from buses 13..16; returns to main.
    use dsp::fx::{reverb::RevStyle, Kind};
    let kinds = [
        Kind::Reverb(RevStyle::Hall),
        Kind::Reverb(RevStyle::Plate),
        Kind::Delay,
        Kind::Chorus,
    ];
    for (slot, kind) in kinds.into_iter().enumerate() {
        let slot = slot as u8;
        let _ = ctl.params.push(Param::FxType { slot, kind });
        let _ = ctl.params.push(Param::FxSource {
            slot,
            l: 13 + slot,
            r: 13 + slot,
        });
        for i in 0..12 {
            let _ = ctl.params.push(Param::FxPar { slot, i, v: 0.6 });
        }
        drain(g);
    }
    drain(g);
}

/// Runs `seconds` of audio through a graph with every feature on (see [`setup`]).
pub fn run(profile: IoProfile, sample_rate: u32, block: usize, seconds: f64) -> BenchResult {
    run_with(profile, sample_rate, block, seconds, &Workers::default())
}

pub fn run_with(
    profile: IoProfile,
    sample_rate: u32,
    block: usize,
    seconds: f64,
    w: &Workers,
) -> BenchResult {
    dsp::denormal::flush_to_zero();
    let (mut g, mut ctl) = Graph::with_workers(profile, sample_rate, block, w);
    let n_in = profile.inputs();
    let n_out = profile.outputs();
    setup(profile, &mut ctl, &mut g, block);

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
            strip: Strip::Input((k % n_in) as u8),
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
