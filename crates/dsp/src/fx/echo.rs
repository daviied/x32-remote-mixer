//! Stereo delay (original design).
//!
//! Parameters (raw 0..1, verify against a real X32):
//! 01 mix 0..100 %, 02 time 1..3000 ms (log), 03 mode (ST, X, M), 04 factor L,
//! 05 factor R, 06 offset L/R -100..+100 ms, 07 lo cut 10..500 Hz, 08 hi cut 200..20k Hz,
//! 09 feedback lo cut 10..500 Hz, 10 feedback L 0..100 %, 11 feedback R 0..100 %,
//! 12 feedback hi cut 200..20k Hz.

use super::{lin, log, Line, OnePole, PARS};

/// Delay factors (enum order, verify).
const FACTORS: [f32; 9] = [0.25, 0.375, 0.5, 2.0 / 3.0, 1.0, 4.0 / 3.0, 1.5, 2.0, 3.0];
/// Longest delay in seconds (time x factor + offset is clamped to this).
pub const MAX_S: f32 = 3.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Stereo,
    Cross,
    Mono,
}

pub struct Echo {
    fs: f32,
    lines: [Line; 2],
    target: [f32; 2],
    cur: [f32; 2],
    glide: f32,
    mode: Mode,
    mix: f32,
    fb: [f32; 2],
    lo: [OnePole; 2],
    hi: [OnePole; 2],
    fb_lo: [OnePole; 2],
    fb_hi: [OnePole; 2],
}

fn pick(v: f32, n: usize) -> usize {
    ((v.clamp(0.0, 1.0) * (n - 1) as f32).round() as usize).min(n - 1)
}

impl Echo {
    pub fn new(fs: f32) -> Self {
        let n = (MAX_S * fs) as usize + 4;
        let mut e = Self {
            fs,
            lines: [Line::new(n), Line::new(n)],
            target: [1.0; 2],
            cur: [1.0; 2],
            // Delay time glides over about 50 ms (tape-like, no clicks).
            glide: 1.0 - (-1.0 / (0.05 * fs)).exp(),
            mode: Mode::Stereo,
            mix: 0.5,
            fb: [0.0; 2],
            lo: [OnePole::default(); 2],
            hi: [OnePole::default(); 2],
            fb_lo: [OnePole::default(); 2],
            fb_hi: [OnePole::default(); 2],
        };
        e.set(&[0.5; PARS]);
        e.cur = e.target;
        e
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
        self.cur = self.target;
    }

    pub fn set(&mut self, p: &[f32; PARS]) {
        let fs = self.fs;
        self.mix = p[0].clamp(0.0, 1.0);
        let t = log(p[1], 1.0, 3000.0) / 1000.0;
        self.mode = [Mode::Stereo, Mode::Cross, Mode::Mono][pick(p[2], 3)];
        let off = lin(p[5], -0.1, 0.1);
        let fl = FACTORS[pick(p[3], FACTORS.len())];
        let fr = FACTORS[pick(p[4], FACTORS.len())];
        // Positive offset delays R, negative delays L.
        let tl = t * fl + (-off).max(0.0);
        let tr = t * fr + off.max(0.0);
        let max = (self.lines[0].max() - 2) as f32;
        self.target = [(tl * fs).clamp(1.0, max), (tr * fs).clamp(1.0, max)];
        self.fb = [p[9].clamp(0.0, 1.0) * 0.98, p[10].clamp(0.0, 1.0) * 0.98];
        for s in 0..2 {
            self.lo[s].set(log(p[6], 10.0, 500.0), fs);
            self.hi[s].set(log(p[7], 200.0, 20000.0), fs);
            self.fb_lo[s].set(log(p[8], 10.0, 500.0), fs);
            self.fb_hi[s].set(log(p[11], 200.0, 20000.0), fs);
        }
    }

    pub fn process(&mut self, l: &[f32], r: &[f32], ol: &mut [f32], or: &mut [f32]) {
        let (dry, wet) = (1.0 - self.mix, self.mix);
        for k in 0..l.len() {
            for s in 0..2 {
                self.cur[s] += self.glide * (self.target[s] - self.cur[s]);
            }
            let d = [
                self.lines[0].read_frac(self.cur[0]),
                self.lines[1].read_frac(self.cur[1]),
            ];
            let mut x = [l[k], r[k]];
            if self.mode == Mode::Mono {
                let m = 0.5 * (x[0] + x[1]);
                x = [m, m];
            }
            for s in 0..2 {
                x[s] = self.hi[s].lp(self.lo[s].hp(x[s]));
            }
            let src = if self.mode == Mode::Cross {
                [d[1], d[0]]
            } else {
                d
            };
            for s in 0..2 {
                let f = self.fb_hi[s].lp(self.fb_lo[s].hp(src[s])) * self.fb[s];
                self.lines[s].write(x[s] + f);
            }
            ol[k] = dry * l[k] + wet * d[0];
            or[k] = dry * r[k] + wet * d[1];
        }
    }
}
