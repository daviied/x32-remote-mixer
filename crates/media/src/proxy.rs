//! Meter proxy: pink noise whose RMS and peak follow the engine meters, so the X32 channel
//! meters (and its own gate/compressor GR, which react to this signal) read about right.
//!
//! RMS: pink noise at the target RMS, gain glides over ~30 ms. Peak: pink noise has a crest
//! factor of about 12 dB; when the target crest is higher, one short half-sine burst at the
//! peak level goes in per meter period (the X32 meter holds peaks).

use dsp::delay::{OscType, Oscillator};

/// Pink noise crest factor (peak / RMS), about 12 dB.
const NOISE_CREST: f32 = 4.0;

pub struct Proxy {
    osc: Oscillator,
    gain: f32,
    target_rms: f32,
    peak: f32,
    coef: f32,
    burst_len: usize,
    burst_pos: usize,
    /// Samples until the next burst may start.
    period: usize,
    since: usize,
    buf: Vec<f32>,
}

impl Proxy {
    /// `meter_hz`: meter frames per second (period for peak bursts).
    pub fn new(rate: u32, meter_hz: u32, seed: u32) -> Self {
        let mut osc = Oscillator::new(rate);
        osc.kind = OscType::Pink;
        // Different noise per channel.
        let mut skip = vec![0.0; (seed as usize % 997) + 1];
        osc.fill(&mut skip, 1.0);
        Self {
            osc,
            gain: 0.0,
            target_rms: 0.0,
            peak: 0.0,
            coef: 1.0 - (-1.0 / (0.03 * rate as f32)).exp(),
            burst_len: (rate / 2000) as usize,
            burst_pos: usize::MAX,
            period: (rate / meter_hz.max(1)) as usize,
            since: 0,
            buf: Vec::new(),
        }
    }

    pub fn set_meter_hz(&mut self, rate: u32, hz: u32) {
        self.period = (rate / hz.max(1)) as usize;
    }

    /// New meter values (linear peak and RMS).
    pub fn set(&mut self, peak: f32, rms: f32) {
        self.target_rms = rms.max(0.0);
        self.peak = peak.max(0.0);
    }

    /// Writes proxy samples into `out`.
    pub fn fill(&mut self, out: &mut [f32]) {
        self.buf.resize(out.len(), 0.0);
        self.osc.fill(&mut self.buf, 1.0);
        // Burst energy counts in the RMS: take it off the noise.
        let bursts = self.peak > self.target_rms * NOISE_CREST && self.peak > 1e-5;
        let burst_ms = if bursts {
            self.peak * self.peak * 0.5 * self.burst_len as f32 / self.period.max(1) as f32
        } else {
            0.0
        };
        let noise_rms = (self.target_rms * self.target_rms - burst_ms)
            .max(0.0)
            .sqrt();
        for (o, &n) in out.iter_mut().zip(&self.buf) {
            self.gain += (noise_rms - self.gain) * self.coef;
            let mut v = n * self.gain;
            // Keep noise peaks under the target peak.
            if self.peak > 0.0 {
                v = v.clamp(-self.peak, self.peak);
            }
            if self.burst_pos < self.burst_len {
                let x = std::f32::consts::PI * self.burst_pos as f32 / self.burst_len as f32;
                let b = self.peak * x.sin();
                if b.abs() > v.abs() {
                    v = b;
                }
                self.burst_pos += 1;
            }
            *o = v;
        }
        self.since += out.len();
        if self.since >= self.period {
            self.since = 0;
            if bursts {
                self.burst_pos = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(p: &mut Proxy, n: usize) -> (f32, f32) {
        let mut v = vec![0.0; n];
        let mut pk = 0.0f32;
        let mut ss = 0.0f64;
        for c in v.chunks_mut(480) {
            p.fill(c);
            for &x in c.iter() {
                pk = pk.max(x.abs());
                ss += (x * x) as f64;
            }
        }
        (pk, (ss / n as f64).sqrt() as f32)
    }

    #[test]
    fn follows_rms_and_peak() {
        let mut p = Proxy::new(48_000, 30, 1);
        let (peak, rms) = (0.5, 0.05); // crest 20 dB
        p.set(peak, rms);
        measure(&mut p, 9600); // settle
        let (pk, r) = measure(&mut p, 48_000);
        let db = |x: f32| 20.0 * x.log10();
        assert!((db(r) - db(rms)).abs() < 1.5, "rms {} dB", db(r));
        assert!((db(pk) - db(peak)).abs() < 0.5, "peak {} dB", db(pk));
    }

    #[test]
    fn silence_is_silent() {
        let mut p = Proxy::new(48_000, 10, 2);
        p.set(0.0, 0.0);
        let (pk, _) = measure(&mut p, 4800);
        assert_eq!(pk, 0.0);
    }

    #[test]
    fn low_crest_needs_no_bursts() {
        let mut p = Proxy::new(48_000, 30, 3);
        p.set(0.2, 0.1); // 6 dB crest: noise is clipped at the peak
        measure(&mut p, 9600);
        let (pk, r) = measure(&mut p, 48_000);
        assert!(pk <= 0.2 + 1e-6);
        assert!((20.0 * (r / 0.1).log10()).abs() < 2.0, "rms {r}");
    }
}
