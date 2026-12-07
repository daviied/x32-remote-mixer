//! NRPN framing of the SQ MIDI protocol.
//!
//! Set: `Bn 63 MSB, Bn 62 LSB, Bn 06 VC, Bn 26 VF` (14-bit value VC:VF).
//! Get: `Bn 63 MSB, Bn 62 LSB, Bn 60 7F`. Increment: `Bn 60 00`. Decrement: `Bn 61 00`.
//! Running status is allowed. Other messages (SysEx, notes, program change) are skipped.

/// Parameter number: MSB << 7 | LSB.
pub fn param(msb: u8, lsb: u8) -> u16 {
    ((msb as u16) << 7) | lsb as u16
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Set { param: u16, value: u16 },
    Get { param: u16 },
    Inc { param: u16 },
    Dec { param: u16 },
}

/// Byte stream -> events for one MIDI channel (0-based).
#[derive(Debug)]
pub struct Parser {
    ch: u8,
    status: Option<u8>,
    data: [u8; 2],
    n: usize,
    sysex: bool,
    msb: Option<u8>,
    lsb: Option<u8>,
    vc: Option<u8>,
}

impl Parser {
    pub fn new(ch: u8) -> Self {
        Self {
            ch: ch & 0x0F,
            status: None,
            data: [0; 2],
            n: 0,
            sysex: false,
            msb: None,
            lsb: None,
            vc: None,
        }
    }

    /// Feeds bytes; calls `f` for each complete event.
    pub fn feed(&mut self, bytes: &[u8], mut f: impl FnMut(Event)) {
        for &b in bytes {
            if b & 0x80 != 0 {
                if b >= 0xF8 {
                    continue; // real-time bytes may appear anywhere
                }
                self.sysex = b == 0xF0;
                self.status = (b < 0xF0).then_some(b);
                self.n = 0;
                continue;
            }
            let Some(st) = self.status else { continue };
            if self.sysex {
                continue;
            }
            self.data[self.n] = b;
            self.n += 1;
            let hi = st & 0xF0;
            let need = if hi == 0xC0 || hi == 0xD0 { 1 } else { 2 };
            if self.n < need {
                continue;
            }
            self.n = 0;
            if hi == 0xB0 && st & 0x0F == self.ch {
                if let Some(e) = self.cc(self.data[0], self.data[1]) {
                    f(e);
                }
            }
        }
    }

    fn cc(&mut self, cc: u8, v: u8) -> Option<Event> {
        match cc {
            0x63 => {
                self.msb = Some(v);
                self.vc = None;
                None
            }
            0x62 => {
                self.lsb = Some(v);
                self.vc = None;
                None
            }
            _ => {
                let p = param(self.msb?, self.lsb?);
                match cc {
                    0x06 => {
                        self.vc = Some(v);
                        None
                    }
                    0x26 => {
                        let vc = self.vc.take()?;
                        Some(Event::Set {
                            param: p,
                            value: ((vc as u16) << 7) | v as u16,
                        })
                    }
                    0x60 if v == 0x7F => Some(Event::Get { param: p }),
                    0x60 => Some(Event::Inc { param: p }),
                    0x61 => Some(Event::Dec { param: p }),
                    _ => None,
                }
            }
        }
    }
}

pub fn encode_set(ch: u8, p: u16, v: u16) -> [u8; 12] {
    let s = 0xB0 | (ch & 0x0F);
    [
        s,
        0x63,
        (p >> 7) as u8 & 0x7F,
        s,
        0x62,
        p as u8 & 0x7F,
        s,
        0x06,
        (v >> 7) as u8 & 0x7F,
        s,
        0x26,
        v as u8 & 0x7F,
    ]
}

pub fn encode_get(ch: u8, p: u16) -> [u8; 9] {
    let s = 0xB0 | (ch & 0x0F);
    [
        s,
        0x63,
        (p >> 7) as u8 & 0x7F,
        s,
        0x62,
        p as u8 & 0x7F,
        s,
        0x60,
        0x7F,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(ch: u8, b: &[u8]) -> Vec<Event> {
        let mut v = Vec::new();
        Parser::new(ch).feed(b, |e| v.push(e));
        v
    }

    #[test]
    fn set_round_trip_and_split_feed() {
        let b = encode_set(2, param(0x40, 5), 15196);
        assert_eq!(
            events(2, &b),
            [Event::Set {
                param: param(0x40, 5),
                value: 15196
            }]
        );
        // Byte by byte.
        let mut p = Parser::new(2);
        let mut v = Vec::new();
        for x in b {
            p.feed(&[x], |e| v.push(e));
        }
        assert_eq!(v.len(), 1);
        // Other channel: ignored.
        assert!(events(3, &b).is_empty());
    }

    #[test]
    fn running_status_get_inc_dec_and_noise() {
        // Running status after the first status byte; a clock byte and a SysEx in between.
        let b = [
            0xB0, 0x63, 0x4F, 0xF8, 0x62, 0x00, 0x60, 0x7F, 0xF0, 0x01, 0x02, 0xF7, 0xB0, 0x60,
            0x00, 0x61, 0x00,
        ];
        assert_eq!(
            events(0, &b),
            [
                Event::Get {
                    param: param(0x4F, 0)
                },
                Event::Inc {
                    param: param(0x4F, 0)
                },
                Event::Dec {
                    param: param(0x4F, 0)
                }
            ]
        );
        assert_eq!(
            &encode_get(0, param(0x4F, 0))[..],
            &b[..2]
                .iter()
                .chain(&[0x4F, 0xB0, 0x62, 0x00, 0xB0, 0x60, 0x7F])
                .copied()
                .collect::<Vec<_>>()[..]
        );
    }
}
