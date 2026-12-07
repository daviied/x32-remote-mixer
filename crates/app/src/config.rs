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
    pub web: WebConfig,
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
    pub sim: SimConfig,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ControlConfig {
    pub mode: ControlMode,
    pub x32: X32Config,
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
}

impl Default for UsbConfig {
    fn default() -> Self {
        Self {
            device: "hw:XUSB".into(),
            inputs: 32,
            outputs: 32,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LinkConfig {
    /// "wireguard" (default) or "lan" (same-LAN testing, no VPN).
    pub transport: Transport,
    /// Peer address, for example "10.8.0.3:7400". With "lan": an IP literal on a private network.
    pub peer: String,
    /// Pre-shared key. Better: set X32RM_LINK_PSK.
    pub psk: String,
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
            web: WebConfig::default(),
        }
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
            Ok(t) => Self::parse(&t).with_context(|| format!("config {}", p.display()))?,
            Err(e) if !explicit && e.kind() == std::io::ErrorKind::NotFound => {
                log::warn!("no config at {}; using defaults", p.display());
                Self::default()
            }
            Err(e) => return Err(e).with_context(|| format!("read {}", p.display())),
        };
        c.apply_env();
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
            "role = \"remote\"\n[audio]\nsample_rate = 96000\nio_profile = \"32x2\"\n",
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
        for ok in [
            "192.168.1.20:7400",
            "10.0.0.5:7400",
            "[fd00::5]:7400",
            "127.0.0.1:7400",
        ] {
            assert!(
                Config::parse(&format!("[link]\ntransport = \"lan\"\npeer = \"{ok}\"")).is_ok(),
                "{ok}"
            );
        }
        for bad in ["8.8.8.8:7400", "example.com:7400", "[2001:db8::1]:7400"] {
            assert!(
                Config::parse(&format!("[link]\ntransport = \"lan\"\npeer = \"{bad}\"")).is_err(),
                "{bad}"
            );
        }
        // WireGuard mode accepts host names (checked in Phase 6).
        assert!(Config::parse("[link]\npeer = \"pi.home:7400\"").is_ok());
    }

    #[test]
    fn explicit_missing_file_is_error() {
        let d = tempfile::tempdir().unwrap();
        assert!(Config::load(Some(&d.path().join("nope.toml"))).is_err());
    }
}
