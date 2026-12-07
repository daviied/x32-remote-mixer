//! Gain and pan helpers. The exact X32 fader and pan laws come in Phase 2/4.

/// dB to linear gain. -inf below -144 dB.
#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    if db <= -144.0 {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

/// Linear gain to dB. -144 dB floor.
#[inline]
pub fn lin_to_db(lin: f32) -> f32 {
    if lin <= 1e-7 {
        -144.0
    } else {
        20.0 * lin.log10()
    }
}

/// Constant-power pan. `pan` in -1 (left) ..= +1 (right). Returns (left, right) gains.
/// Placeholder until the X32 pan law is implemented.
#[inline]
pub fn pan_constant_power(pan: f32) -> (f32, f32) {
    let p = (pan.clamp(-1.0, 1.0) + 1.0) * 0.25 * std::f32::consts::PI;
    (p.cos(), p.sin())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_roundtrip() {
        for db in [-60.0f32, -10.0, 0.0, 6.0, 10.0] {
            assert!((lin_to_db(db_to_lin(db)) - db).abs() < 1e-4);
        }
        assert_eq!(db_to_lin(-200.0), 0.0);
    }

    #[test]
    fn pan_center_is_minus_3db() {
        let (l, r) = pan_constant_power(0.0);
        assert!((l - r).abs() < 1e-6);
        assert!((lin_to_db(l) + 3.0103).abs() < 1e-3);
        let (l, r) = pan_constant_power(-1.0);
        assert!((l - 1.0).abs() < 1e-6 && r.abs() < 1e-6);
    }
}
