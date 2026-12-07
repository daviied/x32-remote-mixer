//! Streaming windowed-sinc resampler (one channel) for 44.1/96 kHz <-> 48 kHz. Monitor
//! quality: 32 taps, Blackman window, 512 phases with linear interpolation.

const HALF: usize = 16;
const PHASES: usize = 512;

pub struct Resampler {
    /// Input samples per output sample.
    step: f64,
    table: Vec<f32>,
    hist: Vec<f32>,
    /// Position of the next output, in input samples from hist[0].
    pos: f64,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let step = from as f64 / to as f64;
        let cut = (to as f64 / from as f64).min(1.0) * 0.92;
        let n = 2 * HALF;
        let mut table = vec![0.0f32; (PHASES + 1) * n];
        for p in 0..=PHASES {
            let frac = p as f64 / PHASES as f64;
            for k in 0..n {
                // Tap k is input sample (floor + k - HALF + 1).
                let x = k as f64 - HALF as f64 + 1.0 - frac;
                let s = if x.abs() < 1e-12 {
                    1.0
                } else {
                    (std::f64::consts::PI * cut * x).sin() / (std::f64::consts::PI * cut * x)
                };
                let w = {
                    let t = (x + HALF as f64) / (2.0 * HALF as f64);
                    if !(0.0..=1.0).contains(&t) {
                        0.0
                    } else {
                        0.42 - 0.5 * (2.0 * std::f64::consts::PI * t).cos()
                            + 0.08 * (4.0 * std::f64::consts::PI * t).cos()
                    }
                };
                table[p * n + k] = (cut * s * w) as f32;
            }
        }
        Self {
            step,
            table,
            hist: vec![0.0; HALF],
            pos: (HALF - 1) as f64,
        }
    }

    pub fn is_identity(&self) -> bool {
        self.step == 1.0
    }

    /// Appends the output for `input` to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.is_identity() {
            out.extend_from_slice(input);
            return;
        }
        self.hist.extend_from_slice(input);
        let n = 2 * HALF;
        while self.pos + (HALF as f64) < self.hist.len() as f64 {
            let i = self.pos.floor() as usize;
            let f = (self.pos - i as f64) * PHASES as f64;
            let p = f.floor() as usize;
            let a = (f - p as f64) as f32;
            let (t0, t1) = (
                &self.table[p * n..p * n + n],
                &self.table[(p + 1) * n..(p + 2) * n],
            );
            let x = &self.hist[i + 1 - HALF..i + 1 + HALF];
            let mut acc = 0.0f32;
            for k in 0..n {
                acc += x[k] * (t0[k] + a * (t1[k] - t0[k]));
            }
            out.push(acc);
            self.pos += self.step;
        }
        // Keep what the next call needs.
        let keep_from = (self.pos.floor() as usize + 1).saturating_sub(HALF);
        self.hist.drain(..keep_from);
        self.pos -= keep_from as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, f: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * std::f64::consts::PI * f * i as f64 / rate as f64).sin() as f32 * 0.5)
            .collect()
    }

    fn check(from: u32, to: u32) {
        let mut r = Resampler::new(from, to);
        let x = tone(from, 1000.0, from as usize);
        let mut y = Vec::new();
        for c in x.chunks(64) {
            r.process(c, &mut y);
        }
        let expect = to as usize;
        assert!(
            (y.len() as i64 - expect as i64).abs() < 40,
            "{from}->{to}: {} samples",
            y.len()
        );
        // Output i is the input at i * step - 1 (filter delay).
        let step = from as f64 / to as f64;
        let skip = 200;
        let mut err = 0.0f64;
        for (i, &v) in y.iter().enumerate().take(y.len() - skip).skip(skip) {
            let want =
                (2.0 * std::f64::consts::PI * 1000.0 * (i as f64 * step - 1.0) / from as f64).sin()
                    * 0.5;
            err += (v as f64 - want).powi(2);
        }
        let rms_err = (err / (y.len() - 2 * skip) as f64).sqrt();
        assert!(rms_err < 0.01, "{from}->{to}: rms error {rms_err}");
    }

    #[test]
    fn converts_common_rates() {
        check(44_100, 48_000);
        check(96_000, 48_000);
        check(48_000, 44_100);
        check(48_000, 96_000);
    }

    #[test]
    fn identity_passes_through() {
        let mut r = Resampler::new(48_000, 48_000);
        let mut y = Vec::new();
        r.process(&[0.1, 0.2], &mut y);
        assert_eq!(y, vec![0.1, 0.2]);
    }
}
