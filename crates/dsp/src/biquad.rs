//! f64 biquads (transposed direct form II) and filter design (RBJ cookbook formulas, bilinear
//! transform). f64 keeps low-frequency bands (HPF, low EQ) clean at 96 kHz.

use std::f64::consts::PI;

/// Normalized coefficients (a0 = 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Coeffs {
    pub const IDENTITY: Coeffs = Coeffs {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    fn norm(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// Magnitude in dB at `f` Hz.
    pub fn magnitude_db(&self, f: f64, fs: f64) -> f64 {
        let w = 2.0 * PI * f / fs;
        let (c1, s1) = (w.cos(), -w.sin());
        let (c2, s2) = ((2.0 * w).cos(), -(2.0 * w).sin());
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = self.b1 * s1 + self.b2 * s2;
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = self.a1 * s1 + self.a2 * s2;
        10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di)).log10()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// 2nd-order low-pass / high-pass with Q.
    LowPass,
    HighPass,
    /// 1st-order low-pass / high-pass (Q ignored).
    LowPass1,
    HighPass1,
    /// Band-pass, 0 dB at the center.
    BandPass,
    Peak,
    LowShelf,
    HighShelf,
}

/// Designs one biquad. `f` is clamped below Nyquist.
pub fn design(shape: Shape, f: f64, q: f64, gain_db: f64, fs: f64) -> Coeffs {
    let f = f.clamp(1.0, fs * 0.49);
    let q = q.max(0.05);
    let w0 = 2.0 * PI * f / fs;
    let (cs, sn) = (w0.cos(), w0.sin());
    let alpha = sn / (2.0 * q);
    let a = 10f64.powf(gain_db / 40.0);
    match shape {
        Shape::LowPass => Coeffs::norm(
            (1.0 - cs) / 2.0,
            1.0 - cs,
            (1.0 - cs) / 2.0,
            1.0 + alpha,
            -2.0 * cs,
            1.0 - alpha,
        ),
        Shape::HighPass => Coeffs::norm(
            (1.0 + cs) / 2.0,
            -(1.0 + cs),
            (1.0 + cs) / 2.0,
            1.0 + alpha,
            -2.0 * cs,
            1.0 - alpha,
        ),
        Shape::BandPass => Coeffs::norm(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
        Shape::Peak => Coeffs::norm(
            1.0 + alpha * a,
            -2.0 * cs,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cs,
            1.0 - alpha / a,
        ),
        Shape::LowShelf => {
            let k = 2.0 * a.sqrt() * alpha;
            Coeffs::norm(
                a * ((a + 1.0) - (a - 1.0) * cs + k),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cs),
                a * ((a + 1.0) - (a - 1.0) * cs - k),
                (a + 1.0) + (a - 1.0) * cs + k,
                -2.0 * ((a - 1.0) + (a + 1.0) * cs),
                (a + 1.0) + (a - 1.0) * cs - k,
            )
        }
        Shape::HighShelf => {
            let k = 2.0 * a.sqrt() * alpha;
            Coeffs::norm(
                a * ((a + 1.0) + (a - 1.0) * cs + k),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cs),
                a * ((a + 1.0) + (a - 1.0) * cs - k),
                (a + 1.0) - (a - 1.0) * cs + k,
                2.0 * ((a - 1.0) - (a + 1.0) * cs),
                (a + 1.0) - (a - 1.0) * cs - k,
            )
        }
        Shape::LowPass1 | Shape::HighPass1 => {
            let k = (w0 / 2.0).tan();
            let a1 = (k - 1.0) / (k + 1.0);
            if shape == Shape::LowPass1 {
                let b0 = k / (1.0 + k);
                Coeffs {
                    b0,
                    b1: b0,
                    b2: 0.0,
                    a1,
                    a2: 0.0,
                }
            } else {
                let b0 = 1.0 / (1.0 + k);
                Coeffs {
                    b0,
                    b1: -b0,
                    b2: 0.0,
                    a1,
                    a2: 0.0,
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    pub c: Coeffs,
    z1: f64,
    z2: f64,
}

impl Default for Biquad {
    fn default() -> Self {
        Self {
            c: Coeffs::IDENTITY,
            z1: 0.0,
            z2: 0.0,
        }
    }
}

impl Biquad {
    pub fn new(c: Coeffs) -> Self {
        Self {
            c,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline(always)]
    pub fn tick(&mut self, x: f64) -> f64 {
        let c = &self.c;
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }

    /// In place, f32 buffer, f64 state.
    pub fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            *s = self.tick(*s as f64) as f32;
        }
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    #[test]
    fn peak_gain_at_center() {
        let c = design(Shape::Peak, 1000.0, 2.0, 6.0, FS);
        assert!((c.magnitude_db(1000.0, FS) - 6.0).abs() < 1e-6);
        assert!(c.magnitude_db(50.0, FS).abs() < 0.1);
        assert!(c.magnitude_db(15000.0, FS).abs() < 0.1);
    }

    #[test]
    fn shelves_reach_full_gain() {
        let ls = design(Shape::LowShelf, 200.0, 0.707, -9.0, FS);
        assert!((ls.magnitude_db(20.0, FS) + 9.0).abs() < 0.2);
        assert!(ls.magnitude_db(10000.0, FS).abs() < 0.1);
        let hs = design(Shape::HighShelf, 5000.0, 0.707, 4.0, FS);
        assert!((hs.magnitude_db(20000.0, FS) - 4.0).abs() < 0.3);
        assert!(hs.magnitude_db(100.0, FS).abs() < 0.05);
    }

    #[test]
    fn highpass_is_minus_3db_at_cutoff_butterworth() {
        let c = design(
            Shape::HighPass,
            100.0,
            std::f64::consts::FRAC_1_SQRT_2,
            0.0,
            FS,
        );
        assert!((c.magnitude_db(100.0, FS) + 3.01).abs() < 0.02);
        // 12 dB/oct below cutoff.
        let d = c.magnitude_db(25.0, FS) - c.magnitude_db(12.5, FS);
        assert!((d - 12.0).abs() < 0.3, "{d}");
        let c1 = design(Shape::HighPass1, 100.0, 0.0, 0.0, FS);
        assert!((c1.magnitude_db(100.0, FS) + 3.01).abs() < 0.02);
    }

    #[test]
    fn low_frequency_stability_at_96k() {
        // 20 Hz HPF at 96 kHz in f64: a step response settles to 0.
        let mut b = Biquad::new(design(Shape::HighPass, 20.0, 0.707, 0.0, 96_000.0));
        let mut y = 0.0;
        for _ in 0..96_000 * 2 {
            y = b.tick(1.0);
        }
        assert!(y.abs() < 1e-6, "{y}");
    }

    #[test]
    fn processing_matches_design_response() {
        // A sine at 1 kHz through a +6 dB peak comes out at +6 dB.
        let mut b = Biquad::new(design(Shape::Peak, 1000.0, 1.0, 6.0, FS));
        let n = 48_000;
        let (mut pin, mut pout) = (0.0, 0.0);
        for i in 0..n {
            let x = (2.0 * PI * 1000.0 * i as f64 / FS).sin();
            let y = b.tick(x);
            if i > n / 2 {
                pin += x * x;
                pout += y * y;
            }
        }
        let db = 10.0 * (pout / pin).log10();
        assert!((db - 6.0).abs() < 0.01, "{db}");
    }
}
