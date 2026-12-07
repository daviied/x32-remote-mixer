//! Meter frames on the wire: peak and RMS per input channel as 8-bit dB codes.
//!
//! Code 0 = silence (below -90 dBFS). Otherwise dB = (code - 1) / 2 - 90, so 0.5 dB steps up
//! to +37 dBFS.

pub const FLOOR_DB: f32 = -90.0;

pub fn to_code(lin: f32) -> u8 {
    if lin.is_nan() || lin <= 0.0 {
        return 0;
    }
    let db = 20.0 * lin.log10();
    if db < FLOOR_DB {
        return 0;
    }
    (((db - FLOOR_DB) * 2.0).round() + 1.0).min(255.0) as u8
}

pub fn from_code(c: u8) -> f32 {
    if c == 0 {
        0.0
    } else {
        10f32.powf(((c as f32 - 1.0) / 2.0 + FLOOR_DB) / 20.0)
    }
}

/// Payload: n, then n peak codes, then n RMS codes.
pub fn encode(peak: &[f32], rms: &[f32], out: &mut Vec<u8>) {
    let n = peak.len().min(rms.len()).min(255);
    out.clear();
    out.push(n as u8);
    out.extend(peak[..n].iter().map(|&v| to_code(v)));
    out.extend(rms[..n].iter().map(|&v| to_code(v)));
}

/// Returns (peak, rms) linear values.
pub fn decode(b: &[u8]) -> Option<(Vec<f32>, Vec<f32>)> {
    let n = *b.first()? as usize;
    if b.len() < 1 + 2 * n {
        return None;
    }
    let p = b[1..1 + n].iter().map(|&c| from_code(c)).collect();
    let r = b[1 + n..1 + 2 * n].iter().map(|&c| from_code(c)).collect();
    Some((p, r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_half_db() {
        assert_eq!(to_code(0.0), 0);
        assert_eq!(to_code(1e-6), 0);
        for db in [-89.5f32, -60.0, -18.0, -0.5, 0.0, 6.0] {
            let v = 10f32.powf(db / 20.0);
            let back = 20.0 * from_code(to_code(v)).log10();
            assert!((back - db).abs() <= 0.26, "{db} -> {back}");
        }
    }

    #[test]
    fn frame_roundtrip() {
        let mut b = Vec::new();
        encode(&[0.5, 0.0, 1.0], &[0.25, 0.0, 0.7], &mut b);
        assert_eq!(b.len(), 7);
        let (p, r) = decode(&b).unwrap();
        assert!((p[0] - 0.5).abs() < 0.02 && p[1] == 0.0 && (r[2] - 0.7).abs() < 0.03);
        assert!(decode(&b[..4]).is_none());
    }
}
