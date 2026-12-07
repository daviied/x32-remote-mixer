//! Config file (TOML). Secrets may come from the environment instead of the file.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::Context;
use audio::sim::SimConfig;
use audio::RtConfig;
use engine::IoProfile;
use serde::{Deserialize, Serialize};

pub const ENV_WEB_PASSWORD: &str = "X32RM_WEB_PASSWORD";
pub const ENV_LINK_PSK: &str = "X32RM_LINK_PSK";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    #[default]
    Site,
    Remote,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Site => "site",
            Role::Remote => "remote",
        }
    }
}

/// Site audio I/O.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    /// Test tones or files, no hardware.
    #[default]
    Sim,
    /// Dante through dc-core/Inferno.
    Dante,
    /// One ALSA device: console X-USB card or a USB interface.
    #[serde(alias = "alsa")]
    Usb,
    /// Dante and USB at the same time. `audio.clock` picks the master.
    DanteUsb,
}

impl Backend {
    pub fn as_str(self) -> &'static str {
        match self {
            Backend::Sim => "sim",
            Backend::Dante => "dante",
            Backend::Usb => "usb",
            Backend::DanteUsb => "dante_usb",
        }
    }
}

/// Clock master when Dante and USB run together. The other side is resampled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClockSource {
    #[default]
    Dante,
    Usb,
}

/// How the site and remote reach each other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    /// Over the WireGuard VPN (normal use).
    #[default]
    Wireguard,
    /// Direct on one LAN, no VPN. For testing. Private addresses only.
    Lan,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlMode {
    #[default]
    X32,
    Sq,
    Off,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub role: Role,
    /// State, scenes and logs.
    pub state_dir: PathBuf,
    pub audio: AudioConfig,
    pub control: ControlConfig,
    pub link: LinkConfig,
    pub media: MediaConfig,
    pub web: WebConfig,
}

/// Monitor media (site -> remote). See README "Bandwidth modes".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MediaConfig {
    /// "auto", "high", "medium", "low" (site; manual always overrides Auto).
    pub bandwidth: media::mode::Selection,
    /// Expected packet loss for Opus in-band FEC, percent.
    pub fec_loss_pct: u8,
    /// Channels that can go to the remote (X-USB card: 32).
    pub max_channels: usize,
    /// Remote: X-USB ALSA device, for example "hw:X32". Empty = control only.
    pub card_device: String,
    pub card_channels: usize,
    /// Remote: the X32 sample rate (44100 or 48000).
    pub card_rate: u32,
    /// Remote: program mix on two card channels (1-based), for example [31, 32]. Empty = off.
    pub program_channels: Vec<usize>,
    /// The mode table. Every value can be changed.
    pub modes: media::mode::ModeTable,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            bandwidth: media::mode::Selection::Auto,
            fec_loss_pct: 5,
            max_channels: 32,
            card_device: String::new(),
            card_channels: 32,
            card_rate: 48_000,
            program_channels: Vec::new(),
            modes: media::mode::ModeTable::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    /// "sim", "dante", "usb" or "dante_usb".
    pub backend: Backend,
    /// Clock master for "dante_usb": "dante" (default) or "usb".
    pub clock: ClockSource,
    pub usb: UsbConfig,
    /// 44100, 48000 or 96000.
    pub sample_rate: u32,
    /// 0 = default for the rate (64 at 44.1/48 kHz, 128 at 96 kHz).
    pub block_size: usize,
    /// "40x16", "32x8" or "32x2". Each adds a dedicated solo output pair.
    pub io_profile: IoProfile,
    pub rt: RtConfig,
    /// Extra DSP threads for the input strips: threads, cores, priority.
    pub workers: engine::Workers,
    /// Dante device (backends dante, dante_usb).
    pub dante: audio::hw::DanteSettings,
    /// Engine input -> device channel: "dante:N", "usb:N" or "off". Empty = default
    /// (inputs 1..N of the main device).
    pub input_patch: Vec<String>,
    /// Engine output -> device channels, "+" between several: "dante:3+usb:3". Empty = default
    /// (outputs 1..M of the main device; with dante_usb also USB 1..M).
    pub output_patch: Vec<String>,
    pub sim: SimConfig,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ControlConfig {
    pub mode: ControlMode,
    pub x32: X32Config,
    pub sq: SqConfig,
}

/// SQ mode (experimental): SQ MIDI protocol over TCP. MixPad support needs captures.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SqConfig {
    /// TCP address of the SQ MIDI server (the SQ uses port 51325).
    pub bind: SocketAddr,
    /// MIDI channel 1..16 (SQ default 1).
    pub midi_channel: u8,
}

impl Default for SqConfig {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:51325".parse().unwrap(),
            midi_channel: 1,
        }
    }
}

/// X32 mode (X32-Edit, Mixing Station).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct X32Config {
    /// UDP address. The X32 port is 10023; X32-Edit discovery needs 0.0.0.0 (broadcast).
    pub bind: SocketAddr,
    /// Console name shown in discovery.
    pub name: String,
    /// Model shown in discovery: "X32", "X32C" (Compact), "X32P", "X32RACK", "X32CORE".
    pub model: String,
    /// Firmware version reported to clients. Set it to match the X32-Edit version in use.
    pub firmware: String,
}

impl Default for X32Config {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:10023".parse().unwrap(),
            name: "x32rm".into(),
            model: "X32".into(),
            firmware: "4.06".into(),
        }
    }
}

/// USB (ALSA) audio device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UsbConfig {
    /// ALSA device name, for example "hw:XUSB", or "port:1-1" for a USB port.
    pub device: String,
    pub inputs: usize,
    pub outputs: usize,
    /// ALSA periods in the device buffer.
    pub periods: u32,
}

impl Default for UsbConfig {
    fn default() -> Self {
        Self {
            device: "hw:XUSB".into(),
            inputs: 32,
            outputs: 32,
            periods: 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LinkConfig {
    /// "wireguard" (default) or "lan" (same-LAN testing, no VPN).
    pub transport: Transport,
    /// Site: control link listen address (TCP). Use the WireGuard or LAN address.
    pub bind: String,
    /// Remote: the site's link address, for example "10.8.0.2:7400". With "lan": an IP
    /// literal on a private network.
    pub peer: String,
    /// Pre-shared key, 16 characters or more. Better: set X32RM_LINK_PSK.
    pub psk: String,
    /// Name shown to the other side.
    pub name: String,
    /// Remote: the real X32's OSC address, for example "192.168.1.50:10023".
    pub x32: String,
    /// Remote: paths that never sync. Empty = built-in list (routing, sources, headamps,
    /// console-local status). `*` = one path segment, `**` (last) = the rest.
    pub exclude: Vec<String>,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            transport: Transport::Wireguard,
            bind: format!("0.0.0.0:{}", proto::DEFAULT_PORT),
            peer: String::new(),
            psk: String::new(),
            name: "x32rm".into(),
            x32: String::new(),
            exclude: Vec::new(),
        }
    }
}

impl LinkConfig {
    pub fn exclude_list(&self) -> bridge::Exclude {
        if self.exclude.is_empty() {
            bridge::Exclude::default_list()
        } else {
            bridge::Exclude::new(&self.exclude)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebConfig {
    /// LAN/VPN addresses only. Never a public interface.
    pub bind: Vec<SocketAddr>,
    /// Login password. Better: set X32RM_WEB_PASSWORD.
    pub password: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            role: Role::Site,
            state_dir: if cfg!(target_os = "linux") {
                "/var/lib/x32rm".into()
            } else {
                "x32rm-state".into()
            },
            audio: AudioConfig::default(),
            control: ControlConfig::default(),
            link: LinkConfig::default(),
            media: MediaConfig::default(),
            web: WebConfig::default(),
        }
    }
}

impl AudioConfig {
    /// Input and output patch for the hardware backends (defaults filled in).
    pub fn patch(&self) -> anyhow::Result<(Vec<audio::hw::Port>, Vec<Vec<audio::hw::Port>>)> {
        use audio::hw::{HwBackend, Mode, Port};
        let mode = match self.backend {
            Backend::Usb => Mode::Usb,
            Backend::DanteUsb => Mode::DanteUsb,
            _ => Mode::Dante,
        };
        let (n_in, n_out) = (self.io_profile.inputs(), self.io_profile.outputs());
        let (mut ins, mut outs) = HwBackend::default_patch(mode, n_in, n_out, self.usb.outputs);
        anyhow::ensure!(
            self.input_patch.len() <= n_in,
            "audio.input_patch has more than {n_in} entries"
        );
        anyhow::ensure!(
            self.output_patch.len() <= n_out,
            "audio.output_patch has more than {n_out} entries"
        );
        for (i, s) in self.input_patch.iter().enumerate() {
            ins[i] = s
                .parse::<Port>()
                .map_err(|e| anyhow::anyhow!("audio.input_patch[{}]: {e}", i + 1))?;
        }
        for (o, s) in self.output_patch.iter().enumerate() {
            outs[o] = s
                .split('+')
                .map(|p| p.parse::<Port>())
                .collect::<Result<_, _>>()
                .map_err(|e| anyhow::anyhow!("audio.output_patch[{}]: {e}", o + 1))?;
        }
        let usb_used = ins
            .iter()
            .chain(outs.iter().flatten())
            .any(|p| matches!(p, Port::Usb(_)));
        let dante_used = ins
            .iter()
            .chain(outs.iter().flatten())
            .any(|p| matches!(p, Port::Dante(_)));
        anyhow::ensure!(
            !usb_used
                || matches!(
                    self.backend,
                    Backend::Usb | Backend::DanteUsb | Backend::Sim
                ),
            "the patch names usb channels, but audio.backend has no USB device"
        );
        anyhow::ensure!(
            !dante_used || self.backend != Backend::Usb,
            "the patch names dante channels, but audio.backend = \"usb\""
        );
        Ok((ins, outs))
    }
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            backend: Backend::Sim,
            clock: ClockSource::Dante,
            usb: UsbConfig::default(),
            sample_rate: 48_000,
            block_size: 0,
            io_profile: IoProfile::default(),
            rt: RtConfig::default(),
            workers: engine::Workers::default(),
            dante: audio::hw::DanteSettings::default(),
            input_patch: Vec::new(),
            output_patch: Vec::new(),
            sim: SimConfig::default(),
        }
    }
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            bind: vec!["127.0.0.1:8080".parse().unwrap()],
            password: String::new(),
        }
    }
}

impl AudioConfig {
    pub fn block(&self) -> usize {
        if self.block_size == 0 {
            audio::default_block_size(self.sample_rate)
        } else {
            self.block_size
        }
    }

    /// The device that clocks the DSP. `None` for sim (its own clock).
    pub fn clock_master(&self) -> Option<ClockSource> {
        match self.backend {
            Backend::Sim => None,
            Backend::Dante => Some(ClockSource::Dante),
            Backend::Usb => Some(ClockSource::Usb),
            Backend::DanteUsb => Some(self.clock),
        }
    }
}

/// Private, link-local, loopback or unique-local address: never routed on the internet.
pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local(),
        IpAddr::V6(v) => {
            v.is_loopback()
                || (v.segments()[0] & 0xfe00) == 0xfc00
                || (v.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

pub fn default_path() -> PathBuf {
    if cfg!(target_os = "linux") {
        "/etc/x32rm/config.toml".into()
    } else {
        "x32rm.toml".into()
    }
}

impl Config {
    #[cfg(test)]
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let c: Config = toml::from_str(text)?;
        c.validate()?;
        Ok(c)
    }

    /// Loads `path`, or the default path. A missing default file gives the defaults.
    pub fn load(path: Option<&Path>) -> anyhow::Result<(Self, PathBuf)> {
        let (p, explicit) = match path {
            Some(p) => (p.to_path_buf(), true),
            None => (default_path(), false),
        };
        let mut c = match std::fs::read_to_string(&p) {
            Ok(t) => {
                toml::from_str::<Config>(&t).with_context(|| format!("config {}", p.display()))?
            }
            Err(e) if !explicit && e.kind() == std::io::ErrorKind::NotFound => {
                log::warn!("no config at {}; using defaults", p.display());
                Self::default()
            }
            Err(e) => return Err(e).with_context(|| format!("read {}", p.display())),
        };
        // Secrets from the environment count for validation (a remote may get its key only
        // from X32RM_LINK_PSK).
        c.apply_env();
        c.validate()
            .with_context(|| format!("config {}", p.display()))?;
        Ok((c, p))
    }

    pub fn apply_env(&mut self) {
        if let Ok(v) = std::env::var(ENV_WEB_PASSWORD) {
            self.web.password = v;
        }
        if let Ok(v) = std::env::var(ENV_LINK_PSK) {
            self.link.psk = v;
        }
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (1..=16).contains(&self.control.sq.midi_channel),
            "control.sq.midi_channel must be 1..16"
        );
        let a = &self.audio;
        anyhow::ensure!(
            audio::SAMPLE_RATES.contains(&a.sample_rate),
            "audio.sample_rate must be 44100, 48000 or 96000 (got {})",
            a.sample_rate
        );
        let b = a.block();
        anyhow::ensure!(
            (16..=1024).contains(&b) && b.is_multiple_of(16),
            "audio.block_size must be 0 or a multiple of 16 in 16..=1024"
        );
        anyhow::ensure!(
            a.workers.threads <= 7,
            "audio.workers.threads must be 0..=7"
        );
        anyhow::ensure!(
            a.rt.core.is_none() || !a.workers.cores.contains(&a.rt.core.unwrap()),
            "audio.workers.cores must not include audio.rt.core"
        );
        a.patch()?;
        anyhow::ensure!(
            a.dante.process_id != 0 && a.dante.process_id != 2,
            "audio.dante.process_id 0 and 2 are taken (dante-card, inferno-vsc)"
        );
        if let Some(core) = a.rt.core {
            anyhow::ensure!(core < 256, "audio.rt.core out of range");
        }
        anyhow::ensure!(
            (0..=99).contains(&a.rt.priority),
            "audio.rt.priority must be 0..=99"
        );
        anyhow::ensure!(
            !(a.backend == Backend::Dante && a.clock == ClockSource::Usb),
            "audio.clock = \"usb\" needs audio.backend = \"usb\" or \"dante_usb\""
        );
        if matches!(a.backend, Backend::Usb | Backend::DanteUsb) {
            let u = &a.usb;
            anyhow::ensure!(!u.device.is_empty(), "audio.usb.device is empty");
            anyhow::ensure!(
                (1..=64).contains(&u.inputs) && (1..=64).contains(&u.outputs),
                "audio.usb.inputs and audio.usb.outputs must be 1..=64"
            );
        }
        let l = &self.link;
        anyhow::ensure!(
            l.psk.is_empty() || l.psk.len() >= 16,
            "link.psk must have 16 characters or more"
        );
        let bind: SocketAddr = l
            .bind
            .parse()
            .map_err(|_| anyhow::anyhow!("link.bind must be IP:port (got {:?})", l.bind))?;
        if self.role == Role::Remote {
            anyhow::ensure!(
                !l.peer.is_empty(),
                "role \"remote\" needs link.peer (site address)"
            );
            anyhow::ensure!(
                !l.psk.is_empty(),
                "role \"remote\" needs link.psk or X32RM_LINK_PSK"
            );
            l.x32.parse::<SocketAddr>().map_err(|_| {
                anyhow::anyhow!(
                    "role \"remote\" needs link.x32 as IP:port (got {:?})",
                    l.x32
                )
            })?;
        }
        if l.transport == Transport::Lan && self.role == Role::Site {
            anyhow::ensure!(
                is_private(bind.ip()) && !bind.ip().is_unspecified(),
                "link.transport = \"lan\" needs link.bind on a private LAN address (got {})",
                bind.ip()
            );
        }
        let m = &self.media;
        anyhow::ensure!(m.fec_loss_pct <= 50, "media.fec_loss_pct must be 0..=50");
        anyhow::ensure!(
            (1..=64).contains(&m.card_channels),
            "media.card_channels must be 1..=64"
        );
        anyhow::ensure!(
            m.card_rate == 44_100 || m.card_rate == 48_000,
            "media.card_rate must be 44100 or 48000"
        );
        anyhow::ensure!(
            m.program_channels.is_empty()
                || (m.program_channels.len() == 2
                    && m.program_channels
                        .iter()
                        .all(|&c| c >= 1 && c <= m.card_channels)),
            "media.program_channels must be empty or two card channels (1-based)"
        );
        for (name, t) in [
            ("high", &m.modes.high),
            ("medium", &m.modes.medium),
            ("low", &m.modes.low),
        ] {
            anyhow::ensure!(
                (20..=2000).contains(&t.jitter_ms) && t.meter_hz <= 50 && t.program_kbps >= 6,
                "media.modes.{name}: jitter_ms 20..=2000, meter_hz 0..=50, program_kbps 6 or more"
            );
        }
        if self.link.transport == Transport::Lan && !self.link.peer.is_empty() {
            let peer: SocketAddr = self.link.peer.parse().map_err(|_| {
                anyhow::anyhow!(
                    "link.transport = \"lan\" needs link.peer as IP:port (got {:?})",
                    self.link.peer
                )
            })?;
            anyhow::ensure!(
                is_private(peer.ip()),
                "link.transport = \"lan\" is for one LAN only; {} is not a private address",
                peer.ip()
            );
        }
        Ok(())
    }

    /// Default config as commented TOML (for `x32rm default-config`).
    pub fn default_toml() -> String {
        let body = toml::to_string_pretty(&Config::default()).expect("serialize default config");
        format!(
            "# x32rm config. Secrets: prefer {ENV_WEB_PASSWORD} and {ENV_LINK_PSK} in the environment\n\
             # (systemd: /etc/x32rm/x32rm.env) over the password/psk keys below.\n\
             # audio.io_profile: \"40x16\" | \"32x8\" | \"32x2\" (+2 solo outputs each)\n\
             # audio.backend: \"sim\" | \"dante\" | \"usb\" | \"dante_usb\"; audio.clock: \"dante\" | \"usb\"\n\
             # control.mode: \"x32\" | \"sq\" | \"off\"; link.transport: \"wireguard\" | \"lan\" (same-LAN tests)\n\n{body}"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_roundtrips() {
        let c = Config::parse(&Config::default_toml()).unwrap();
        assert_eq!(c, Config::default());
    }

    #[test]
    fn partial_file_uses_defaults() {
        let c = Config::parse(
            "role = \"remote\"\n[audio]\nsample_rate = 96000\nio_profile = \"32x2\"\n[link]\npeer = \"10.8.0.2:7400\"\npsk = \"0123456789abcdef\"\nx32 = \"192.168.1.50:10023\"\n",
        )
        .unwrap();
        assert_eq!(c.role, Role::Remote);
        assert_eq!(c.audio.block(), 128);
        assert_eq!(c.audio.io_profile.outputs(), 4);
        assert_eq!(c.web.bind.len(), 1);
    }

    #[test]
    fn rejects_bad_values() {
        assert!(Config::parse("[audio]\nsample_rate = 32000").is_err());
        assert!(Config::parse("[audio]\nblock_size = 100").is_err());
        assert!(Config::parse("bogus = 1").is_err());
    }

    #[test]
    fn usb_backends_and_clock() {
        let c = Config::parse("[audio]\nbackend = \"alsa\"").unwrap();
        assert_eq!(c.audio.backend, Backend::Usb);
        assert_eq!(c.audio.clock_master(), Some(ClockSource::Usb));
        let c = Config::parse(
            "[audio]\nbackend = \"dante_usb\"\nclock = \"usb\"\n[audio.usb]\ndevice = \"port:1-1\"",
        )
        .unwrap();
        assert_eq!(c.audio.clock_master(), Some(ClockSource::Usb));
        assert_eq!(c.audio.usb.inputs, 32);
        assert!(Config::parse("[audio]\nbackend = \"dante\"\nclock = \"usb\"").is_err());
        assert!(Config::parse("[audio]\nbackend = \"usb\"\n[audio.usb]\ninputs = 0").is_err());
    }

    #[test]
    fn lan_transport_needs_private_peer() {
        let remote = |t: &str, peer: &str| {
            Config::parse(&format!(
                "role = \"remote\"\n[link]\ntransport = \"{t}\"\npeer = \"{peer}\"\npsk = \"0123456789abcdef\"\nx32 = \"192.168.1.50:10023\""
            ))
        };
        for ok in [
            "192.168.1.20:7400",
            "10.0.0.5:7400",
            "[fd00::5]:7400",
            "127.0.0.1:7400",
        ] {
            assert!(remote("lan", ok).is_ok(), "{ok}");
        }
        for bad in ["8.8.8.8:7400", "example.com:7400", "[2001:db8::1]:7400"] {
            assert!(remote("lan", bad).is_err(), "{bad}");
        }
        // WireGuard mode accepts host names (checked in Phase 6).
        assert!(remote("wireguard", "pi.home:7400").is_ok());
        // Site in LAN mode must listen on a private address, not on all interfaces.
        assert!(Config::parse("[link]\ntransport = \"lan\"").is_err());
        assert!(Config::parse("[link]\ntransport = \"lan\"\nbind = \"192.168.1.9:7400\"").is_ok());
        // Remote needs the site, the key and the X32.
        assert!(Config::parse("role = \"remote\"").is_err());
        assert!(Config::parse("[link]\npsk = \"short\"").is_err());
    }

    #[test]
    fn patch_defaults_and_overrides() {
        let c = Config::parse(
            "[audio]
backend = \"dante_usb\"
input_patch = [\"usb:5\", \"off\"]
output_patch = [\"dante:2+usb:9\"]",
        )
        .unwrap();
        let (i, o) = c.audio.patch().unwrap();
        use audio::hw::Port;
        assert_eq!(i[0], Port::Usb(4));
        assert_eq!(i[1], Port::Off);
        assert_eq!(i[2], Port::Dante(2));
        assert_eq!(o[0], vec![Port::Dante(1), Port::Usb(8)]);
        assert_eq!(o[1], vec![Port::Dante(1), Port::Usb(1)]);
        assert!(Config::parse(
            "[audio]
backend = \"usb\"
input_patch = [\"dante:1\"]"
        )
        .is_err());
        assert!(Config::parse(
            "[audio]
backend = \"dante\"
input_patch = [\"usb:1\"]"
        )
        .is_err());
        assert!(Config::parse(
            "[audio]
input_patch = [\"adat:1\"]"
        )
        .is_err());
        assert!(Config::parse(
            "[audio.dante]
process_id = 2"
        )
        .is_err());
    }

    #[test]
    fn explicit_missing_file_is_error() {
        let d = tempfile::tempdir().unwrap();
        assert!(Config::load(Some(&d.path().join("nope.toml"))).is_err());
    }
}
