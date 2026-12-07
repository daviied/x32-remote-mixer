//! Value kinds of the X32 parameter tree.
//!
//! Continuous parameters travel as OSC floats 0.0..=1.0 and map to real units with a
//! linear, logarithmic or fader law. Enums, switches, ints and bitmaps travel as OSC ints.
//! Each kind also has the text form used by `/node` replies and `.scn` files.

use crate::osc::Arg;

/// Text format of a continuous value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fmt {
    /// Fixed decimals, minus sign only.
    Dec(u8),
    /// Fixed decimals, always signed ("+0.0").
    Signed(u8),
    /// Frequency: "124.7" below 1 kHz, "1k97" / "10k02" from 1 kHz.
    Freq,
    /// About 3 significant digits ("0.02", "1.50", "151", "2000").
    Sig,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// X32 4-segment fader law, -oo..+10 dB. `steps` = 1024 (faders) or 161 (some levels).
    Fader {
        steps: u16,
    },
    Lin {
        min: f32,
        max: f32,
        steps: u16,
        fmt: Fmt,
    },
    Log {
        min: f32,
        max: f32,
        steps: u16,
        fmt: Fmt,
    },
    Enum(&'static [&'static str]),
    /// OFF / ON.
    Bool,
    Int {
        min: i32,
        max: i32,
    },
    Str {
        max: u8,
    },
    /// Bitmap shown as "%0101" (most significant bit first). Bit 0 = first item (for example DCA 1).
    Bits {
        n: u8,
    },
}

/// A stored parameter value. Continuous kinds hold the normalized float.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    F(f32),
    I(i32),
    S(String),
}

impl Value {
    pub fn as_f32(&self) -> f32 {
        match self {
            Value::F(f) => *f,
            Value::I(i) => *i as f32,
            Value::S(_) => 0.0,
        }
    }
    pub fn as_i32(&self) -> i32 {
        match self {
            Value::F(f) => *f as i32,
            Value::I(i) => *i,
            Value::S(_) => 0,
        }
    }
    pub fn as_str(&self) -> &str {
        match self {
            Value::S(s) => s,
            _ => "",
        }
    }
}

/// Fader float (0..1) to dB. 0.0 gives -inf.
pub fn fader_to_db(f: f32) -> f32 {
    let f = f.clamp(0.0, 1.0);
    if f >= 0.5 {
        f * 40.0 - 30.0
    } else if f >= 0.25 {
        f * 80.0 - 50.0
    } else if f >= 0.0625 {
        f * 160.0 - 70.0
    } else if f > 0.0 {
        f * 480.0 - 90.0
    } else {
        f32::NEG_INFINITY
    }
}

/// dB to fader float. -90 dB and below give 0.0; +10 dB and above give 1.0.
pub fn db_to_fader(db: f32) -> f32 {
    let f = if db <= -90.0 {
        0.0
    } else if db < -60.0 {
        (db + 90.0) / 480.0
    } else if db < -30.0 {
        (db + 70.0) / 160.0
    } else if db < -10.0 {
        (db + 50.0) / 80.0
    } else {
        (db + 30.0) / 40.0
    };
    f.clamp(0.0, 1.0)
}

fn quantize(f: f32, steps: u16) -> f32 {
    let f = if f.is_nan() { 0.0 } else { f.clamp(0.0, 1.0) };
    if steps < 2 {
        return f;
    }
    let n = (steps - 1) as f32;
    (f * n).round() / n
}

/// Rounds to `d` decimals and removes negative zero ("-0.0" -> "0.0").
fn round_to(v: f32, d: u8) -> f32 {
    let k = 10f32.powi(d as i32);
    let r = (v * k).round() / k;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn fmt_num(v: f32, fmt: Fmt) -> String {
    match fmt {
        Fmt::Dec(d) => format!("{:.*}", d as usize, round_to(v, d)),
        Fmt::Signed(d) => {
            let s = format!("{:.*}", d as usize, round_to(v, d));
            if s.starts_with('-') {
                s
            } else {
                format!("+{s}")
            }
        }
        Fmt::Freq => {
            if v < 999.95 {
                format!("{v:.1}")
            } else {
                let k = (v / 10.0).round() / 100.0;
                let s = format!("{k:.2}");
                s.replacen('.', "k", 1)
            }
        }
        Fmt::Sig => {
            let a = v.abs();
            if a >= 100.0 {
                format!("{v:.0}")
            } else if a >= 10.0 {
                format!("{v:.1}")
            } else {
                format!("{v:.2}")
            }
        }
    }
}

/// Parses a number in any X32 text form: "+1.5", "-oo", "1k97", "10k02", "2.5k".
fn parse_num(s: &str) -> Option<f32> {
    let s = s.trim();
    if s == "-oo" || s == "-inf" {
        return Some(f32::NEG_INFINITY);
    }
    if let Some((a, b)) = s.split_once(['k', 'K']) {
        let whole: f32 = if a.is_empty() { 0.0 } else { a.parse().ok()? };
        let frac = if b.is_empty() {
            0.0
        } else if b.contains('.') {
            return None;
        } else {
            format!("0.{b}").parse::<f32>().ok()?
        };
        if a.contains('.') {
            // "2.5k"
            return b.is_empty().then_some(whole * 1000.0);
        }
        return Some((whole + frac) * 1000.0);
    }
    s.trim_start_matches('+').parse().ok()
}

impl Kind {
    /// OSC type tag used on the wire.
    pub fn tag(&self) -> u8 {
        match self {
            Kind::Fader { .. } | Kind::Lin { .. } | Kind::Log { .. } => b'f',
            Kind::Str { .. } => b's',
            _ => b'i',
        }
    }

    pub fn is_continuous(&self) -> bool {
        self.tag() == b'f'
    }

    /// Normalized float to real units (dB, Hz, ms, ...). Fader: dB (-inf at 0).
    pub fn to_real(&self, f: f32) -> f32 {
        let f = f.clamp(0.0, 1.0);
        match *self {
            Kind::Fader { .. } => fader_to_db(f),
            Kind::Lin { min, max, .. } => min + f * (max - min),
            Kind::Log { min, max, .. } => min * (max / min).powf(f),
            _ => f,
        }
    }

    /// Real units to the normalized float, quantized to the kind's steps.
    pub fn from_real(&self, r: f32) -> f32 {
        match *self {
            Kind::Fader { steps } => quantize(db_to_fader(r), steps),
            Kind::Lin {
                min, max, steps, ..
            } => quantize((r - min) / (max - min), steps),
            Kind::Log {
                min, max, steps, ..
            } => {
                if r.is_nan() || r <= 0.0 {
                    return quantize(if min < max { 0.0 } else { 1.0 }, steps);
                }
                quantize((r / min).ln() / (max / min).ln(), steps)
            }
            _ => r,
        }
    }

    /// Clamps and quantizes a value to what the X32 would store.
    pub fn normalize(&self, v: Value) -> Value {
        match (*self, v) {
            (Kind::Fader { steps } | Kind::Lin { steps, .. } | Kind::Log { steps, .. }, v) => {
                Value::F(quantize(v.as_f32(), steps))
            }
            (Kind::Enum(names), v) => Value::I(v.as_i32().clamp(0, names.len() as i32 - 1)),
            (Kind::Bool, v) => Value::I((v.as_i32() != 0) as i32),
            (Kind::Int { min, max }, v) => Value::I(v.as_i32().clamp(min, max)),
            (Kind::Bits { n }, v) => Value::I(v.as_i32() & ((1i64 << n) - 1) as i32),
            (Kind::Str { max }, Value::S(s)) => Value::S(s.chars().take(max as usize).collect()),
            (Kind::Str { .. }, _) => Value::S(String::new()),
        }
    }

    /// Value from an OSC argument (ints and floats are accepted for each other).
    pub fn from_arg(&self, a: &Arg) -> Option<Value> {
        let v = match (self.tag(), a) {
            (b's', Arg::Str(s)) => Value::S(s.clone()),
            (b'f', a) => Value::F(a.as_f32()?),
            (b'i', a) => Value::I(a.as_i32()?),
            _ => return None,
        };
        Some(self.normalize(v))
    }

    pub fn to_arg(&self, v: &Value) -> Arg {
        match self.tag() {
            b's' => Arg::Str(v.as_str().to_string()),
            b'f' => Arg::Float(v.as_f32()),
            _ => Arg::Int(v.as_i32()),
        }
    }

    /// Text form, as in `/node` replies and scene files.
    pub fn format(&self, v: &Value) -> String {
        match *self {
            Kind::Fader { .. } => {
                let f = v.as_f32();
                if f <= 0.0 {
                    "-oo".into()
                } else {
                    fmt_num(fader_to_db(f), Fmt::Signed(1))
                }
            }
            Kind::Lin { fmt, .. } | Kind::Log { fmt, .. } => fmt_num(self.to_real(v.as_f32()), fmt),
            Kind::Enum(names) => names
                .get(v.as_i32().max(0) as usize)
                .copied()
                .unwrap_or("?")
                .into(),
            Kind::Bool => if v.as_i32() != 0 { "ON" } else { "OFF" }.into(),
            Kind::Int { .. } => v.as_i32().to_string(),
            Kind::Str { .. } => format!("\"{}\"", v.as_str().replace('"', "")),
            Kind::Bits { n } => {
                let b = v.as_i32();
                let mut s = String::with_capacity(n as usize + 1);
                s.push('%');
                for i in (0..n).rev() {
                    s.push(if b & (1 << i) != 0 { '1' } else { '0' });
                }
                s
            }
        }
    }

    /// Parses one text token (strings without their quotes).
    pub fn parse(&self, t: &str) -> Option<Value> {
        let v = match *self {
            Kind::Fader { .. } => {
                let db = parse_num(t)?;
                Value::F(if db == f32::NEG_INFINITY {
                    0.0
                } else {
                    db_to_fader(db)
                })
            }
            Kind::Lin { min, .. } | Kind::Log { min, .. } => {
                let r = parse_num(t)?;
                Value::F(self.from_real(if r.is_finite() { r } else { min }))
            }
            Kind::Enum(names) => {
                let i = names
                    .iter()
                    .position(|n| *n == t)
                    .or_else(|| names.iter().position(|n| n.eq_ignore_ascii_case(t)))
                    .or_else(|| t.parse::<usize>().ok().filter(|&i| i < names.len()))?;
                Value::I(i as i32)
            }
            Kind::Bool => match t {
                "ON" | "on" | "1" => Value::I(1),
                "OFF" | "off" | "0" => Value::I(0),
                _ => return None,
            },
            Kind::Int { .. } => Value::I(t.trim_start_matches('+').parse().ok()?),
            Kind::Str { .. } => Value::S(t.to_string()),
            Kind::Bits { .. } => {
                let b = t.strip_prefix('%')?;
                Value::I(i32::from_str_radix(b, 2).ok()?)
            }
        };
        Some(self.normalize(v))
    }

    /// Number of distinct values (continuous kinds: steps).
    pub fn steps(&self) -> u32 {
        match *self {
            Kind::Fader { steps } | Kind::Lin { steps, .. } | Kind::Log { steps, .. } => {
                steps as u32
            }
            Kind::Enum(n) => n.len() as u32,
            Kind::Bool => 2,
            Kind::Int { min, max } => (max - min + 1) as u32,
            Kind::Bits { n } => 1 << n,
            Kind::Str { .. } => 0,
        }
    }
}

/// Splits a node text line into tokens. Double-quoted strings are one token (quotes removed).
pub fn tokenize(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    let mut had_q = false;
    for c in line.chars() {
        match c {
            '"' => {
                in_q = !in_q;
                had_q = true;
            }
            c if c.is_whitespace() && !in_q => {
                if !cur.is_empty() || had_q {
                    out.push(std::mem::take(&mut cur));
                }
                had_q = false;
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() || had_q {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREQ: Kind = Kind::Log {
        min: 20.0,
        max: 20000.0,
        steps: 201,
        fmt: Fmt::Freq,
    };

    #[test]
    fn fader_law_matches_document_table() {
        // Breakpoints from the protocol document.
        for (f, db) in [
            (1.0, 10.0),
            (0.75, 0.0),
            (0.5, -10.0),
            (0.25, -30.0),
            (0.0625, -60.0),
        ] {
            assert!((fader_to_db(f) - db).abs() < 1e-4, "{f}");
            assert!((db_to_fader(db) - f).abs() < 1e-6, "{db}");
        }
        assert_eq!(fader_to_db(0.0), f32::NEG_INFINITY);
        let k = Kind::Fader { steps: 1024 };
        // 0 dB is 0.75 exactly and stays there after quantization to 1024 steps (767.25/1023).
        let f = k.from_real(0.0);
        assert!((fader_to_db(f)).abs() < 0.05, "{}", fader_to_db(f));
        assert_eq!(k.format(&Value::F(0.0)), "-oo");
        assert_eq!(k.format(&Value::F(1.0)), "+10.0");
        assert_eq!(k.parse("-oo"), Some(Value::F(0.0)));
    }

    #[test]
    fn frequency_log_scale() {
        assert!((FREQ.to_real(0.0) - 20.0).abs() < 1e-3);
        assert!((FREQ.to_real(1.0) - 20000.0).abs() < 0.1);
        // 1 kHz is about 0.5663 on a 20..20k log scale.
        assert!((FREQ.to_real(0.5) - 632.46).abs() < 0.1);
        assert_eq!(FREQ.format(&Value::F(0.0)), "20.0");
        assert_eq!(FREQ.format(&Value::F(1.0)), "20k00");
        let v = FREQ.parse("1k97").unwrap();
        assert!((FREQ.to_real(v.as_f32()) - 1970.0).abs() < 40.0);
        assert_eq!(parse_num("10k02"), Some(10020.0));
        assert_eq!(parse_num("2.5k"), Some(2500.0));
    }

    #[test]
    fn eq_gain_and_q() {
        let g = Kind::Lin {
            min: -15.0,
            max: 15.0,
            steps: 121,
            fmt: Fmt::Signed(2),
        };
        assert_eq!(g.format(&Value::F(0.5)), "+0.00");
        assert_eq!(g.format(&g.parse("-3.25").unwrap()), "-3.25");
        // Q runs from 10 down to 0.3 (log, descending).
        let q = Kind::Log {
            min: 10.0,
            max: 0.3,
            steps: 72,
            fmt: Fmt::Dec(1),
        };
        assert!((q.to_real(0.0) - 10.0).abs() < 1e-4);
        assert!((q.to_real(1.0) - 0.3).abs() < 1e-4);
        assert!((q.to_real(q.parse("2.0").unwrap().as_f32()) - 2.0).abs() < 0.1);
    }

    #[test]
    fn enums_bools_bits_strings() {
        const T: Kind = Kind::Enum(&["LCut", "LShv", "PEQ", "VEQ", "HShv", "HCut"]);
        assert_eq!(T.parse("PEQ"), Some(Value::I(2)));
        assert_eq!(T.parse("peq"), Some(Value::I(2)));
        assert_eq!(T.parse("5"), Some(Value::I(5)));
        assert_eq!(T.parse("XYZ"), None);
        assert_eq!(Kind::Bool.format(&Value::I(1)), "ON");
        let b = Kind::Bits { n: 8 };
        assert_eq!(b.format(&Value::I(0b101)), "%00000101");
        assert_eq!(b.parse("%10000001"), Some(Value::I(129)));
        let s = Kind::Str { max: 12 };
        assert_eq!(s.format(&Value::S("Kick In".into())), "\"Kick In\"");
        assert_eq!(
            s.normalize(Value::S("a very long channel name".into())),
            Value::S("a very long ".into())
        );
    }

    #[test]
    fn quantization() {
        let pan = Kind::Lin {
            min: -100.0,
            max: 100.0,
            steps: 101,
            fmt: Fmt::Signed(0),
        };
        assert_eq!(pan.format(&Value::F(0.5)), "+0");
        assert_eq!(pan.normalize(Value::F(0.503)), Value::F(0.5));
        assert_eq!(pan.normalize(Value::F(2.0)), Value::F(1.0));
    }

    #[test]
    fn tokenizer() {
        assert_eq!(
            tokenize("/ch/01/config \"Kick In\" 1 RD 1"),
            vec!["/ch/01/config", "Kick In", "1", "RD", "1"]
        );
        assert_eq!(tokenize("/a \"\"  ON"), vec!["/a", "", "ON"]);
    }
}
