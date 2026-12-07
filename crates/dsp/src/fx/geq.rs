//! 31-band graphic EQ: 1/3-octave peaking filters (f64 biquads, RBJ formulas).
//!
//! Stereo (GEQ, TEQ): 01..31 band gains, 32 master. Dual (GEQ2, TEQ2): 01..31 L bands,
//! 32 L master, 33..63 R bands, 64 R master. Gains -15..+15 dB (verify). TEQ uses the same
//! filters as GEQ here (no band interaction correction).

use super::{db, lin, PARS};
use crate::biquad::{design, Biquad, Shape};

pub const BANDS: usize = 31;
pub const FREQS: [f64; BANDS] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0,
    8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];
/// Q of a 1/3-octave band.
const Q: f64 = 4.318;

pub struct Geq {
    fs: f64,
    f: [[Biquad; BANDS]; 2],
    gain: [[f32; BANDS]; 2],
    active: [[bool; BANDS]; 2],
    master: [f32; 2],
}

impl Geq {
    pub fn new(fs: f32) -> Self {
        Self {
            fs: fs as f64,
            f: [[Biquad::default(); BANDS]; 2],
            gain: [[0.0; BANDS]; 2],
            active: [[false; BANDS]; 2],
            master: [1.0; 2],
        }
    }

    pub fn reset(&mut self) {
        for b in self.f.iter_mut().flatten() {
            b.reset();
        }
    }

    pub fn set(&mut self, p: &[f32; PARS], dual: bool, _fs: f32) {
        for s in 0..2 {
            let o = if dual && s == 1 { 32 } else { 0 };
            for b in 0..BANDS {
                let g = lin(p[o + b], -15.0, 15.0);
                // Raw steps are coarse: snap tiny values to flat.
                let g = if g.abs() < 0.05 { 0.0 } else { g };
                if g != self.gain[s][b] {
                    self.gain[s][b] = g;
                    self.f[s][b].c = design(Shape::Peak, FREQS[b], Q, g as f64, self.fs);
                    self.active[s][b] = g != 0.0;
                }
            }
            self.master[s] = db(lin(p[o + 31], -15.0, 15.0));
        }
    }

    pub fn process(&mut self, l: &[f32], r: &[f32], ol: &mut [f32], or: &mut [f32]) {
        for (s, (x, y)) in [(l, &mut *ol), (r, &mut *or)].into_iter().enumerate() {
            y.copy_from_slice(x);
            for b in 0..BANDS {
                if self.active[s][b] {
                    self.f[s][b].process(y);
                }
            }
            let m = self.master[s];
            if m != 1.0 {
                for v in y.iter_mut() {
                    *v *= m;
                }
            }
        }
    }
}
