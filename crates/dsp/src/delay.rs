//! Delay line (X32 channel/output delay, 0.3 .. 500 ms) and the X32 oscillator.

/// Delay with a short crossfade on time changes (no clicks).
pub struct Delay {
    buf: Vec<f32>,
    w: usize,
    on: bool,
    d: usize,
    /// Old delay during a crossfade.
    d_old: usize,
    xf: u32,
    xf_len: u32,
}

impl Delay {
    /// `max_ms` sets the buffer size (allocated here only).
    pub fn new(max_ms: f32, fs: u32) -> Self {
        let n = (max_ms * 0.001 * fs as f32).ceil() as usize + 1;
        Self {
            buf: vec![0.0; n.next_power_of_two()],
            w: 0,
            on: false,
            d: 0,
            d_old: 0,
            xf: 0,
            xf_len: fs / 100,
        }
    }

    pub fn set(&mut self, on: bool, ms: f32, fs: u32) {
        let d = if on {
            ((ms * 0.001 * fs as f32).round() as usize).min(self.buf.len() - 1)
        } else {
            0
        };
        if !self.on && !on {
            return;
        }
        if d != self.d {
            self.d_old = self.d;
            self.d = d;
            self.xf = self.xf_len;
        }
        self.on = on || self.xf > 0;
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        if !self.on {
            return;
        }
        let mask = self.buf.len() - 1;
        for s in buf.iter_mut() {
            self.buf[self.w] = *s;
            let y = self.buf[(self.w + self.buf.len() - self.d) & mask];
            *s = if self.xf > 0 {
                let a = self.xf as f32 / self.xf_len as f32;
                self.xf -= 1;
                let o = self.buf[(self.w + self.buf.len() - self.d_old) & mask];
                o * a + y * (1.0 - a)
            } else {
                y
            };
            self.w = (self.w + 1) & mask;
        }
        if self.d == 0 && self.xf == 0 {
            self.on = false;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OscType {
    Sine,
    Pink,
    White,
}

/// X32 oscillator: sine, pink or white noise. Pink and white are scaled to the same RMS as
/// a sine of the set level.
pub struct Oscillator {
    fs: f64,
    pub kind: OscType,
    phase: f64,
    inc: f64,
    rng: u32,
    pink: [f32; 7],
}

/// Scales the pink filter to unit RMS (measured, as in the sim backend).
const PINK_NORM: f32 = 0.553;
/// Uniform white noise in -1..1 has RMS 1/sqrt(3).
const WHITE_NORM: f32 = 1.732_050_8;

impl Oscillator {
    pub fn new(fs: u32) -> Self {
        Self {
            fs: fs as f64,
            kind: OscType::Sine,
            phase: 0.0,
            inc: 1000.0 / fs as f64,
            rng: 0x9e37_79b9,
            pink: [0.0; 7],
        }
    }

    pub fn set_freq(&mut self, f: f32) {
        self.inc = f as f64 / self.fs;
    }

    #[inline]
    fn white(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// Fills `out` at `rms` (linear). A sine has peak = rms * sqrt(2).
    pub fn fill(&mut self, out: &mut [f32], rms: f32) {
        match self.kind {
            OscType::Sine => {
                let pk = rms * std::f32::consts::SQRT_2;
                for s in out {
                    *s = (self.phase * std::f64::consts::TAU).sin() as f32 * pk;
                    self.phase += self.inc;
                    if self.phase >= 1.0 {
                        self.phase -= 1.0;
                    }
                }
            }
            OscType::White => {
                for s in out {
                    *s = self.white() * WHITE_NORM * rms;
                }
            }
            OscType::Pink => {
                for s in out {
                    let w = self.white();
                    let b = &mut self.pink;
                    // Paul Kellet's refined pink filter (public domain).
                    b[0] = 0.99886 * b[0] + w * 0.055_517_9;
                    b[1] = 0.99332 * b[1] + w * 0.075_075_9;
                    b[2] = 0.96900 * b[2] + w * 0.153_852;
                    b[3] = 0.86650 * b[3] + w * 0.310_485_6;
                    b[4] = 0.55000 * b[4] + w * 0.532_952_2;
                    b[5] = -0.7616 * b[5] - w * 0.016_898;
                    let p = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
                    b[6] = w * 0.115_926;
                    *s = p * PINK_NORM * rms;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_by_samples() {
        let mut d = Delay::new(500.0, 48_000);
        d.set(true, 1.0, 48_000); // 48 samples
        let mut x = vec![0.0; 2000];
        x[0] = 1.0;
        d.process(&mut x);
        // After the crossfade from 0 (10 ms = 480 samples), the impulse at 0 is mixed:
        // a later impulse comes out at exactly 48 samples.
        let mut y = vec![0.0; 200];
        y[10] = 1.0;
        d.process(&mut y);
        assert_eq!(y[58], 1.0);
        assert_eq!(y[10], 0.0);
    }

    #[test]
    fn osc_levels() {
        for k in [OscType::Sine, OscType::White, OscType::Pink] {
            let mut o = Oscillator::new(48_000);
            o.kind = k;
            let mut x = vec![0.0; 96_000];
            o.fill(&mut x, 0.1);
            let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
            assert!((rms / 0.1 - 1.0).abs() < 0.1, "{k:?} {rms}");
        }
    }
}
