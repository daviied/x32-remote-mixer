//! Reverb: 8-line feedback delay network (original design).
//!
//! Signal flow: pre-delay -> 4 allpass diffusers per side -> FDN (Householder feedback,
//! per-line two-band decay: lows scaled by the bass multiplier, highs damped by a one-pole
//! low-pass) -> lo/hi cut -> level.
//!
//! Parameters (raw 0..1, verify ranges against a real X32):
//! 01 pre-delay 0..200 ms, 02 decay (per style), 03 size, 04 damping 1k..20k Hz,
//! 05 diffusion, 06 level -12..+12 dB, 07 lo cut 10..500 Hz, 08 hi cut 200..20k Hz,
//! 09 bass multiplier 0.5..2.0, 10 spread.

use super::{db, lin, log, Line, OnePole, PARS};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RevStyle {
    #[default]
    Hall,
    Room,
    Chamber,
    Plate,
    Ambience,
    Gated,
}

impl RevStyle {
    /// Decay range in seconds (verify).
    fn decay(self) -> (f32, f32) {
        match self {
            RevStyle::Hall => (0.2, 5.0),
            RevStyle::Room => (0.3, 10.0),
            RevStyle::Chamber => (0.3, 10.0),
            RevStyle::Plate => (0.5, 10.0),
            RevStyle::Ambience => (0.2, 7.3),
            RevStyle::Gated => (0.1, 1.0),
        }
    }

    /// Line length scale range (size parameter).
    fn size(self) -> (f32, f32) {
        match self {
            RevStyle::Hall => (0.5, 1.5),
            RevStyle::Room | RevStyle::Chamber => (0.3, 1.0),
            RevStyle::Plate => (0.3, 0.8),
            RevStyle::Ambience | RevStyle::Gated => (0.2, 0.6),
        }
    }
}

const N: usize = 8;
/// FDN line lengths at size 1.0 (ms). Mutually prime in samples at 48 kHz.
const LEN_MS: [f32; N] = [29.71, 37.13, 41.13, 43.69, 53.29, 59.91, 67.73, 73.13];
const MAX_SCALE: f32 = 1.5;
/// Diffuser lengths (ms), left and right.
const AP_MS: [[f32; 4]; 2] = [[4.77, 3.59, 12.73, 9.31], [4.91, 3.71, 12.37, 9.53]];
const MAX_PRE_MS: f32 = 200.0;
const XOVER_HZ: f32 = 250.0;

struct Allpass {
    line: Line,
    d: usize,
}

impl Allpass {
    #[inline(always)]
    fn tick(&mut self, x: f32, g: f32) -> f32 {
        let z = self.line.read(self.d);
        let v = x - g * z;
        self.line.write(v);
        z + g * v
    }
}

pub struct Reverb {
    fs: f32,
    pub style: RevStyle,
    pre: [Line; 2],
    pre_d: usize,
    ap: [[Allpass; 4]; 2],
    ap_g: f32,
    lines: [Line; N],
    len: [usize; N],
    g_hi: [f32; N],
    g_lo: [f32; N],
    damp: [OnePole; N],
    split: [OnePole; N],
    lo_cut: [OnePole; 2],
    hi_cut: [OnePole; 2],
    level: f32,
    spread: f32,
}

impl Reverb {
    pub fn new(fs: f32) -> Self {
        let ms = |m: f32| (m * fs / 1000.0).ceil() as usize;
        let ap = |side: usize| {
            AP_MS[side].map(|m| Allpass {
                line: Line::new(ms(m)),
                d: ms(m),
            })
        };
        let mut r = Self {
            fs,
            style: RevStyle::Hall,
            pre: [Line::new(ms(MAX_PRE_MS)), Line::new(ms(MAX_PRE_MS))],
            pre_d: 1,
            ap: [ap(0), ap(1)],
            ap_g: 0.6,
            lines: LEN_MS.map(|m| Line::new(ms(m * MAX_SCALE))),
            len: [1; N],
            g_hi: [0.0; N],
            g_lo: [0.0; N],
            damp: [OnePole::default(); N],
            split: [OnePole::default(); N],
            lo_cut: [OnePole::default(); 2],
            hi_cut: [OnePole::default(); 2],
            level: 1.0,
            spread: 0.5,
        };
        r.set(&[0.5; PARS]);
        r
    }

    pub fn reset(&mut self) {
        for l in self.pre.iter_mut().chain(self.lines.iter_mut()) {
            l.reset();
        }
        for a in self.ap.iter_mut().flatten() {
            a.line.reset();
        }
        for f in self
            .damp
            .iter_mut()
            .chain(self.split.iter_mut())
            .chain(self.lo_cut.iter_mut())
            .chain(self.hi_cut.iter_mut())
        {
            f.reset();
        }
    }

    pub fn set(&mut self, p: &[f32; PARS]) {
        let fs = self.fs;
        let (d0, d1) = self.style.decay();
        let (s0, s1) = self.style.size();
        self.pre_d = ((lin(p[0], 0.0, MAX_PRE_MS) * fs / 1000.0) as usize).max(1);
        let t60 = log(p[1], d0, d1);
        let scale = lin(p[2], s0, s1);
        let damp_hz = log(p[3], 1000.0, 20000.0);
        self.ap_g = lin(p[4], 0.3, 0.75);
        self.level = db(lin(p[5], -12.0, 12.0));
        let lo_hz = log(p[6], 10.0, 500.0);
        let hi_hz = log(p[7], 200.0, 20000.0);
        let bass = log(p[8], 0.5, 2.0);
        self.spread = p[9].clamp(0.0, 1.0);
        for i in 0..N {
            let n = ((LEN_MS[i] * scale * fs / 1000.0) as usize).clamp(2, self.lines[i].max());
            self.len[i] = n;
            // Gain per pass for a 60 dB drop in t60 seconds.
            let pass = n as f32 / fs;
            self.g_hi[i] = 10f32.powf(-3.0 * pass / t60);
            self.g_lo[i] = 10f32.powf(-3.0 * pass / (t60 * bass));
            self.damp[i].set(damp_hz, fs);
            self.split[i].set(XOVER_HZ, fs);
        }
        for f in &mut self.lo_cut {
            f.set(lo_hz, fs);
        }
        for f in &mut self.hi_cut {
            f.set(hi_hz, fs);
        }
    }

    pub fn process(&mut self, l: &[f32], r: &[f32], ol: &mut [f32], or: &mut [f32]) {
        let g = self.ap_g;
        // Output taps: L from even lines, R from odd lines, alternating signs.
        let w = 0.35 * (1.0 - 0.5 * self.spread);
        let x = 0.35 * 0.5 * self.spread;
        for k in 0..l.len() {
            let mut a = [l[k], r[k]];
            for s in 0..2 {
                self.pre[s].write(a[s]);
                let mut v = self.pre[s].read(self.pre_d);
                for ap in &mut self.ap[s] {
                    v = ap.tick(v, g);
                }
                a[s] = v;
            }
            let mut o = [0.0f32; N];
            let mut sum = 0.0;
            for i in 0..N {
                let y = self.lines[i].read(self.len[i]);
                let lo = self.split[i].lp(y);
                let hi = self.damp[i].lp(y - lo);
                let v = lo * self.g_lo[i] + hi * self.g_hi[i];
                o[i] = v;
                sum += v;
            }
            let h = sum * (2.0 / N as f32);
            for i in 0..N {
                self.lines[i].write(o[i] - h + a[i & 1] * 0.5);
            }
            let el = o[0] - o[2] + o[4] - o[6];
            let er = o[1] - o[3] + o[5] - o[7];
            let (yl, yr) = (w * el + x * er, w * er + x * el);
            let yl = self.hi_cut[0].lp(self.lo_cut[0].hp(yl));
            let yr = self.hi_cut[1].lp(self.lo_cut[1].hp(yr));
            ol[k] = yl * self.level;
            or[k] = yr * self.level;
        }
    }
}
