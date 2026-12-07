//! OSC 1.0 messages as the X32 uses them: big-endian int32/float32, padded strings and blobs.
//! Meter blobs carry little-endian data inside; see [`meter_blob`].

use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Int(i32),
    Float(f32),
    Str(String),
    Blob(Vec<u8>),
}

impl Arg {
    pub fn tag(&self) -> u8 {
        match self {
            Arg::Int(_) => b'i',
            Arg::Float(_) => b'f',
            Arg::Str(_) => b's',
            Arg::Blob(_) => b'b',
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Arg::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_i32(&self) -> Option<i32> {
        match self {
            Arg::Int(i) => Some(*i),
            Arg::Float(f) => Some(*f as i32),
            _ => None,
        }
    }
    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Arg::Float(f) => Some(*f),
            Arg::Int(i) => Some(*i as f32),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub addr: String,
    pub args: Vec<Arg>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DecodeError {
    Truncated,
    BadString,
    BadTag(u8),
    NotOsc,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for DecodeError {}

fn pad4(n: usize) -> usize {
    (n + 3) & !3
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(s.as_bytes());
    let total = pad4(s.len() + 1);
    out.resize(out.len() + total - s.len(), 0);
}

fn read_str(buf: &[u8], i: &mut usize) -> Result<String, DecodeError> {
    let rest = buf.get(*i..).ok_or(DecodeError::Truncated)?;
    let end = rest
        .iter()
        .position(|&b| b == 0)
        .ok_or(DecodeError::Truncated)?;
    // X32 strings are Latin-1 in practice; keep valid UTF-8, map other bytes 1:1.
    let s = match std::str::from_utf8(&rest[..end]) {
        Ok(s) => s.to_string(),
        Err(_) => rest[..end].iter().map(|&b| b as char).collect(),
    };
    *i += pad4(end + 1);
    if *i > buf.len() {
        return Err(DecodeError::Truncated);
    }
    Ok(s)
}

fn read4(buf: &[u8], i: &mut usize) -> Result<[u8; 4], DecodeError> {
    let b = buf.get(*i..*i + 4).ok_or(DecodeError::Truncated)?;
    *i += 4;
    Ok([b[0], b[1], b[2], b[3]])
}

impl Message {
    pub fn new(addr: impl Into<String>, args: Vec<Arg>) -> Self {
        Self {
            addr: addr.into(),
            args,
        }
    }

    /// A message with no type tag string (a "get" request on the X32).
    pub fn query(addr: impl Into<String>) -> Self {
        Self::new(addr, Vec::new())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        self.encode_into(&mut out);
        out
    }

    pub fn encode_into(&self, out: &mut Vec<u8>) {
        put_str(out, &self.addr);
        let mut tags = String::with_capacity(self.args.len() + 1);
        tags.push(',');
        for a in &self.args {
            tags.push(a.tag() as char);
        }
        put_str(out, &tags);
        for a in &self.args {
            match a {
                Arg::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
                Arg::Float(v) => out.extend_from_slice(&v.to_be_bytes()),
                Arg::Str(s) => put_str(out, s),
                Arg::Blob(b) => {
                    out.extend_from_slice(&(b.len() as i32).to_be_bytes());
                    out.extend_from_slice(b);
                    out.resize(out.len() + pad4(b.len()) - b.len(), 0);
                }
            }
        }
    }

    pub fn decode(buf: &[u8]) -> Result<Self, DecodeError> {
        // OSC addresses start with '/'. The X32 also answers `/node` with the bare
        // address "node", so a lowercase letter is accepted too.
        if !buf
            .first()
            .is_some_and(|c| *c == b'/' || c.is_ascii_lowercase())
        {
            return Err(DecodeError::NotOsc);
        }
        let mut i = 0;
        let addr = read_str(buf, &mut i)?;
        let mut args = Vec::new();
        if i >= buf.len() {
            return Ok(Self { addr, args });
        }
        let tags = read_str(buf, &mut i)?;
        let tags = tags.strip_prefix(',').ok_or(DecodeError::BadString)?;
        for t in tags.bytes() {
            args.push(match t {
                b'i' => Arg::Int(i32::from_be_bytes(read4(buf, &mut i)?)),
                b'f' => Arg::Float(f32::from_be_bytes(read4(buf, &mut i)?)),
                b's' => Arg::Str(read_str(buf, &mut i)?),
                b'b' => {
                    let n = i32::from_be_bytes(read4(buf, &mut i)?);
                    let n = usize::try_from(n).map_err(|_| DecodeError::Truncated)?;
                    let b = buf.get(i..i + n).ok_or(DecodeError::Truncated)?.to_vec();
                    i += pad4(n);
                    Arg::Blob(b)
                }
                other => return Err(DecodeError::BadTag(other)),
            });
        }
        Ok(Self { addr, args })
    }
}

/// X32 meter blob: little-endian int32 count, then `count` little-endian float32 values.
pub fn meter_blob(values: &[f32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(4 + values.len() * 4);
    b.extend_from_slice(&(values.len() as i32).to_le_bytes());
    for v in values {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

/// Reads an X32 meter blob back into floats.
pub fn parse_meter_blob(b: &[u8]) -> Option<Vec<f32>> {
    let n = i32::from_le_bytes(b.get(..4)?.try_into().ok()?) as usize;
    let data = b.get(4..4 + n * 4)?;
    Some(
        (0..n)
            .map(|k| f32::from_le_bytes(data[k * 4..k * 4 + 4].try_into().unwrap()))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_matches_x32_examples() {
        // From the protocol document: /ch/01/mix/fader ,f 0.75
        let m = Message::new("/ch/01/mix/fader", vec![Arg::Float(0.75)]);
        let e = m.encode();
        assert_eq!(&e[..20], b"/ch/01/mix/fader\0\0\0\0");
        assert_eq!(&e[20..24], b",f\0\0");
        assert_eq!(&e[24..], &[0x3f, 0x40, 0, 0]);
        // /info with no arguments: address + empty tag string.
        assert_eq!(Message::query("/info").encode(), b"/info\0\0\0,\0\0\0");
    }

    #[test]
    fn roundtrip_all_types() {
        let m = Message::new(
            "/xinfo",
            vec![
                Arg::Str("192.168.0.64".into()),
                Arg::Int(-3),
                Arg::Float(0.5),
                Arg::Blob(vec![1, 2, 3, 4, 5]),
            ],
        );
        assert_eq!(Message::decode(&m.encode()).unwrap(), m);
    }

    #[test]
    fn decode_without_tags() {
        let m = Message::decode(b"/xremote\0\0\0\0").unwrap();
        assert_eq!(m.addr, "/xremote");
        assert!(m.args.is_empty());
    }

    #[test]
    fn decode_rejects_garbage() {
        assert_eq!(Message::decode(b"XX"), Err(DecodeError::NotOsc));
        assert_eq!(
            Message::decode(b"/a\0\0,f\0\0\0\0"),
            Err(DecodeError::Truncated)
        );
        assert!(Message::decode(b"/a\0\0,b\0\0\x7f\xff\xff\xff").is_err());
    }

    #[test]
    fn meter_blob_roundtrip() {
        let v = [0.0, 0.5, 1.0];
        let b = meter_blob(&v);
        assert_eq!(&b[..4], &[3, 0, 0, 0]);
        assert_eq!(parse_meter_blob(&b).unwrap(), v);
    }
}
