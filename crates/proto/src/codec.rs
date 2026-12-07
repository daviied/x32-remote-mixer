//! Messages and the authenticated frame codec (no I/O).

use anyhow::{bail, ensure, Context, Result};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use x32osc::Value;

type HmacSha256 = Hmac<Sha256>;

const MAC_LEN: usize = 16;
/// Largest frame body (a full snapshot is about 150 kB).
pub const MAX_FRAME: usize = 4 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Site,
    Remote,
}

/// Control channel messages.
#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Hello {
        version: u16,
        role: Role,
        tree_hash: u64,
        nonce: [u8; 16],
        name: String,
    },
    /// Sender time in ms; the peer answers with `HeartbeatAck` (RTT).
    Heartbeat {
        t_ms: u64,
    },
    HeartbeatAck {
        t_ms: u64,
    },
    /// Every parameter. `authoritative`: the receiver takes all of it (conflict policy).
    Snapshot {
        authoritative: bool,
        values: Vec<(u32, Value)>,
    },
    /// One parameter change. `origin` is the sender's change origin code, `seq` its sequence.
    Delta {
        id: u32,
        value: Value,
        origin: u8,
        seq: u64,
    },
    /// Scene event: kind 0 = loaded, 1 = saved; slot number.
    Scene {
        kind: u8,
        slot: u16,
    },
    /// Channels (0-based engine inputs) whose real audio the remote wants (solo).
    SoloRequest {
        channels: Vec<u8>,
    },
    /// Bandwidth mode now in use (site -> remote): 0 low, 1 medium, 2 high.
    Mode {
        mode: u8,
    },
    /// Media receive report (remote -> site).
    Report {
        received: u32,
        lost: u32,
        late: u32,
        jitter_us: u32,
    },
    /// Free-form status (JSON text).
    Stats {
        json: String,
    },
}

impl Msg {
    fn kind(&self) -> u8 {
        match self {
            Msg::Hello { .. } => 1,
            Msg::Heartbeat { .. } => 2,
            Msg::HeartbeatAck { .. } => 3,
            Msg::Snapshot { .. } => 4,
            Msg::Delta { .. } => 5,
            Msg::Scene { .. } => 6,
            Msg::SoloRequest { .. } => 7,
            Msg::Mode { .. } => 8,
            Msg::Report { .. } => 9,
            Msg::Stats { .. } => 10,
        }
    }
}

// ---- payload encoding ------------------------------------------------------------------

fn put_str(b: &mut Vec<u8>, s: &str) {
    let s = &s.as_bytes()[..s.len().min(u16::MAX as usize)];
    b.extend((s.len() as u16).to_be_bytes());
    b.extend(s);
}

fn put_value(b: &mut Vec<u8>, v: &Value) {
    match v {
        Value::F(f) => {
            b.push(0);
            b.extend(f.to_be_bytes());
        }
        Value::I(i) => {
            b.push(1);
            b.extend(i.to_be_bytes());
        }
        Value::S(s) => {
            b.push(2);
            put_str(b, s);
        }
    }
}

struct Rd<'a>(&'a [u8]);

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(self.0.len() >= n, "short payload");
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into()?))
    }
    fn str(&mut self) -> Result<String> {
        let n = self.u16()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    fn value(&mut self) -> Result<Value> {
        Ok(match self.u8()? {
            0 => Value::F(f32::from_be_bytes(self.take(4)?.try_into()?)),
            1 => Value::I(self.u32()? as i32),
            2 => Value::S(self.str()?),
            t => bail!("bad value tag {t}"),
        })
    }
}

fn encode_payload(m: &Msg, b: &mut Vec<u8>) {
    match m {
        Msg::Hello {
            version,
            role,
            tree_hash,
            nonce,
            name,
        } => {
            b.extend(version.to_be_bytes());
            b.push(matches!(role, Role::Remote) as u8);
            b.extend(tree_hash.to_be_bytes());
            b.extend(nonce);
            put_str(b, name);
        }
        Msg::Heartbeat { t_ms } | Msg::HeartbeatAck { t_ms } => b.extend(t_ms.to_be_bytes()),
        Msg::Snapshot {
            authoritative,
            values,
        } => {
            b.push(*authoritative as u8);
            b.extend((values.len() as u32).to_be_bytes());
            for (id, v) in values {
                b.extend(id.to_be_bytes());
                put_value(b, v);
            }
        }
        Msg::Delta {
            id,
            value,
            origin,
            seq,
        } => {
            b.extend(id.to_be_bytes());
            put_value(b, value);
            b.push(*origin);
            b.extend(seq.to_be_bytes());
        }
        Msg::Scene { kind, slot } => {
            b.push(*kind);
            b.extend(slot.to_be_bytes());
        }
        Msg::SoloRequest { channels } => {
            b.push(channels.len().min(255) as u8);
            b.extend(&channels[..channels.len().min(255)]);
        }
        Msg::Mode { mode } => b.push(*mode),
        Msg::Report {
            received,
            lost,
            late,
            jitter_us,
        } => {
            for v in [received, lost, late, jitter_us] {
                b.extend(v.to_be_bytes());
            }
        }
        Msg::Stats { json } => put_str(b, json),
    }
}

fn decode_payload(kind: u8, p: &[u8]) -> Result<Msg> {
    let mut r = Rd(p);
    let m = match kind {
        1 => Msg::Hello {
            version: r.u16()?,
            role: if r.u8()? == 1 {
                Role::Remote
            } else {
                Role::Site
            },
            tree_hash: r.u64()?,
            nonce: r.take(16)?.try_into()?,
            name: r.str()?,
        },
        2 => Msg::Heartbeat { t_ms: r.u64()? },
        3 => Msg::HeartbeatAck { t_ms: r.u64()? },
        4 => {
            let authoritative = r.u8()? != 0;
            let n = r.u32()? as usize;
            ensure!(n <= 100_000, "snapshot too large");
            let mut values = Vec::with_capacity(n);
            for _ in 0..n {
                values.push((r.u32()?, r.value()?));
            }
            Msg::Snapshot {
                authoritative,
                values,
            }
        }
        5 => Msg::Delta {
            id: r.u32()?,
            value: r.value()?,
            origin: r.u8()?,
            seq: r.u64()?,
        },
        6 => Msg::Scene {
            kind: r.u8()?,
            slot: r.u16()?,
        },
        7 => {
            let n = r.u8()? as usize;
            Msg::SoloRequest {
                channels: r.take(n)?.to_vec(),
            }
        }
        8 => Msg::Mode { mode: r.u8()? },
        9 => Msg::Report {
            received: r.u32()?,
            lost: r.u32()?,
            late: r.u32()?,
            jitter_us: r.u32()?,
        },
        10 => Msg::Stats { json: r.str()? },
        k => bail!("unknown message type {k}"),
    };
    ensure!(r.0.is_empty(), "trailing bytes in message type {kind}");
    Ok(m)
}

fn mac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = HmacSha256::new_from_slice(key).expect("hmac takes any key length");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

/// Key for the hello frames.
pub fn hello_key(psk: &str) -> [u8; 32] {
    mac(psk.as_bytes(), &[b"x32rm-hello"])
}

/// Session key from both hello nonces.
pub fn session_key(psk: &str, site: &[u8; 16], remote: &[u8; 16]) -> [u8; 32] {
    mac(psk.as_bytes(), &[b"x32rm-session", site, remote])
}

/// UDP media key for one session.
pub fn media_key(session: &[u8; 32]) -> [u8; 32] {
    mac(session, &[b"x32rm-media"])
}

/// Frame codec for one connection: own send sequence, last receive sequence, current keys.
pub struct Codec {
    tx_key: [u8; 32],
    rx_key: [u8; 32],
    tx_seq: u64,
    rx_seq: u64,
}

impl Codec {
    pub fn new(key: [u8; 32]) -> Self {
        Self {
            tx_key: key,
            rx_key: key,
            tx_seq: 0,
            rx_seq: 0,
        }
    }

    /// Switches to the session key. Sequence numbers restart.
    pub fn rekey(&mut self, key: [u8; 32]) {
        *self = Self::new(key);
    }

    /// Full frame, length prefix included.
    pub fn encode(&mut self, m: &Msg) -> Vec<u8> {
        self.tx_seq += 1;
        let mut body = Vec::with_capacity(64);
        body.push(m.kind());
        body.extend(self.tx_seq.to_be_bytes());
        encode_payload(m, &mut body);
        let t = mac(&self.tx_key, &[&body]);
        let mut f = Vec::with_capacity(4 + body.len() + MAC_LEN);
        f.extend(((body.len() + MAC_LEN) as u32).to_be_bytes());
        f.extend(&body);
        f.extend(&t[..MAC_LEN]);
        f
    }

    /// Checks and decodes one frame body (without the length prefix).
    pub fn decode(&mut self, frame: &[u8]) -> Result<Msg> {
        ensure!(frame.len() >= 9 + MAC_LEN, "frame too short");
        let (body, tag) = frame.split_at(frame.len() - MAC_LEN);
        let want = mac(&self.rx_key, &[body]);
        // Constant-time compare.
        let diff = want[..MAC_LEN]
            .iter()
            .zip(tag)
            .fold(0u8, |d, (a, b)| d | (a ^ b));
        ensure!(diff == 0, "bad MAC (wrong pre-shared key?)");
        let seq = u64::from_be_bytes(body[1..9].try_into()?);
        ensure!(
            seq > self.rx_seq,
            "replayed or reordered frame ({seq} after {})",
            self.rx_seq
        );
        self.rx_seq = seq;
        decode_payload(body[0], &body[9..]).context("decode")
    }
}

/// Hash of the parameter tree (paths and kinds), so both sides agree on parameter IDs.
pub fn tree_hash(t: &x32osc::Tree) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in &t.params {
        for b in p.path.bytes().chain(format!("{:?}", p.kind).bytes()) {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Msg> {
        vec![
            Msg::Hello {
                version: 1,
                role: Role::Remote,
                tree_hash: 42,
                nonce: [7; 16],
                name: "pi4".into(),
            },
            Msg::Heartbeat { t_ms: 123 },
            Msg::HeartbeatAck { t_ms: 124 },
            Msg::Snapshot {
                authoritative: true,
                values: vec![
                    (1, Value::F(0.5)),
                    (2, Value::I(-3)),
                    (3, Value::S("Kick".into())),
                ],
            },
            Msg::Delta {
                id: 9,
                value: Value::F(0.25),
                origin: 3,
                seq: 77,
            },
            Msg::Scene { kind: 0, slot: 12 },
            Msg::SoloRequest {
                channels: vec![0, 5],
            },
            Msg::Mode { mode: 2 },
            Msg::Report {
                received: 1,
                lost: 2,
                late: 3,
                jitter_us: 4,
            },
            Msg::Stats { json: "{}".into() },
        ]
    }

    #[test]
    fn round_trip_every_message() {
        let k = hello_key("secret-psk");
        let (mut a, mut b) = (Codec::new(k), Codec::new(k));
        for m in all() {
            let f = a.encode(&m);
            let len = u32::from_be_bytes(f[..4].try_into().unwrap()) as usize;
            assert_eq!(len, f.len() - 4);
            assert_eq!(b.decode(&f[4..]).unwrap(), m);
        }
    }

    #[test]
    fn wrong_key_tamper_and_replay_fail() {
        let (mut a, mut b) = (Codec::new(hello_key("one")), Codec::new(hello_key("two")));
        let f = a.encode(&Msg::Mode { mode: 1 });
        assert!(b.decode(&f[4..]).is_err());
        let mut b = Codec::new(hello_key("one"));
        let mut t = f.clone();
        t[10] ^= 1;
        assert!(b.decode(&t[4..]).is_err());
        assert!(b.decode(&f[4..]).is_ok());
        assert!(b.decode(&f[4..]).is_err(), "replay");
    }

    #[test]
    fn session_keys_differ_per_nonce() {
        assert_ne!(
            session_key("k", &[1; 16], &[2; 16]),
            session_key("k", &[1; 16], &[3; 16])
        );
    }

    #[test]
    fn tree_hash_is_stable() {
        let t = x32osc::Tree::x32();
        assert_eq!(tree_hash(t), tree_hash(t));
    }
}
