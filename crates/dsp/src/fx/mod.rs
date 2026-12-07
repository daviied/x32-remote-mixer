//! Effects for the 8 FX slots. Original algorithms (no vendor code):
//! - `reverb`: 8-line feedback delay network with a Householder matrix, input allpass
//!   diffusers, per-line damping and a bass multiplier.
//! - `echo`: stereo delay with feedback filters and stereo / cross / mono modes.
//! - `modfx`: modulated delay for chorus and flanger.
//! - `geq`: 31-band graphic EQ (1/3 octave peaking filters).
//!
//! Each slot owns one engine of every kind (allocated at start), so a type change on the
//! audio thread does not allocate. Parameters are the X32 raw values 0..1 (`/fx/N/par/NN`).
//! The parameter ranges come from published X32 documents and are marked "verify" where they
//! must be checked against a real console.

// Per-side and per-line loops index several arrays at once.
#![allow(clippy::needless_range_loop)]

pub mod echo;
pub mod geq;
pub mod modfx;
pub mod reverb;

#[cfg(test)]
mod tests;

use echo::Echo;
use geq::Geq;
use modfx::ModFx;
use reverb::{RevStyle, Reverb};

pub const PARS: usize = 64;

/// Effect engine of a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Kind {
    /// Not supported or no effect: silent in send mode, dry as an insert.
    #[default]
    Off,
    Reverb(RevStyle),
    Delay,
    Chorus,
    Flanger,
    /// Graphic EQ: `dual` = separate L and R bands.
    Geq {
        dual: bool,
    },
}

impl Kind {
    /// Engine for an X32 FX type name (`/fx/N/type` enum text).
    pub fn from_x32(name: &str) -> Kind {
        use RevStyle::*;
        match name {
            "HALL" | "VREV" => Kind::Reverb(Hall),
            "AMBI" => Kind::Reverb(Ambience),
            "RPLT" | "PLAT" => Kind::Reverb(Plate),
            "ROOM" | "VRM" => Kind::Reverb(Room),
            "CHAM" => Kind::Reverb(Chamber),
            // Approximation: short dense reverb (no gate envelope yet).
            "GATE" => Kind::Reverb(Gated),
            "DLY" => Kind::Delay,
            "CRS" => Kind::Chorus,
            "FLNG" => Kind::Flanger,
            "GEQ2" | "TEQ2" => Kind::Geq { dual: true },
            "GEQ" | "TEQ" => Kind::Geq { dual: false },
            _ => Kind::Off,
        }
    }
}

/// Raw 0..1 to a linear range.
#[inline]
pub fn lin(v: f32, lo: f32, hi: f32) -> f32 {
    lo + (hi - lo) * v.clamp(0.0, 1.0)
}

/// Raw 0..1 to a logarithmic range (`lo` > 0).
#[inline]
pub fn log(v: f32, lo: f32, hi: f32) -> f32 {
    lo * (hi / lo).powf(v.clamp(0.0, 1.0))
}

/// dB to linear gain.
#[inline]
pub fn db(d: f32) -> f32 {
    10f32.powf(d / 20.0)
}

/// One-pole low-pass (f32). `hp()` gives the matching high-pass.
#[derive(Clone, Copy, Debug, Default)]
pub struct OnePole {
    a: f32,
    z: f32,
}

impl OnePole {
    pub fn set(&mut self, f: f32, fs: f32) {
        let f = f.clamp(1.0, fs * 0.45);
        self.a = 1.0 - (-2.0 * std::f32::consts::PI * f / fs).exp();
    }

    #[inline(always)]
    pub fn lp(&mut self, x: f32) -> f32 {
        self.z += self.a * (x - self.z);
        self.z
    }

    #[inline(always)]
    pub fn hp(&mut self, x: f32) -> f32 {
        x - self.lp(x)
    }

    pub fn reset(&mut self) {
        self.z = 0.0;
    }
}

/// Delay line with a power-of-two buffer.
#[derive(Clone, Debug)]
pub struct Line {
    buf: Vec<f32>,
    mask: usize,
    w: usize,
}

impl Line {
    /// Holds at least `max` samples of delay.
    pub fn new(max: usize) -> Self {
        let n = (max + 2).next_power_of_two();
        Self {
            buf: vec![0.0; n],
            mask: n - 1,
            w: 0,
        }
    }

    pub fn max(&self) -> usize {
        self.mask - 1
    }

    #[inline(always)]
    pub fn write(&mut self, x: f32) {
        self.buf[self.w] = x;
        self.w = (self.w + 1) & self.mask;
    }

    /// Sample written `d` writes ago (1 = the last one).
    #[inline(always)]
    pub fn read(&self, d: usize) -> f32 {
        self.buf[(self.w.wrapping_sub(d.clamp(1, self.mask))) & self.mask]
    }

    /// Fractional delay, linear interpolation.
    #[inline(always)]
    pub fn read_frac(&self, d: f32) -> f32 {
        let d = d.clamp(1.0, (self.mask - 1) as f32);
        let i = d as usize;
        let t = d - i as f32;
        let a = self.read(i);
        let b = self.read(i + 1);
        a + (b - a) * t
    }

    pub fn reset(&mut self) {
        self.buf.fill(0.0);
    }
}

/// One FX slot: every engine, the selected kind and the raw parameters.
pub struct FxUnit {
    fs: f32,
    kind: Kind,
    par: [f32; PARS],
    rev: Reverb,
    echo: Echo,
    modfx: ModFx,
    geq: Geq,
}

impl FxUnit {
    pub fn new(fs: u32) -> Self {
        let fs = fs as f32;
        Self {
            fs,
            kind: Kind::Off,
            par: [0.5; PARS],
            rev: Reverb::new(fs),
            echo: Echo::new(fs),
            modfx: ModFx::new(fs),
            geq: Geq::new(fs),
        }
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Selects the engine. Clears its state when the kind changes.
    pub fn set_kind(&mut self, k: Kind) {
        if k == self.kind {
            return;
        }
        self.kind = k;
        self.update();
        match k {
            Kind::Reverb(_) => self.rev.reset(),
            Kind::Delay => self.echo.reset(),
            Kind::Chorus | Kind::Flanger => self.modfx.reset(),
            Kind::Geq { .. } => self.geq.reset(),
            Kind::Off => {}
        }
    }

    /// Sets raw parameter `i` (0-based; `/par/01` is 0).
    pub fn set_par(&mut self, i: usize, v: f32) {
        if i < PARS {
            self.par[i] = v.clamp(0.0, 1.0);
            self.update();
        }
    }

    pub fn par(&self, i: usize) -> f32 {
        self.par[i]
    }

    fn update(&mut self) {
        let p = &self.par;
        let fs = self.fs;
        match self.kind {
            Kind::Reverb(s) => {
                self.rev.style = s;
                self.rev.set(p)
            }
            Kind::Delay => self.echo.set(p),
            Kind::Chorus => self.modfx.set(p, false),
            Kind::Flanger => self.modfx.set(p, true),
            Kind::Geq { dual } => self.geq.set(p, dual, fs),
            Kind::Off => {}
        }
    }

    /// Processes one block. Outputs the effect signal (wet, or the mix for kinds with a mix
    /// parameter). `Kind::Off` writes silence; an insert passes the dry signal itself.
    pub fn process(&mut self, l: &[f32], r: &[f32], ol: &mut [f32], or: &mut [f32]) {
        match self.kind {
            Kind::Reverb(_) => self.rev.process(l, r, ol, or),
            Kind::Delay => self.echo.process(l, r, ol, or),
            Kind::Chorus | Kind::Flanger => self.modfx.process(l, r, ol, or),
            Kind::Geq { .. } => self.geq.process(l, r, ol, or),
            Kind::Off => {
                ol.fill(0.0);
                or.fill(0.0);
            }
        }
    }
}
