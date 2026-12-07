//! Parametric EQ (X32 band types), the strip high-pass filter, and key filters.
//!
//! Parameters move to their targets with a one-pole glide (about 20 ms), evaluated once per
//! block. Coefficients are designed again only while a band moves. State is f64.

use crate::biquad::{design, Biquad, Coeffs, Shape};

/// X32 EQ band types, in X32 enum order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EqType {
    LCut,
    LShv,
    #[default]
    Peq,
    Veq,
    HShv,
    HCut,
}

impl EqType {
    pub fn from_index(i: i32) -> Self {
        match i {
            0 => Self::LCut,
            1 => Self::LShv,
            3 => Self::Veq,
            4 => Self::HShv,
            5 => Self::HCut,
            _ => Self::Peq,
        }
    }
}

/// Coefficients of one band. Q follows the X32 range (0.3 .. 10).
///
/// - LCut / HCut: 12 dB/oct, Q sets the corner resonance (0.707 at the X32 default Q 2.0).
/// - LShv / HShv: shelf, slope from Q (Q 2.0 gives a Butterworth shelf).
/// - PEQ: constant-Q peak. VEQ: proportional-Q peak (narrows as gain rises).
pub fn band_coeffs(t: EqType, f: f64, g: f64, q: f64, fs: f64) -> Coeffs {
    let corner_q = q * std::f64::consts::FRAC_1_SQRT_2 / 2.0;
    match t {
        EqType::LCut => design(Shape::HighPass, f, corner_q, 0.0, fs),
        EqType::HCut => design(Shape::LowPass, f, corner_q, 0.0, fs),
        EqType::LShv => design(Shape::LowShelf, f, corner_q, g, fs),
        EqType::HShv => design(Shape::HighShelf, f, corner_q, g, fs),
        EqType::Peq => design(Shape::Peak, f, q, g, fs),
        EqType::Veq => design(Shape::Peak, f, q * (1.0 + g.abs() / 6.0), g, fs),
    }
}

/// Band settings: type, frequency (Hz), gain (dB), Q.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandSet {
    pub kind: EqType,
    pub f: f32,
    pub g: f32,
    pub q: f32,
}

impl Default for BandSet {
    fn default() -> Self {
        Self {
            kind: EqType::Peq,
            f: 1000.0,
            g: 0.0,
            q: 2.0,
        }
    }
}

/// Glide state: log2(f), gain, log2(q).
#[derive(Clone, Copy, Debug)]
struct Glide {
    v: [f64; 3],
    t: [f64; 3],
}

impl Glide {
    fn of(b: &BandSet) -> [f64; 3] {
        [
            (b.f.max(1.0) as f64).log2(),
            b.g as f64,
            (b.q.max(0.05) as f64).log2(),
        ]
    }

    /// Moves toward the target. Returns true while moving.
    fn step(&mut self, k: f64) -> bool {
        let mut moving = false;
        for i in 0..3 {
            let d = self.t[i] - self.v[i];
            if d.abs() > 1e-5 {
                self.v[i] += d * k;
                moving = true;
            } else {
                self.v[i] = self.t[i];
            }
        }
        moving
    }
}

pub const MAX_BANDS: usize = 6;
pub const MAX_CH: usize = 2;

/// Up to 6 bands, 1 or 2 channels with shared settings.
pub struct ParamEq {
    fs: f64,
    bands: usize,
    on: bool,
    kind: [EqType; MAX_BANDS],
    glide: [Glide; MAX_BANDS],
    coeffs: [Coeffs; MAX_BANDS],
    /// Band is not flat (skip flat peaks and shelves).
    active: [bool; MAX_BANDS],
    state: [[Biquad; MAX_BANDS]; MAX_CH],
    k: f64,
}

impl ParamEq {
    pub fn new(bands: usize, fs: u32, block: usize) -> Self {
        let bands = bands.min(MAX_BANDS);
        let d = BandSet::default();
        let g = Glide {
            v: Glide::of(&d),
            t: Glide::of(&d),
        };
        let mut e = Self {
            fs: fs as f64,
            bands,
            on: true,
            kind: [EqType::Peq; MAX_BANDS],
            glide: [g; MAX_BANDS],
            coeffs: [Coeffs::IDENTITY; MAX_BANDS],
            active: [false; MAX_BANDS],
            state: [[Biquad::default(); MAX_BANDS]; MAX_CH],
            // 20 ms glide time constant, per block.
            k: 1.0 - (-(block as f64) / (0.020 * fs as f64)).exp(),
        };
        for b in 0..bands {
            e.update(b);
        }
        e
    }

    pub fn set_on(&mut self, on: bool) {
        if on && !self.on {
            for s in self.state.iter_mut().flatten() {
                s.reset();
            }
        }
        self.on = on;
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn set_band(&mut self, b: usize, s: BandSet) {
        if b >= self.bands {
            return;
        }
        let t = Glide::of(&s);
        if s.kind != self.kind[b] {
            // A type change jumps (no glide between shapes) and clears the state.
            self.kind[b] = s.kind;
            self.glide[b] = Glide { v: t, t };
            for ch in self.state.iter_mut() {
                ch[b].reset();
            }
        } else {
            self.glide[b].t = t;
        }
        self.update(b);
    }

    fn update(&mut self, b: usize) {
        let v = self.glide[b].v;
        let (f, g, q) = (v[0].exp2(), v[1], v[2].exp2());
        let t = self.kind[b];
        self.active[b] = matches!(t, EqType::LCut | EqType::HCut) || g.abs() > 1e-4;
        self.coeffs[b] = band_coeffs(t, f, g, q, self.fs);
        for ch in self.state.iter_mut() {
            ch[b].c = self.coeffs[b];
        }
    }

    /// Call once per block, before `process`.
    pub fn tick_block(&mut self) {
        for b in 0..self.bands {
            if self.glide[b].step(self.k) {
                self.update(b);
            }
        }
    }

    pub fn process(&mut self, ch: usize, buf: &mut [f32]) {
        if !self.on {
            return;
        }
        let st = &mut self.state[ch.min(MAX_CH - 1)];
        for (bq, &a) in st.iter_mut().zip(&self.active).take(self.bands) {
            if a {
                bq.process(buf);
            }
        }
    }

    /// Response of the current settings, in dB (for tests and the web UI curve).
    pub fn magnitude_db(&self, f: f64) -> f64 {
        if !self.on {
            return 0.0;
        }
        (0..self.bands)
            .filter(|&b| self.active[b])
            .map(|b| self.coeffs[b].magnitude_db(f, self.fs))
            .sum()
    }
}

/// X32 channel HPF slopes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HpSlope {
    Db12,
    Db18,
    Db24,
}

impl HpSlope {
    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Self::Db18,
            2 => Self::Db24,
            _ => Self::Db12,
        }
    }
}

/// Butterworth high-pass, 12/18/24 dB/oct, -3 dB at the set frequency. f64 state.
pub struct Hpf {
    fs: f64,
    on: bool,
    slope: HpSlope,
    f: f64,
    target: f64,
    st: [Biquad; 2],
    k: f64,
}

impl Hpf {
    pub fn new(fs: u32, block: usize) -> Self {
        let mut h = Self {
            fs: fs as f64,
            on: false,
            slope: HpSlope::Db12,
            f: 100.0,
            target: 100.0,
            st: [Biquad::default(); 2],
            k: 1.0 - (-(block as f64) / (0.020 * fs as f64)).exp(),
        };
        h.design();
        h
    }

    fn design(&mut self) {
        let (f, fs) = (self.f, self.fs);
        let (a, b) = match self.slope {
            HpSlope::Db12 => (
                design(Shape::HighPass, f, std::f64::consts::FRAC_1_SQRT_2, 0.0, fs),
                Coeffs::IDENTITY,
            ),
            HpSlope::Db18 => (
                design(Shape::HighPass1, f, 0.0, 0.0, fs),
                design(Shape::HighPass, f, 1.0, 0.0, fs),
            ),
            HpSlope::Db24 => (
                design(Shape::HighPass, f, 0.541_196_100_146_197, 0.0, fs),
                design(Shape::HighPass, f, 1.306_562_964_876_376_5, 0.0, fs),
            ),
        };
        self.st[0].c = a;
        self.st[1].c = b;
    }

    pub fn set(&mut self, on: bool, slope: HpSlope, f: f32) {
        if on && !self.on {
            self.st.iter_mut().for_each(Biquad::reset);
            self.f = f as f64;
        }
        self.on = on;
        self.target = f as f64;
        if slope != self.slope {
            self.slope = slope;
            self.f = self.target;
            self.st.iter_mut().for_each(Biquad::reset);
        }
        self.design();
    }

    pub fn tick_block(&mut self) {
        if (self.target - self.f).abs() > 1e-3 {
            self.f *= (self.target / self.f).powf(self.k);
            self.design();
        }
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        if !self.on {
            return;
        }
        self.st[0].process(buf);
        if self.slope != HpSlope::Db12 {
            self.st[1].process(buf);
        }
    }

    pub fn magnitude_db(&self, f: f64) -> f64 {
        if !self.on {
            return 0.0;
        }
        let m = self.st[0].c.magnitude_db(f, self.fs);
        if self.slope == HpSlope::Db12 {
            m
        } else {
            m + self.st[1].c.magnitude_db(f, self.fs)
        }
    }
}

/// X32 key filter types (dynamics side chain), in X32 enum order:
/// LC6, LC12, HC6, HC12, then band-pass with Q 1, 2, 3, 5, 10.
pub fn key_filter(type_index: i32, f: f64, fs: f64) -> Coeffs {
    match type_index {
        0 => design(Shape::HighPass1, f, 0.0, 0.0, fs),
        1 => design(Shape::HighPass, f, std::f64::consts::FRAC_1_SQRT_2, 0.0, fs),
        2 => design(Shape::LowPass1, f, 0.0, 0.0, fs),
        3 => design(Shape::LowPass, f, std::f64::consts::FRAC_1_SQRT_2, 0.0, fs),
        t => {
            let q = [1.0, 2.0, 3.0, 5.0, 10.0][(t - 4).clamp(0, 4) as usize];
            design(Shape::BandPass, f, q, 0.0, fs)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eq_bands_sum_and_glide() {
        let mut e = ParamEq::new(4, 48_000, 64);
        e.set_band(
            1,
            BandSet {
                kind: EqType::Peq,
                f: 500.0,
                g: 6.0,
                q: 2.0,
            },
        );
        // Glides: not at the target yet after 1 block, at it after 0.5 s.
        e.tick_block();
        assert!(e.magnitude_db(500.0) < 5.9);
        for _ in 0..400 {
            e.tick_block();
        }
        assert!((e.magnitude_db(500.0) - 6.0).abs() < 0.01);
        assert!(e.magnitude_db(20.0).abs() < 0.1);
        e.set_on(false);
        assert_eq!(e.magnitude_db(500.0), 0.0);
    }

    #[test]
    fn cut_types_and_veq() {
        let fs = 48_000.0;
        let lc = band_coeffs(EqType::LCut, 200.0, 0.0, 2.0, fs);
        assert!((lc.magnitude_db(200.0, fs) + 3.01).abs() < 0.05);
        let hc = band_coeffs(EqType::HCut, 8000.0, 0.0, 2.0, fs);
        assert!(hc.magnitude_db(16000.0, fs) < -10.0);
        // VEQ is narrower than PEQ at the same Q and gain.
        let p = band_coeffs(EqType::Peq, 1000.0, 12.0, 1.0, fs);
        let v = band_coeffs(EqType::Veq, 1000.0, 12.0, 1.0, fs);
        assert!(v.magnitude_db(2000.0, fs) < p.magnitude_db(2000.0, fs));
    }

    #[test]
    fn hpf_slopes() {
        for (s, db_oct) in [
            (HpSlope::Db12, 12.0),
            (HpSlope::Db18, 18.0),
            (HpSlope::Db24, 24.0),
        ] {
            let mut h = Hpf::new(96_000, 128);
            h.set(true, s, 100.0);
            assert!((h.magnitude_db(100.0) + 3.01).abs() < 0.05, "{s:?}");
            let d = h.magnitude_db(20.0) - h.magnitude_db(10.0);
            assert!((d - db_oct).abs() < 0.5, "{s:?} {d}");
        }
    }

    #[test]
    fn key_filter_bandpass_is_unity_at_center() {
        let c = key_filter(6, 1000.0, 48_000.0);
        assert!(c.magnitude_db(1000.0, 48_000.0).abs() < 1e-6);
    }
}
