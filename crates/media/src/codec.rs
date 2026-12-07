//! Audio codec for 20 ms frames at 48 kHz: Opus on Linux, PCM16 elsewhere (tests, sim).

use anyhow::{ensure, Result};

use crate::FRAME;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodecKind {
    Opus,
    Pcm16,
}

impl CodecKind {
    /// Opus where libopus is built in, else PCM16.
    pub fn best() -> Self {
        if cfg!(target_os = "linux") {
            CodecKind::Opus
        } else {
            CodecKind::Pcm16
        }
    }
}

pub struct Encoder {
    kind: CodecKind,
    channels: usize,
    #[cfg(target_os = "linux")]
    opus: Option<opus::Encoder>,
}

impl Encoder {
    /// `kbps`: target bitrate. `loss_pct`: expected loss, for Opus in-band FEC.
    pub fn new(kind: CodecKind, channels: usize, kbps: u32, loss_pct: u8) -> Result<Self> {
        ensure!(channels == 1 || channels == 2, "1 or 2 channels");
        #[cfg(target_os = "linux")]
        let opus = if kind == CodecKind::Opus {
            let ch = if channels == 2 {
                opus::Channels::Stereo
            } else {
                opus::Channels::Mono
            };
            let mut e = opus::Encoder::new(crate::RATE, ch, opus::Application::Audio)?;
            e.set_bitrate(opus::Bitrate::Bits(kbps as i32 * 1000))?;
            e.set_inband_fec(true)?;
            e.set_packet_loss_perc(loss_pct as i32)?;
            Some(e)
        } else {
            None
        };
        #[cfg(not(target_os = "linux"))]
        {
            ensure!(kind == CodecKind::Pcm16, "Opus is built only on Linux");
            let _ = (kbps, loss_pct);
        }
        Ok(Self {
            kind,
            channels,
            #[cfg(target_os = "linux")]
            opus,
        })
    }

    pub fn kind(&self) -> CodecKind {
        self.kind
    }

    pub fn set_bitrate(&mut self, kbps: u32) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(e) = &mut self.opus {
            e.set_bitrate(opus::Bitrate::Bits(kbps as i32 * 1000))?;
        }
        let _ = kbps;
        Ok(())
    }

    /// `pcm`: FRAME samples per channel, interleaved. Writes the packet into `out`.
    pub fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<()> {
        ensure!(pcm.len() == FRAME * self.channels, "frame size");
        out.clear();
        match self.kind {
            CodecKind::Pcm16 => {
                for &s in pcm {
                    out.extend_from_slice(
                        &((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes(),
                    );
                }
            }
            CodecKind::Opus => {
                #[cfg(target_os = "linux")]
                {
                    out.resize(1500, 0);
                    let n = self.opus.as_mut().unwrap().encode_float(pcm, out)?;
                    out.truncate(n);
                }
            }
        }
        Ok(())
    }
}

pub struct Decoder {
    kind: CodecKind,
    channels: usize,
    last: Vec<f32>,
    #[cfg(target_os = "linux")]
    opus: Option<opus::Decoder>,
}

impl Decoder {
    pub fn new(kind: CodecKind, channels: usize) -> Result<Self> {
        ensure!(channels == 1 || channels == 2, "1 or 2 channels");
        #[cfg(target_os = "linux")]
        let opus = if kind == CodecKind::Opus {
            let ch = if channels == 2 {
                opus::Channels::Stereo
            } else {
                opus::Channels::Mono
            };
            Some(opus::Decoder::new(crate::RATE, ch)?)
        } else {
            None
        };
        #[cfg(not(target_os = "linux"))]
        ensure!(kind == CodecKind::Pcm16, "Opus is built only on Linux");
        Ok(Self {
            kind,
            channels,
            last: vec![0.0; FRAME * channels],
            #[cfg(target_os = "linux")]
            opus,
        })
    }

    pub fn kind(&self) -> CodecKind {
        self.kind
    }

    /// Decodes one packet into `out` (FRAME x channels, interleaved).
    pub fn decode(&mut self, pkt: &[u8], out: &mut [f32]) -> Result<()> {
        ensure!(out.len() == FRAME * self.channels, "frame size");
        match self.kind {
            CodecKind::Pcm16 => {
                ensure!(pkt.len() == out.len() * 2, "PCM16 packet size");
                for (i, o) in out.iter_mut().enumerate() {
                    *o = i16::from_le_bytes([pkt[2 * i], pkt[2 * i + 1]]) as f32 / 32767.0;
                }
            }
            CodecKind::Opus => {
                #[cfg(target_os = "linux")]
                {
                    let n = self.opus.as_mut().unwrap().decode_float(pkt, out, false)?;
                    out[n * self.channels..].fill(0.0);
                }
            }
        }
        self.last.copy_from_slice(out);
        Ok(())
    }

    /// Conceals a lost frame. With `fec` (the next packet), Opus rebuilds it from in-band FEC.
    /// PCM16 repeats the last frame at -6 dB.
    pub fn conceal(&mut self, fec: Option<&[u8]>, out: &mut [f32]) -> Result<()> {
        ensure!(out.len() == FRAME * self.channels, "frame size");
        match self.kind {
            CodecKind::Pcm16 => {
                for (o, l) in out.iter_mut().zip(self.last.iter_mut()) {
                    *l *= 0.5;
                    *o = *l;
                }
                let _ = fec;
            }
            CodecKind::Opus => {
                #[cfg(target_os = "linux")]
                {
                    let d = self.opus.as_mut().unwrap();
                    let n = match fec {
                        Some(p) => d.decode_float(p, out, true)?,
                        None => d.decode_float(&[], out, false)?,
                    };
                    out[n * self.channels..].fill(0.0);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(ch: usize, f: f32) -> Vec<f32> {
        (0..FRAME * ch)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * f * (i / ch) as f32 / 48000.0).sin())
            .collect()
    }

    fn roundtrip(kind: CodecKind) {
        for ch in [1, 2] {
            let mut e = Encoder::new(kind, ch, 96, 5).unwrap();
            let mut d = Decoder::new(kind, ch).unwrap();
            let mut pkt = Vec::new();
            let mut out = vec![0.0; FRAME * ch];
            let mut err = 0.0f32;
            // Opus has a delay; compare energy after a few frames.
            for _ in 0..10 {
                e.encode(&sine(ch, 1000.0), &mut pkt).unwrap();
                d.decode(&pkt, &mut out).unwrap();
            }
            let rms = (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt();
            err += (rms - 0.5 / 2f32.sqrt()).abs();
            assert!(err < 0.05, "{kind:?} {ch} ch: rms {rms}");
            d.conceal(None, &mut out).unwrap();
        }
    }

    #[test]
    fn pcm16_roundtrip() {
        roundtrip(CodecKind::Pcm16);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn opus_roundtrip_and_fec() {
        roundtrip(CodecKind::Opus);
        let mut e = Encoder::new(CodecKind::Opus, 1, 96, 10).unwrap();
        let mut d = Decoder::new(CodecKind::Opus, 1).unwrap();
        let mut p = Vec::new();
        let mut out = vec![0.0; FRAME];
        let mut pk = Vec::new();
        for _ in 0..20 {
            e.encode(&sine(1, 440.0), &mut p).unwrap();
            pk.push(p.clone());
        }
        // 96 kbit/s, 20 ms: about 240 bytes per packet.
        assert!(pk[10].len() > 120 && pk[10].len() < 400, "{}", pk[10].len());
        for (i, p) in pk.iter().enumerate() {
            if i == 12 {
                d.conceal(Some(&pk[13]), &mut out).unwrap();
            } else {
                d.decode(p, &mut out).unwrap();
            }
        }
    }
}
