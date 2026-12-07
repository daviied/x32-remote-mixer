//! Gate (expander, gate, ducker) and compressor (compressor, expander) with the X32 parameter
//! set. Original design: feed-forward, gain computer in dB, f32. Key filter in f64.

use crate::biquad::{Biquad, Coeffs};
use crate::eq::key_filter;

#[inline]
fn to_db(x: f32) -> f32 {
    // 20*log10(x) = 6.0206 * log2(x)
    6.020_6 * x.max(1e-9).log2()
}

#[inline]
fn from_db(db: f32) -> f32 {
    (db * 0.166_096_4).exp2()
}

/// One-pole coefficient for a time constant in ms. 0 ms = instant.
#[inline]
fn coef(ms: f32, fs: f32) -> f32 {
    if ms <= 0.0 {
        0.0
    } else {
        (-1.0 / (ms * 0.001 * fs)).exp()
    }
}

/// Side-chain filter (optional).
#[derive(Clone, Copy, Debug)]
pub struct KeyFilter {
    pub on: bool,
    bq: Biquad,
}

impl KeyFilter {
    fn new() -> Self {
        Self {
            on: false,
            bq: Biquad::new(Coeffs::IDENTITY),
        }
    }

    pub fn set(&mut self, on: bool, type_index: i32, f: f32, fs: f32) {
        if on != self.on {
            self.bq.reset();
        }
        self.on = on;
        self.bq.c = key_filter(type_index, f as f64, fs as f64);
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        if self.on {
            self.bq.tick(x as f64) as f32
        } else {
            x
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateMode {
    Exp2,
    Exp3,
    Exp4,
    Gate,
    Duck,
}

impl GateMode {
    pub fn from_index(i: i32) -> Self {
        match i {
            0 => Self::Exp2,
            1 => Self::Exp3,
            2 => Self::Exp4,
            4 => Self::Duck,
            _ => Self::Gate,
        }
    }
}

/// Gate settings (X32 units: dB, ms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateSet {
    pub on: bool,
    pub mode: GateMode,
    pub thr: f32,
    pub range: f32,
    pub attack: f32,
    pub hold: f32,
    pub release: f32,
}

impl Default for GateSet {
    fn default() -> Self {
        Self {
            on: false,
            mode: GateMode::Gate,
            thr: -80.0,
            range: 60.0,
            attack: 0.0,
            hold: 50.0,
            release: 200.0,
        }
    }
}

pub struct Gate {
    fs: f32,
    s: GateSet,
    pub key: KeyFilter,
    att: f32,
    rel: f32,
    hold_n: u32,
    hold: u32,
    /// Peak detector state (linear) and its release coefficient.
    env: f32,
    env_rel: f32,
    /// Current gain change in dB (<= 0).
    gr: f32,
    /// Largest reduction since the last `take_gr` (dB, >= 0).
    gr_max: f32,
}

impl Gate {
    pub fn new(fs: u32) -> Self {
        let fs = fs as f32;
        let mut g = Self {
            fs,
            s: GateSet::default(),
            key: KeyFilter::new(),
            att: 0.0,
            rel: 0.0,
            hold_n: 0,
            hold: 0,
            env: 0.0,
            env_rel: coef(5.0, fs),
            gr: 0.0,
            gr_max: 0.0,
        };
        g.set(GateSet::default());
        g
    }

    pub fn set(&mut self, s: GateSet) {
        if s.on && !self.s.on {
            self.gr = 0.0;
            self.env = 0.0;
        }
        self.s = s;
        self.att = coef(s.attack, self.fs);
        self.rel = coef(s.release, self.fs);
        self.hold_n = (s.hold * 0.001 * self.fs) as u32;
    }

    pub fn settings(&self) -> &GateSet {
        &self.s
    }

    pub fn set_key_filter(&mut self, on: bool, type_index: i32, f: f32) {
        self.key.set(on, type_index, f, self.fs);
    }

    /// Static target (dB, <= 0) for a detector level in dB.
    pub fn target_db(s: &GateSet, lvl: f32) -> f32 {
        let under = s.thr - lvl;
        match s.mode {
            GateMode::Exp2 | GateMode::Exp3 | GateMode::Exp4 => {
                let r = match s.mode {
                    GateMode::Exp2 => 2.0,
                    GateMode::Exp3 => 3.0,
                    _ => 4.0,
                };
                if under > 0.0 {
                    (-under * (r - 1.0)).max(-s.range)
                } else {
                    0.0
                }
            }
            GateMode::Gate => {
                if under > 0.0 {
                    -s.range
                } else {
                    0.0
                }
            }
            GateMode::Duck => {
                if under < 0.0 {
                    -s.range
                } else {
                    0.0
                }
            }
        }
    }

    /// Processes `buf` in place. `key` is the side-chain source (`None` = `buf` itself).
    pub fn process(&mut self, buf: &mut [f32], key: Option<&[f32]>) {
        if !self.s.on {
            return;
        }
        let duck = self.s.mode == GateMode::Duck;
        for i in 0..buf.len() {
            let k = self.key.tick(key.map_or(buf[i], |k| k[i])).abs();
            self.env = if k > self.env {
                k
            } else {
                k + self.env_rel * (self.env - k)
            };
            let t = Self::target_db(&self.s, to_db(self.env));
            // Opening (gain up) uses attack, except for the ducker, where attack is the duck.
            let toward_open = t > self.gr;
            let use_attack = toward_open != duck;
            if use_attack {
                self.hold = self.hold_n;
                self.gr = t + self.att * (self.gr - t);
            } else if self.hold > 0 {
                self.hold -= 1;
            } else {
                self.gr = t + self.rel * (self.gr - t);
            }
            buf[i] *= from_db(self.gr);
        }
        self.gr_max = self.gr_max.max(-self.gr);
    }

    /// Largest gain reduction since the last call, dB (>= 0).
    pub fn take_gr(&mut self) -> f32 {
        std::mem::take(&mut self.gr_max)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DynMode {
    Comp,
    Exp,
}

/// Compressor settings (X32 units).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DynSet {
    pub on: bool,
    pub mode: DynMode,
    /// RMS detector (else peak).
    pub rms: bool,
    /// LOG envelope (smoothing in dB); LIN smooths the linear gain.
    pub log: bool,
    pub thr: f32,
    pub ratio: f32,
    /// X32 knee 0..5. Knee width = 6 dB per step.
    pub knee: f32,
    pub mgain: f32,
    pub attack: f32,
    pub hold: f32,
    pub release: f32,
    /// Wet share, 0..1.
    pub mix: f32,
    /// Program-dependent release.
    pub auto: bool,
}

impl Default for DynSet {
    fn default() -> Self {
        Self {
            on: false,
            mode: DynMode::Comp,
            rms: false,
            log: true,
            thr: 0.0,
            ratio: 4.0,
            knee: 2.0,
            mgain: 0.0,
            attack: 10.0,
            hold: 10.0,
            release: 151.0,
            mix: 1.0,
            auto: false,
        }
    }
}

/// X32 ratio list (`/dyn/ratio` enum).
pub const RATIOS: [f32; 12] = [
    1.1, 1.3, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 7.0, 10.0, 20.0, 100.0,
];

pub struct Compressor {
    fs: f32,
    s: DynSet,
    pub key: KeyFilter,
    att: f32,
    rel: f32,
    rel_fast: f32,
    rms_c: f32,
    hold_n: u32,
    hold: u32,
    ms: f32,
    /// Smoothed gain change: dB (LOG) or linear (LIN).
    g: f32,
    /// Slow envelope for auto release.
    slow: f32,
    slow_c: f32,
    gr_max: f32,
    makeup: f32,
}

impl Compressor {
    pub fn new(fs: u32) -> Self {
        let fs = fs as f32;
        let mut c = Self {
            fs,
            s: DynSet::default(),
            key: KeyFilter::new(),
            att: 0.0,
            rel: 0.0,
            rel_fast: coef(40.0, fs),
            rms_c: coef(10.0, fs),
            hold_n: 0,
            hold: 0,
            ms: 0.0,
            g: 0.0,
            slow: 0.0,
            slow_c: coef(1000.0, fs),
            gr_max: 0.0,
            makeup: 1.0,
        };
        c.set(DynSet::default());
        c
    }

    pub fn set(&mut self, s: DynSet) {
        if s.log != self.s.log || (s.on && !self.s.on) {
            self.g = if s.log { 0.0 } else { 1.0 };
            self.slow = 0.0;
        }
        self.s = s;
        self.att = coef(s.attack, self.fs);
        self.rel = coef(s.release, self.fs);
        self.hold_n = (s.hold * 0.001 * self.fs) as u32;
        self.makeup = from_db(s.mgain);
    }

    pub fn settings(&self) -> &DynSet {
        &self.s
    }

    pub fn set_key_filter(&mut self, on: bool, type_index: i32, f: f32) {
        self.key.set(on, type_index, f, self.fs);
    }

    /// Static curve: gain change in dB for a detector level in dB.
    pub fn curve_db(s: &DynSet, lvl: f32) -> f32 {
        let r = s.ratio.max(1.0);
        let w = s.knee * 6.0;
        match s.mode {
            DynMode::Comp => {
                let over = lvl - s.thr;
                let k = 1.0 - 1.0 / r;
                if w > 0.0 && over.abs() < w / 2.0 {
                    -k * (over + w / 2.0).powi(2) / (2.0 * w)
                } else if over > 0.0 {
                    -k * over
                } else {
                    0.0
                }
            }
            DynMode::Exp => {
                let under = s.thr - lvl;
                let k = r - 1.0;
                let gr = if w > 0.0 && under.abs() < w / 2.0 {
                    -k * (under + w / 2.0).powi(2) / (2.0 * w)
                } else if under > 0.0 {
                    -k * under
                } else {
                    0.0
                };
                gr.max(-80.0)
            }
        }
    }

    /// Processes `buf` in place; `key` as in [`Gate::process`]. For a stereo strip, call
    /// [`Compressor::process_stereo`].
    pub fn process(&mut self, buf: &mut [f32], key: Option<&[f32]>) {
        if !self.s.on {
            return;
        }
        for i in 0..buf.len() {
            let k = key.map_or(buf[i], |k| k[i]);
            let g = self.gain(k);
            let x = buf[i];
            buf[i] = x + self.s.mix * (x * g * self.makeup - x);
        }
    }

    /// Linked stereo: one detector on max(|L|, |R|).
    pub fn process_stereo(&mut self, l: &mut [f32], r: &mut [f32]) {
        if !self.s.on {
            return;
        }
        for i in 0..l.len() {
            let g = self.gain(l[i].abs().max(r[i].abs()));
            let m = self.s.mix;
            l[i] += m * (l[i] * g * self.makeup - l[i]);
            r[i] += m * (r[i] * g * self.makeup - r[i]);
        }
    }

    #[inline]
    fn gain(&mut self, key: f32) -> f32 {
        let k = self.key.tick(key);
        let lvl = if self.s.rms {
            self.ms = k * k + self.rms_c * (self.ms - k * k);
            0.5 * to_db(self.ms)
        } else {
            to_db(k.abs())
        };
        let t = Self::curve_db(&self.s, lvl);
        let rel = if self.s.auto {
            // Fast release for short peaks, the set release for sustained reduction.
            self.slow = t + self.slow_c * (self.slow - t);
            if t > self.slow {
                self.rel
            } else {
                self.rel_fast
            }
        } else {
            self.rel
        };
        let gl = if self.s.log {
            self.smooth(t, rel);
            from_db(self.g)
        } else {
            self.smooth(from_db(t), rel);
            self.g
        };
        let gr_db = if self.s.log { -self.g } else { -to_db(self.g) };
        self.gr_max = self.gr_max.max(gr_db);
        gl
    }

    /// Attack toward more reduction (smaller value), hold, then release.
    #[inline]
    fn smooth(&mut self, t: f32, rel: f32) {
        if t < self.g {
            self.hold = self.hold_n;
            self.g = t + self.att * (self.g - t);
        } else if self.hold > 0 {
            self.hold -= 1;
        } else {
            self.g = t + rel * (self.g - t);
        }
    }

    pub fn take_gr(&mut self) -> f32 {
        std::mem::take(&mut self.gr_max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(n: usize, amp: f32, fs: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / fs).sin())
            .collect()
    }

    fn peak_db(x: &[f32]) -> f32 {
        to_db(x.iter().fold(0.0f32, |m, v| m.max(v.abs())))
    }

    #[test]
    fn comp_static_curve() {
        let s = DynSet {
            on: true,
            thr: -20.0,
            ratio: 4.0,
            knee: 0.0,
            ..Default::default()
        };
        assert_eq!(Compressor::curve_db(&s, -30.0), 0.0);
        assert!((Compressor::curve_db(&s, -10.0) + 7.5).abs() < 1e-5);
        // Soft knee: continuous at the knee edges.
        let s = DynSet { knee: 2.0, ..s };
        let w = 12.0;
        assert!(Compressor::curve_db(&s, -20.0 - w / 2.0).abs() < 1e-5);
        assert!((Compressor::curve_db(&s, -20.0 + w / 2.0) + 0.75 * w / 2.0).abs() < 1e-4);
    }

    #[test]
    fn comp_settles_on_curve() {
        let fs = 48_000.0;
        let mut c = Compressor::new(48_000);
        c.set(DynSet {
            on: true,
            thr: -20.0,
            ratio: 4.0,
            knee: 0.0,
            attack: 1.0,
            release: 50.0,
            ..Default::default()
        });
        // Sine peak at -6 dBFS: 14 dB over -> 10.5 dB reduction (peak detector).
        let mut x = sine(48_000, 0.5, fs);
        c.process(&mut x, None);
        let out = peak_db(&x[40_000..]);
        assert!((out - (-6.02 - 10.5)).abs() < 0.6, "{out}");
        assert!((c.take_gr() - 10.5).abs() < 1.0);
    }

    #[test]
    fn comp_mix_and_makeup() {
        let mut c = Compressor::new(48_000);
        c.set(DynSet {
            on: true,
            thr: 0.0,
            mgain: 6.0,
            mix: 1.0,
            ..Default::default()
        });
        let mut x = vec![0.1; 100];
        c.process(&mut x, None);
        assert!((x[99] - 0.1995).abs() < 1e-3);
        c.set(DynSet {
            on: true,
            thr: 0.0,
            mgain: 6.0,
            mix: 0.0,
            ..Default::default()
        });
        let mut x = vec![0.1; 100];
        c.process(&mut x, None);
        assert!((x[99] - 0.1).abs() < 1e-6);
    }

    #[test]
    fn expander_mode_reduces_below_threshold() {
        let s = DynSet {
            on: true,
            mode: DynMode::Exp,
            thr: -30.0,
            ratio: 2.0,
            knee: 0.0,
            ..Default::default()
        };
        assert!((Compressor::curve_db(&s, -40.0) + 10.0).abs() < 1e-5);
        assert_eq!(Compressor::curve_db(&s, -20.0), 0.0);
    }

    #[test]
    fn gate_closes_and_opens() {
        let fs = 48_000.0;
        let mut g = Gate::new(48_000);
        g.set(GateSet {
            on: true,
            mode: GateMode::Gate,
            thr: -40.0,
            range: 40.0,
            attack: 0.0,
            hold: 10.0,
            release: 20.0,
        });
        let mut quiet = sine(24_000, 0.001, fs); // -60 dBFS
        g.process(&mut quiet, None);
        assert!(peak_db(&quiet[20_000..]) < -99.0);
        assert!((g.take_gr() - 40.0).abs() < 0.1);
        let mut loud = sine(4800, 0.5, fs);
        g.process(&mut loud, None);
        assert!((peak_db(&loud[100..]) + 6.02).abs() < 0.1);
    }

    #[test]
    fn expander_and_ducker_targets() {
        let s = GateSet {
            on: true,
            mode: GateMode::Exp3,
            thr: -40.0,
            range: 30.0,
            ..Default::default()
        };
        assert_eq!(Gate::target_db(&s, -45.0), -10.0);
        assert_eq!(Gate::target_db(&s, -60.0), -30.0);
        let d = GateSet {
            mode: GateMode::Duck,
            ..s
        };
        assert_eq!(Gate::target_db(&d, -20.0), -30.0);
        assert_eq!(Gate::target_db(&d, -50.0), 0.0);
    }

    #[test]
    fn ducker_uses_key() {
        let fs = 48_000.0;
        let mut g = Gate::new(48_000);
        g.set(GateSet {
            on: true,
            mode: GateMode::Duck,
            thr: -30.0,
            range: 20.0,
            attack: 0.0,
            hold: 0.0,
            release: 50.0,
        });
        let key = sine(9600, 0.5, fs);
        let mut x = vec![0.5; 9600];
        g.process(&mut x, Some(&key));
        assert!((to_db(x[9000]) - (-6.02 - 20.0)).abs() < 0.1);
    }
}
