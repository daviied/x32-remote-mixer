//! The audio graph. All buffers are allocated in `Graph::new`; `process` does not allocate.

use audio::{AudioBuf, AudioBufMut, AudioProcess};
use dsp::gain::pan_constant_power;
use dsp::Smoother;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::io::{IoProfile, Source};
use crate::{BUSES, MAX_INPUTS, MAX_OUTPUTS};

const RAMP_MS: f32 = 10.0;
const PARAM_QUEUE: usize = 4096;
const METER_QUEUE: usize = 64;
/// Meter frames per second.
const METER_HZ: u32 = 30;

/// Parameter change, sent from control threads to the audio thread. Indexes are 0-based.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Param {
    /// Linear gain (fader x trim).
    Fader {
        ch: u8,
        gain: f32,
    },
    Mute {
        ch: u8,
        on: bool,
    },
    /// -1 (left) ..= +1 (right).
    Pan {
        ch: u8,
        pan: f32,
    },
    /// Post-fader send level, linear.
    Send {
        ch: u8,
        bus: u8,
        gain: f32,
    },
    LrOn {
        ch: u8,
        on: bool,
    },
    MonoLevel {
        ch: u8,
        gain: f32,
    },
    Solo {
        ch: u8,
        on: bool,
    },
    /// Monitor (solo output) level, linear.
    MonitorLevel {
        gain: f32,
    },
    Route {
        out: u8,
        src: Source,
    },
}

/// Peak levels (linear) since the last frame.
#[derive(Clone, Copy, Debug)]
pub struct MeterFrame {
    pub inputs: [f32; MAX_INPUTS],
    pub outputs: [f32; MAX_OUTPUTS],
    pub buses: [f32; BUSES],
    /// Main L, R.
    pub main: [f32; 2],
    pub mono: f32,
}

impl Default for MeterFrame {
    fn default() -> Self {
        Self {
            inputs: [0.0; MAX_INPUTS],
            outputs: [0.0; MAX_OUTPUTS],
            buses: [0.0; BUSES],
            main: [0.0; 2],
            mono: 0.0,
        }
    }
}

/// Control side of the engine: push parameters, pop meters.
pub struct Control {
    pub params: Producer<Param>,
    pub meters: Consumer<MeterFrame>,
}

struct Channel {
    fader: Smoother,
    fader_db_gain: f32,
    mute: bool,
    pan_l: Smoother,
    pan_r: Smoother,
    lr_on: bool,
    mono: Smoother,
    sends: [Smoother; BUSES],
    solo: bool,
}

pub struct Graph {
    profile: IoProfile,
    block: usize,
    ch: Vec<Channel>,
    /// Post-fader channel signal (one block, reused per channel).
    post: Vec<f32>,
    bus: Vec<f32>,
    main: Vec<f32>,
    mono: Vec<f32>,
    solo: Vec<f32>,
    monitor: Smoother,
    routing: Vec<Source>,
    params: Consumer<Param>,
    meters: Producer<MeterFrame>,
    meter: MeterFrame,
    meter_blocks: u32,
    meter_count: u32,
}

impl Graph {
    pub fn new(profile: IoProfile, sample_rate: u32, block: usize) -> (Self, Control) {
        let (ptx, prx) = RingBuffer::new(PARAM_QUEUE);
        let (mtx, mrx) = RingBuffer::new(METER_QUEUE);
        let sm = |v| Smoother::new(v, sample_rate, RAMP_MS);
        let (l, r) = pan_constant_power(0.0);
        let ch = (0..profile.inputs())
            .map(|_| Channel {
                fader: sm(1.0),
                fader_db_gain: 1.0,
                mute: false,
                pan_l: sm(l),
                pan_r: sm(r),
                lr_on: true,
                mono: sm(0.0),
                sends: [sm(0.0); BUSES],
                solo: false,
            })
            .collect();
        let g = Self {
            profile,
            block,
            ch,
            post: vec![0.0; block],
            bus: vec![0.0; BUSES * block],
            main: vec![0.0; 2 * block],
            mono: vec![0.0; block],
            solo: vec![0.0; 2 * block],
            monitor: sm(1.0),
            routing: profile.default_routing(),
            params: prx,
            meters: mtx,
            meter: MeterFrame::default(),
            meter_blocks: (sample_rate / (METER_HZ * block as u32)).max(1),
            meter_count: 0,
        };
        (
            g,
            Control {
                params: ptx,
                meters: mrx,
            },
        )
    }

    pub fn profile(&self) -> IoProfile {
        self.profile
    }

    fn apply(&mut self, p: Param) {
        let n = self.ch.len();
        match p {
            Param::Fader { ch, gain } if (ch as usize) < n => {
                let c = &mut self.ch[ch as usize];
                c.fader_db_gain = gain;
                c.fader.set_target(if c.mute { 0.0 } else { gain });
            }
            Param::Mute { ch, on } if (ch as usize) < n => {
                let c = &mut self.ch[ch as usize];
                c.mute = on;
                c.fader.set_target(if on { 0.0 } else { c.fader_db_gain });
            }
            Param::Pan { ch, pan } if (ch as usize) < n => {
                let c = &mut self.ch[ch as usize];
                let (l, r) = pan_constant_power(pan);
                c.pan_l.set_target(l);
                c.pan_r.set_target(r);
            }
            Param::LrOn { ch, on } if (ch as usize) < n => self.ch[ch as usize].lr_on = on,
            Param::MonoLevel { ch, gain } if (ch as usize) < n => {
                self.ch[ch as usize].mono.set_target(gain)
            }
            Param::Send { ch, bus, gain } if (ch as usize) < n && (bus as usize) < BUSES => {
                self.ch[ch as usize].sends[bus as usize].set_target(gain)
            }
            Param::Solo { ch, on } if (ch as usize) < n => self.ch[ch as usize].solo = on,
            Param::MonitorLevel { gain } => self.monitor.set_target(gain),
            Param::Route { out, src } if (out as usize) < self.routing.len() => {
                self.routing[out as usize] = src
            }
            _ => {}
        }
    }

    fn route_source<'s>(&'s self, src: Source, input: &AudioBuf<'s>) -> Option<&'s [f32]> {
        let b = self.block;
        Some(match src {
            Source::Off => return None,
            Source::Input(i) if i >= 1 && (i as usize) <= input.channels() => {
                input.channel(i as usize - 1)
            }
            Source::Bus(i) if i >= 1 && (i as usize) <= BUSES => {
                &self.bus[(i as usize - 1) * b..i as usize * b]
            }
            Source::MainL => &self.main[..b],
            Source::MainR => &self.main[b..],
            Source::Mono => &self.mono,
            Source::SoloL => &self.solo[..b],
            Source::SoloR => &self.solo[b..],
            _ => return None,
        })
    }
}

/// `dst += src * gain`, with `gain` ramped when it is moving.
#[inline]
fn mix_into(dst: &mut [f32], src: &[f32], g: &mut Smoother) {
    if g.is_settled() {
        let k = g.current();
        if k == 0.0 {
            return;
        }
        for (d, s) in dst.iter_mut().zip(src) {
            *d += s * k;
        }
    } else {
        for (d, s) in dst.iter_mut().zip(src) {
            *d += s * g.tick();
        }
    }
}

#[inline]
fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

impl AudioProcess for Graph {
    fn process(&mut self, input: AudioBuf<'_>, mut output: AudioBufMut<'_>) {
        while let Ok(p) = self.params.pop() {
            self.apply(p);
        }
        let b = self.block;
        debug_assert_eq!(input.frames(), b);
        self.bus.fill(0.0);
        self.main.fill(0.0);
        self.mono.fill(0.0);
        self.solo.fill(0.0);
        let any_solo = self.ch.iter().any(|c| c.solo);
        let n = self.ch.len().min(input.channels());

        for i in 0..n {
            let x = input.channel(i);
            let c = &mut self.ch[i];
            self.meter.inputs[i] = self.meter.inputs[i].max(peak(x));
            // PFL: pre-fader, mono to both solo sides.
            if c.solo {
                for (k, s) in x.iter().enumerate() {
                    self.solo[k] += s;
                    self.solo[b + k] += s;
                }
            }
            // Post-fader signal.
            if c.fader.is_settled() {
                let k = c.fader.current();
                for (p, s) in self.post.iter_mut().zip(x) {
                    *p = s * k;
                }
            } else {
                for (p, s) in self.post.iter_mut().zip(x) {
                    *p = s * c.fader.tick();
                }
            }
            if c.lr_on {
                let (ml, mr) = self.main.split_at_mut(b);
                mix_into(ml, &self.post, &mut c.pan_l);
                mix_into(mr, &self.post, &mut c.pan_r);
            }
            mix_into(&mut self.mono, &self.post, &mut c.mono);
            for (bus, g) in c.sends.iter_mut().enumerate() {
                mix_into(&mut self.bus[bus * b..(bus + 1) * b], &self.post, g);
            }
        }

        for k in 0..BUSES {
            let p = peak(&self.bus[k * b..(k + 1) * b]);
            self.meter.buses[k] = self.meter.buses[k].max(p);
        }
        self.meter.main[0] = self.meter.main[0].max(peak(&self.main[..b]));
        self.meter.main[1] = self.meter.main[1].max(peak(&self.main[b..]));
        self.meter.mono = self.meter.mono.max(peak(&self.mono));

        // Monitor: soloed channels, or main LR when nothing is soloed (X32 behaviour).
        if !any_solo {
            self.solo.copy_from_slice(&self.main);
        }
        if !(self.monitor.is_settled() && self.monitor.current() == 1.0) {
            let (sl, sr) = self.solo.split_at_mut(b);
            for k in 0..b {
                let g = self.monitor.tick();
                sl[k] *= g;
                sr[k] *= g;
            }
        }

        for o in 0..output.channels() {
            let src = self.routing.get(o).copied().unwrap_or(Source::Off);
            let pk = match self.route_source(src, &input) {
                Some(s) => {
                    output.channel_mut(o).copy_from_slice(s);
                    peak(s)
                }
                None => {
                    output.channel_mut(o).fill(0.0);
                    0.0
                }
            };
            if o < MAX_OUTPUTS {
                self.meter.outputs[o] = self.meter.outputs[o].max(pk);
            }
        }

        self.meter_count += 1;
        if self.meter_count >= self.meter_blocks {
            self.meter_count = 0;
            // A full queue drops the frame; the reader is behind.
            let _ = self.meters.push(self.meter);
            self.meter = MeterFrame::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: usize = 64;

    fn run(g: &mut Graph, inputs: &[f32], blocks: usize) -> Vec<f32> {
        let n_in = g.profile().inputs();
        let n_out = g.profile().outputs();
        let mut out = vec![0.0; n_out * B];
        for _ in 0..blocks {
            g.process(
                AudioBuf::new(inputs, n_in, B),
                AudioBufMut::new(&mut out, n_out, B),
            );
        }
        out
    }

    fn dc(profile: IoProfile, ch: usize, v: f32) -> Vec<f32> {
        let mut x = vec![0.0; profile.inputs() * B];
        x[ch * B..(ch + 1) * B].fill(v);
        x
    }

    fn out_ch(out: &[f32], o: usize) -> f32 {
        out[o * B + B - 1]
    }

    #[test]
    fn center_pan_to_main() {
        let p = IoProfile::In40Out16;
        let (mut g, _c) = Graph::new(p, 48_000, B);
        let out = run(&mut g, &dc(p, 0, 1.0), 2);
        let (l, r) = pan_constant_power(0.0);
        assert!((out_ch(&out, 0) - l).abs() < 1e-6);
        assert!((out_ch(&out, 1) - r).abs() < 1e-6);
    }

    #[test]
    fn mute_ramps_to_silence() {
        let p = IoProfile::In32Out8;
        let (mut g, mut c) = Graph::new(p, 48_000, B);
        c.params.push(Param::Mute { ch: 0, on: true }).unwrap();
        let out = run(&mut g, &dc(p, 0, 1.0), 1);
        // First sample of the ramp is not silent (no click), last block is silent.
        assert!(out[0] > 0.7);
        let out = run(&mut g, &dc(p, 0, 1.0), 10);
        assert_eq!(out_ch(&out, 0), 0.0);
    }

    #[test]
    fn send_reaches_bus_output() {
        let p = IoProfile::In40Out16;
        let (mut g, mut c) = Graph::new(p, 48_000, B);
        c.params
            .push(Param::Send {
                ch: 3,
                bus: 0,
                gain: 0.5,
            })
            .unwrap();
        let out = run(&mut g, &dc(p, 3, 1.0), 10);
        // Default routing: output 4 (index 3) = bus 1.
        assert!((out_ch(&out, 3) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn solo_output_follows_main_then_pfl() {
        let p = IoProfile::In32Out2;
        let (mut g, mut c) = Graph::new(p, 48_000, B);
        let mut x = dc(p, 0, 1.0);
        x[B..2 * B].fill(0.25); // channel 2
        c.params.push(Param::Fader { ch: 1, gain: 0.0 }).unwrap();
        let out = run(&mut g, &x, 10);
        // No solo: solo pair (outputs 3-4) = main.
        assert!((out_ch(&out, 2) - out_ch(&out, 0)).abs() < 1e-6);
        // Solo channel 2: PFL ignores its fader at 0.
        c.params.push(Param::Solo { ch: 1, on: true }).unwrap();
        let out = run(&mut g, &x, 1);
        assert!((out_ch(&out, 2) - 0.25).abs() < 1e-6);
        assert!((out_ch(&out, 3) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn route_input_direct() {
        let p = IoProfile::In32Out8;
        let (mut g, mut c) = Graph::new(p, 48_000, B);
        c.params
            .push(Param::Route {
                out: 5,
                src: Source::Input(7),
            })
            .unwrap();
        let out = run(&mut g, &dc(p, 6, 0.3), 1);
        assert_eq!(out_ch(&out, 5), 0.3);
    }

    #[test]
    fn meters_are_sent() {
        let p = IoProfile::In32Out8;
        let (mut g, mut c) = Graph::new(p, 48_000, B);
        run(&mut g, &dc(p, 2, 0.5), 30);
        let f = c.meters.pop().expect("meter frame");
        assert_eq!(f.inputs[2], 0.5);
        assert!(f.outputs[0] > 0.3);
    }
}
