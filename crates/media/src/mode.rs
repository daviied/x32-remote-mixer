//! Bandwidth modes (High, Medium, Low) and the Auto controller.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Low,
    #[default]
    Medium,
    High,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Low => "low",
            Mode::Medium => "medium",
            Mode::High => "high",
        }
    }

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(c: u8) -> Option<Self> {
        Some(match c {
            0 => Mode::Low,
            1 => Mode::Medium,
            2 => Mode::High,
            _ => return None,
        })
    }

    fn up(self) -> Option<Self> {
        match self {
            Mode::Low => Some(Mode::Medium),
            Mode::Medium => Some(Mode::High),
            Mode::High => None,
        }
    }

    fn down(self) -> Option<Self> {
        match self {
            Mode::High => Some(Mode::Medium),
            Mode::Medium => Some(Mode::Low),
            Mode::Low => None,
        }
    }
}

/// `link.bandwidth`: "high", "medium", "low" or "auto".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Selection {
    High,
    Medium,
    Low,
    #[default]
    Auto,
}

impl Selection {
    pub fn code(self) -> u8 {
        match self {
            Selection::Low => 0,
            Selection::Medium => 1,
            Selection::High => 2,
            Selection::Auto => 3,
        }
    }

    pub fn from_code(c: u8) -> Self {
        match c {
            0 => Selection::Low,
            1 => Selection::Medium,
            2 => Selection::High,
            _ => Selection::Auto,
        }
    }

    pub fn fixed(self) -> Option<Mode> {
        match self {
            Selection::High => Some(Mode::High),
            Selection::Medium => Some(Mode::Medium),
            Selection::Low => Some(Mode::Low),
            Selection::Auto => None,
        }
    }
}

/// One row of the mode table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModeSettings {
    /// Send the real audio of every used channel.
    pub channel_audio: bool,
    pub channel_kbps: u32,
    /// Meter frames per second (0 = none).
    pub meter_hz: u32,
    /// Solo channels with real audio (when `channel_audio` is off).
    pub solo_channels: u32,
    pub solo_kbps: u32,
    /// Program mix (stereo).
    pub program_kbps: u32,
    pub jitter_ms: u32,
}

impl Default for ModeSettings {
    fn default() -> Self {
        ModeTable::default().medium
    }
}

/// The whole table (`[link.modes.*]`). Every value is editable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModeTable {
    pub high: ModeSettings,
    pub medium: ModeSettings,
    pub low: ModeSettings,
}

impl Default for ModeTable {
    fn default() -> Self {
        Self {
            high: ModeSettings {
                channel_audio: true,
                channel_kbps: 96,
                meter_hz: 0,
                solo_channels: 0,
                solo_kbps: 0,
                program_kbps: 160,
                jitter_ms: 200,
            },
            medium: ModeSettings {
                channel_audio: false,
                channel_kbps: 0,
                meter_hz: 30,
                solo_channels: 2,
                solo_kbps: 64,
                program_kbps: 128,
                jitter_ms: 300,
            },
            low: ModeSettings {
                channel_audio: false,
                channel_kbps: 0,
                meter_hz: 10,
                solo_channels: 1,
                solo_kbps: 32,
                program_kbps: 64,
                jitter_ms: 500,
            },
        }
    }
}

/// Packet overhead per 20 ms frame: IP + UDP + media header/tag + WireGuard (~32 bytes).
const OVERHEAD_BYTES: f64 = 20.0 + 8.0 + 22.0 + 32.0;

impl ModeTable {
    pub fn get(&self, m: Mode) -> &ModeSettings {
        match m {
            Mode::High => &self.high,
            Mode::Medium => &self.medium,
            Mode::Low => &self.low,
        }
    }

    /// Expected upload in kbit/s with `channels` channels and solos all in use.
    pub fn upload_kbps(&self, m: Mode, channels: u32) -> f64 {
        let s = self.get(m);
        let per_stream = OVERHEAD_BYTES * 8.0 * 50.0 / 1000.0;
        let mut k = s.program_kbps as f64 + per_stream;
        if s.channel_audio {
            k += channels as f64 * (s.channel_kbps as f64 + per_stream);
        } else {
            k += s.solo_channels as f64 * (s.solo_kbps as f64 + per_stream);
        }
        if s.meter_hz > 0 {
            // n, 2 codes per channel.
            let bytes = 1.0 + 2.0 * channels as f64 + OVERHEAD_BYTES;
            k += bytes * 8.0 * s.meter_hz as f64 / 1000.0;
        }
        k
    }
}

/// One second of link numbers, from the remote's receive report.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub sent_kbps: f64,
    pub received_kbps: f64,
    pub loss_pct: f64,
    pub rtt_ms: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    Stay,
    Switch {
        to: Mode,
        why: String,
    },
    /// Send padding at this total rate (kbit/s) for up to 10 s to test the next mode up.
    Probe {
        kbps: f64,
    },
}

/// Auto mode: highest mode that needs < 70 % of the measured upload with loss < 2 %.
/// Down after 5 s of bad conditions; up after 60 s of good conditions (and a probe).
pub struct Auto {
    pub mode: Mode,
    channels: u32,
    /// Measured upload capacity estimate (kbit/s). Grows on good probes and good samples.
    capacity: f64,
    bad_since: Option<Instant>,
    good_since: Option<Instant>,
    probe: Option<(Instant, f64)>,
    last_probe: Option<Instant>,
}

pub const UTIL: f64 = 0.7;
pub const MAX_LOSS: f64 = 2.0;
pub const DOWN_AFTER: Duration = Duration::from_secs(5);
pub const UP_AFTER: Duration = Duration::from_secs(60);
pub const PROBE_MAX: Duration = Duration::from_secs(10);
pub const PROBE_EVERY: Duration = Duration::from_secs(300);

impl Auto {
    pub fn new(start: Mode, channels: u32) -> Self {
        Self {
            mode: start,
            channels,
            capacity: 0.0,
            bad_since: None,
            good_since: None,
            probe: None,
            last_probe: None,
        }
    }

    pub fn capacity_kbps(&self) -> f64 {
        self.capacity
    }

    pub fn probing(&self) -> Option<f64> {
        self.probe.map(|p| p.1)
    }

    pub fn tick(&mut self, now: Instant, s: Sample, table: &ModeTable) -> Decision {
        let lossy = s.loss_pct >= MAX_LOSS;
        // Without loss, what got through is a lower bound of the capacity.
        if !lossy {
            self.capacity = self.capacity.max(s.received_kbps);
        }
        // Probe running: finish it.
        if let Some((t0, rate)) = self.probe {
            if lossy {
                self.probe = None;
                self.capacity = self.capacity.min(s.received_kbps.max(1.0));
                self.good_since = None;
                return Decision::Stay;
            }
            if now.duration_since(t0) >= PROBE_MAX || s.received_kbps >= rate * 0.95 {
                self.probe = None;
                self.capacity = self.capacity.max(s.received_kbps);
                if let Some(up) = self.mode.up() {
                    if table.upload_kbps(up, self.channels) < UTIL * self.capacity {
                        self.mode = up;
                        self.good_since = Some(now);
                        return Decision::Switch {
                            to: up,
                            why: format!("probe passed at {:.0} kbit/s", s.received_kbps),
                        };
                    }
                }
            }
            return Decision::Stay;
        }
        let need = table.upload_kbps(self.mode, self.channels);
        // The sender could not get its own rate through: loss, or less arrives than goes out.
        let starved = lossy || (s.sent_kbps > 0.0 && s.received_kbps < 0.9 * s.sent_kbps.min(need));
        if starved {
            self.good_since = None;
            let t = *self.bad_since.get_or_insert(now);
            if now.duration_since(t) >= DOWN_AFTER {
                self.bad_since = None;
                if lossy {
                    self.capacity = s.received_kbps;
                }
                if let Some(d) = self.mode.down() {
                    self.mode = d;
                    return Decision::Switch {
                        to: d,
                        why: format!(
                            "loss {:.1} %, {:.0} of {:.0} kbit/s arrived",
                            s.loss_pct, s.received_kbps, s.sent_kbps
                        ),
                    };
                }
            }
            return Decision::Stay;
        }
        self.bad_since = None;
        let t = *self.good_since.get_or_insert(now);
        if let Some(up) = self.mode.up() {
            if now.duration_since(t) >= UP_AFTER {
                let need_up = table.upload_kbps(up, self.channels);
                if need_up < UTIL * self.capacity {
                    self.mode = up;
                    self.good_since = Some(now);
                    return Decision::Switch {
                        to: up,
                        why: format!("{:.0} kbit/s measured", self.capacity),
                    };
                }
                if self
                    .last_probe
                    .is_none_or(|p| now.duration_since(p) >= PROBE_EVERY)
                {
                    let rate = need_up / UTIL * 1.05;
                    self.last_probe = Some(now);
                    self.probe = Some((now, rate));
                    return Decision::Probe { kbps: rate };
                }
            }
        }
        Decision::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_bitrates_match_the_spec() {
        let t = ModeTable::default();
        let h = t.upload_kbps(Mode::High, 32);
        let m = t.upload_kbps(Mode::Medium, 32);
        let l = t.upload_kbps(Mode::Low, 32);
        // Spec: ~3.3 Mbps, ~280 kbps, ~110 kbps (32 ch) without packet overhead. Ours adds
        // IP/UDP/WireGuard and media headers (~33 kbit/s per 50 pkt/s stream).
        assert!((3000.0..4500.0).contains(&h), "high {h}");
        assert!((250.0..400.0).contains(&m), "medium {m}");
        assert!((90.0..180.0).contains(&l), "low {l}");
    }

    fn s(sent: f64, recv: f64, loss: f64) -> Sample {
        Sample {
            sent_kbps: sent,
            received_kbps: recv,
            loss_pct: loss,
            rtt_ms: 30.0,
        }
    }

    #[test]
    fn goes_down_after_5s_of_loss() {
        let t = ModeTable::default();
        let mut a = Auto::new(Mode::High, 32);
        let t0 = Instant::now();
        for i in 0..5 {
            assert_eq!(
                a.tick(t0 + Duration::from_secs(i), s(3500.0, 3000.0, 5.0), &t),
                Decision::Stay
            );
        }
        assert!(matches!(
            a.tick(t0 + Duration::from_secs(5), s(3500.0, 3000.0, 5.0), &t),
            Decision::Switch {
                to: Mode::Medium,
                ..
            }
        ));
        // A short bad spell does nothing.
        a.tick(t0 + Duration::from_secs(6), s(300.0, 200.0, 5.0), &t);
        assert_eq!(
            a.tick(t0 + Duration::from_secs(7), s(300.0, 300.0, 0.0), &t),
            Decision::Stay
        );
        assert_eq!(a.mode, Mode::Medium);
    }

    #[test]
    fn goes_up_only_after_60s_good_and_a_probe() {
        let t = ModeTable::default();
        let mut a = Auto::new(Mode::Low, 32);
        let t0 = Instant::now();
        let mut probe = None;
        for i in 0..=60 {
            match a.tick(t0 + Duration::from_secs(i), s(130.0, 130.0, 0.0), &t) {
                Decision::Probe { kbps } => probe = Some((i, kbps)),
                Decision::Stay => {}
                d => panic!("{d:?} at {i}"),
            }
        }
        let (i, rate) = probe.expect("probe after 60 s");
        assert_eq!(i, 60);
        assert!(rate > t.upload_kbps(Mode::Medium, 32));
        // The probe gets through: up to Medium.
        let d = a.tick(t0 + Duration::from_secs(61), s(rate, rate, 0.0), &t);
        assert!(
            matches!(
                d,
                Decision::Switch {
                    to: Mode::Medium,
                    ..
                }
            ),
            "{d:?}"
        );
        // No new probe for 5 min.
        for i in 62..300 {
            let d = a.tick(t0 + Duration::from_secs(i), s(330.0, 330.0, 0.0), &t);
            assert!(!matches!(d, Decision::Probe { .. }), "probe at {i}");
        }
    }

    #[test]
    fn failed_probe_stays() {
        let t = ModeTable::default();
        let mut a = Auto::new(Mode::Medium, 32);
        let t0 = Instant::now();
        for i in 0..=60 {
            a.tick(t0 + Duration::from_secs(i), s(330.0, 330.0, 0.0), &t);
        }
        assert!(a.probing().is_some());
        assert_eq!(
            a.tick(t0 + Duration::from_secs(61), s(2000.0, 900.0, 8.0), &t),
            Decision::Stay
        );
        assert_eq!(a.mode, Mode::Medium);
        assert!(a.probing().is_none());
    }
}
