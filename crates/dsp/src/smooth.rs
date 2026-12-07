//! Linear parameter smoother. Removes zipper noise from gain changes.

/// Linear ramp to a target over a fixed number of samples.
#[derive(Clone, Copy, Debug)]
pub struct Smoother {
    current: f32,
    target: f32,
    step: f32,
    remaining: u32,
    ramp_len: u32,
}

impl Smoother {
    /// `ramp_ms` at `sample_rate` sets the ramp length. Starts settled at `value`.
    pub fn new(value: f32, sample_rate: u32, ramp_ms: f32) -> Self {
        let ramp_len = ((sample_rate as f32 * ramp_ms / 1000.0).round() as u32).max(1);
        Self {
            current: value,
            target: value,
            step: 0.0,
            remaining: 0,
            ramp_len,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        if target == self.target {
            return;
        }
        self.target = target;
        self.remaining = self.ramp_len;
        self.step = (target - self.current) / self.ramp_len as f32;
    }

    /// Jump to `value` with no ramp.
    pub fn reset(&mut self, value: f32) {
        self.current = value;
        self.target = value;
        self.remaining = 0;
    }

    #[inline]
    pub fn is_settled(&self) -> bool {
        self.remaining == 0
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    #[inline]
    pub fn current(&self) -> f32 {
        self.current
    }

    /// Next sample value.
    #[inline]
    pub fn tick(&mut self) -> f32 {
        if self.remaining > 0 {
            self.remaining -= 1;
            self.current = if self.remaining == 0 {
                self.target
            } else {
                self.current + self.step
            };
        }
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaches_target_exactly() {
        let mut s = Smoother::new(0.0, 48_000, 10.0);
        s.set_target(1.0);
        for _ in 0..480 {
            s.tick();
        }
        assert!(s.is_settled());
        assert_eq!(s.current(), 1.0);
    }

    #[test]
    fn ramp_is_monotonic_and_has_no_large_steps() {
        let mut s = Smoother::new(0.0, 48_000, 10.0);
        s.set_target(1.0);
        let mut prev = 0.0;
        for _ in 0..480 {
            let v = s.tick();
            assert!(v >= prev);
            assert!(v - prev <= 1.0 / 480.0 + 1e-6);
            prev = v;
        }
    }

    #[test]
    fn retarget_mid_ramp() {
        let mut s = Smoother::new(0.0, 1000, 10.0);
        s.set_target(1.0);
        for _ in 0..5 {
            s.tick();
        }
        s.set_target(0.0);
        for _ in 0..10 {
            s.tick();
        }
        assert_eq!(s.current(), 0.0);
    }
}
