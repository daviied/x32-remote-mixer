//! UDP media packets. Header, payload, then a truncated HMAC-SHA256 tag (8 bytes) with the
//! session media key. Both sides get that key from the control-link handshake.
//!
//! Header (14 bytes): "XM", version, kind, stream, flags, seq (u32 BE), ts (u32 BE, 48 kHz).

use anyhow::{bail, ensure, Result};
use hmac::{Hmac, Mac};
use sha2::Sha256;

pub const MAGIC: [u8; 2] = *b"XM";
pub const VERSION: u8 = 1;
pub const HEADER: usize = 14;
pub const TAG: usize = 8;
/// Keep packets below a typical WireGuard MTU (1420) minus IP/UDP headers.
pub const MAX_PAYLOAD: usize = 1300;

/// Stream IDs: 0..=39 input channels, then these.
pub const STREAM_PROGRAM: u8 = 64;
pub const STREAM_METERS: u8 = 65;
pub const STREAM_CONTROL: u8 = 66;

/// Flags.
pub const F_STEREO: u8 = 1;
pub const F_PCM16: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Site -> remote: meter frame.
    Meter = 1,
    /// Site -> remote: one encoded audio frame.
    Audio = 2,
    /// Site -> remote: padding for the Auto bandwidth probe.
    Probe = 3,
    /// Remote -> site: "send media here" (every second).
    Hello = 4,
    /// Remote -> site: receive report (every second).
    Report = 5,
}

impl Kind {
    fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => Kind::Meter,
            2 => Kind::Audio,
            3 => Kind::Probe,
            4 => Kind::Hello,
            5 => Kind::Report,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: Kind,
    pub stream: u8,
    pub flags: u8,
    pub seq: u32,
    pub ts: u32,
}

fn tag(key: &[u8; 32], data: &[u8]) -> [u8; TAG] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("any key length");
    m.update(data);
    let full = m.finalize().into_bytes();
    let mut t = [0u8; TAG];
    t.copy_from_slice(&full[..TAG]);
    t
}

/// Builds a packet into `out` (cleared first).
pub fn seal(key: &[u8; 32], h: &Header, payload: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&[VERSION, h.kind as u8, h.stream, h.flags]);
    out.extend_from_slice(&h.seq.to_be_bytes());
    out.extend_from_slice(&h.ts.to_be_bytes());
    out.extend_from_slice(payload);
    let t = tag(key, out);
    out.extend_from_slice(&t);
}

/// Checks and splits a packet.
pub fn open<'a>(key: &[u8; 32], b: &'a [u8]) -> Result<(Header, &'a [u8])> {
    ensure!(b.len() >= HEADER + TAG, "short packet");
    ensure!(
        b[..2] == MAGIC && b[2] == VERSION,
        "not an x32rm media packet"
    );
    let (body, t) = b.split_at(b.len() - TAG);
    // Constant-time compare.
    let want = tag(key, body);
    if want.iter().zip(t).fold(0u8, |a, (x, y)| a | (x ^ y)) != 0 {
        bail!("bad packet tag");
    }
    let Some(kind) = Kind::from_u8(body[3]) else {
        bail!("unknown packet kind {}", body[3])
    };
    let h = Header {
        kind,
        stream: body[4],
        flags: body[5],
        seq: u32::from_be_bytes(body[6..10].try_into().unwrap()),
        ts: u32::from_be_bytes(body[10..14].try_into().unwrap()),
    };
    Ok((h, &body[HEADER..]))
}

/// `a` is after `b` in wrapping u32 sequence space.
pub fn seq_after(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

/// Remote -> site receive report, per interval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub interval_ms: u32,
    pub packets: u32,
    pub lost: u32,
    pub late: u32,
    pub bytes: u32,
    pub jitter_us: u32,
}

impl Report {
    pub fn encode(&self) -> [u8; 24] {
        let mut b = [0u8; 24];
        for (i, v) in [
            self.interval_ms,
            self.packets,
            self.lost,
            self.late,
            self.bytes,
            self.jitter_us,
        ]
        .iter()
        .enumerate()
        {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
        }
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < 24 {
            return None;
        }
        let g = |i: usize| u32::from_be_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        Some(Self {
            interval_ms: g(0),
            packets: g(1),
            lost: g(2),
            late: g(3),
            bytes: g(4),
            jitter_us: g(5),
        })
    }

    /// Loss in percent of expected packets.
    pub fn loss_pct(&self) -> f64 {
        let exp = self.packets + self.lost;
        if exp == 0 {
            0.0
        } else {
            100.0 * self.lost as f64 / exp as f64
        }
    }

    /// Received rate in kbit/s (payload plus UDP/IP overhead estimate).
    pub fn kbps(&self) -> f64 {
        if self.interval_ms == 0 {
            return 0.0;
        }
        (self.bytes as f64 + self.packets as f64 * 28.0) * 8.0 / self.interval_ms as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_open_roundtrip_and_tamper() {
        let k = [7u8; 32];
        let h = Header {
            kind: Kind::Audio,
            stream: 3,
            flags: F_STEREO,
            seq: 0xfffffffe,
            ts: 960,
        };
        let mut p = Vec::new();
        seal(&k, &h, b"opus-bytes", &mut p);
        let (h2, pl) = open(&k, &p).unwrap();
        assert_eq!(h2, h);
        assert_eq!(pl, b"opus-bytes");
        let mut bad = p.clone();
        bad[HEADER] ^= 1;
        assert!(open(&k, &bad).is_err());
        assert!(open(&[8u8; 32], &p).is_err());
        assert!(open(&k, &p[..10]).is_err());
    }

    #[test]
    fn seq_wraps() {
        assert!(seq_after(1, 0));
        assert!(seq_after(0, u32::MAX));
        assert!(!seq_after(5, 5));
        assert!(!seq_after(u32::MAX, 0));
    }

    #[test]
    fn report_roundtrip() {
        let r = Report {
            interval_ms: 1000,
            packets: 98,
            lost: 2,
            late: 1,
            bytes: 12000,
            jitter_us: 3500,
        };
        assert_eq!(Report::decode(&r.encode()), Some(r));
        assert!((r.loss_pct() - 2.0).abs() < 1e-9);
    }
}
