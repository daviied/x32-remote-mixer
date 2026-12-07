//! Chorus and flanger: one modulated delay per side (original design).
//!
//! Chorus parameters (raw 0..1, verify): 01 speed 0.05..4 Hz, 02 depth L, 03 depth R
//! 0..100 %, 04 delay L, 05 delay R 0.5..50 ms, 06 mix, 07 lo cut 10..500 Hz,
//! 08 hi cut 200..20k Hz, 09 phase 0..180 deg, 10 wave (sine..triangle), 11 spread.
//!
//! Flanger parameters (verify): 01..03 as chorus, 04/05 delay 0.5..20 ms, 06 mix,
//! 07 lo cut, 08 hi cut, 09 phase, 10 feedback lo cut 10..500 Hz, 11 feedback hi cut
//! 200..20k Hz, 12 feedback -90..+90 %.

use super::{lin, log, Line, OnePole, PARS};
use std::f32::consts::TAU;

const MAX_MS: f32 = 50.0;

pub struct ModFx {
    fs: f32,
    lines: [Line; 2],
    phase: f32,
    inc: f32,
    offset: f32,
    depth: [f32; 2],
    base: [f32; 2],
    flanger: bool,
    mix: f32,
    wave: f32,
    spread: f32,
    feed: f32,
    lo: [OnePole; 2],
    hi: [OnePole; 2],
    fb_lo: [OnePole; 2],
    fb_hi: [OnePole; 2],
}

impl ModFx {
    pub fn new(fs: f32) -> Self {
        let n = (2.0 * MAX_MS * fs / 1000.0) as usize + 4;
        let mut m = Self {
            fs,
            lines: [Line::new(n), Line::new(n)],
            phase: 0.0,
            inc: 0.0,
            offset: 0.0,
            depth: [0.0; 2],
            base: [1.0; 2],
            flanger: false,
            mix: 0.5,
            wave: 0.0,
            spread: 1.0,
            feed: 0.0,
            lo: [OnePole::default(); 2],
            hi: [OnePole::default(); 2],
            fb_lo: [OnePole::default(); 2],
            fb_hi: [OnePole::default(); 2],
        };
        m.set(&[0.5; PARS], false);
        m
    }

    pub fn reset(&mut self) {
        for l in &mut self.lines {
            l.reset();
        }
        for f in self
            .lo
            .iter_mut()
            .chain(self.hi.iter_mut())
            .chain(self.fb_lo.iter_mut())
            .chain(self.fb_hi.iter_mut())
        {
            f.reset();
        }
    }

    pub fn set(&mut self, p: &[f32; PARS], flanger: bool) {
        let fs = self.fs;
        self.flanger = flanger;
        self.inc = log(p[0], 0.05, 4.0) / fs;
        self.depth = [p[1].clamp(0.0, 1.0), p[2].clamp(0.0, 1.0)];
        let hi_ms = if flanger { 20.0 } else { MAX_MS };
        self.base = [
            log(p[3], 0.5, hi_ms) * fs / 1000.0,
            log(p[4], 0.5, hi_ms) * fs / 1000.0,
        ];
        self.mix = p[5].clamp(0.0, 1.0);
        self.offset = lin(p[8], 0.0, 0.5);
        if flanger {
            self.wave = 0.0;
            self.spread = 1.0;
            self.feed = lin(p[11], -0.9, 0.9);
            for s in 0..2 {
                self.fb_lo[s].set(log(p[9], 10.0, 500.0), fs);
                self.fb_hi[s].set(log(p[10], 200.0, 20000.0), fs);
            }
        } else {
            self.wave = p[9].clamp(0.0, 1.0);
            self.spread = p[10].clamp(0.0, 1.0);
            self.feed = 0.0;
        }
        for s in 0..2 {
            self.lo[s].set(log(p[6], 10.0, 500.0), fs);
            self.hi[s].set(log(p[7], 200.0, 20000.0), fs);
        }
    }

    /// LFO in -1..1 at phase `ph` (0..1): sine blended with triangle.
    #[inline(always)]
    fn lfo(&self, ph: f32) -> f32 {
        let s = (TAU * ph).sin();
        let q = ph + 0.25;
        let t = 1.0 - 4.0 * (q - q.floor() - 0.5).abs();
        s + (t - s) * self.wave
    }

    pub fn process(&mut self, l: &[f32], r: &[f32], ol: &mut [f32], or: &mut [f32]) {
        let (dry, wet) = (1.0 - self.mix, self.mix);
        let max = (self.lines[0].max() - 2) as f32;
        for k in 0..l.len() {
            self.phase += self.inc;
            self.phase -= self.phase.floor();
            let m = [self.lfo(self.phase), self.lfo(self.phase + self.offset)];
            let x = [l[k], r[k]];
            let mut y = [0.0f32; 2];
            for s in 0..2 {
                let u = 0.5 * (1.0 + m[s]) * self.depth[s];
                let d = if self.flanger {
                    // Sweeps from the set delay down toward 0.1 ms.
                    let lo = 0.0001 * self.fs;
                    lo + (self.base[s] - lo) * (1.0 - u)
                } else {
                    // Sweeps from the set delay up to twice that.
                    self.base[s] * (1.0 + u)
                };
                let v = self.lines[s].read_frac(d.clamp(1.0, max));
                y[s] = v;
                let f = if self.feed != 0.0 {
                    self.fb_hi[s].lp(self.fb_lo[s].hp(v)) * self.feed
                } else {
                    0.0
                };
                let xin = self.hi[s].lp(self.lo[s].hp(x[s]));
                self.lines[s].write(xin + f);
            }
            // Spread: 1 = full stereo, 0 = mono wet.
            let c = 0.5 * (1.0 - self.spread);
            let wl = y[0] * (1.0 - c) + y[1] * c;
            let wr = y[1] * (1.0 - c) + y[0] * c;
            ol[k] = dry * x[0] + wet * wl;
            or[k] = dry * x[1] + wet * wr;
        }
    }
}
