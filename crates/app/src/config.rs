//! Config file (TOML). Secrets may come from the environment instead of the file.

use std::net::SocketAddr;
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    #[default]
    Sim,
    Dante,
    Alsa,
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
    pub backend: Backend,
    /// 44100, 48000 or 96000.
    pub sample_rate: u32,
    /// 0 = default for the rate (64 at 44.1/48 kHz, 128 at 96 kHz).
    pub block_size: usize,
    /// "40x16", "32x8" or "32x2". Each adds a dedicated solo output pair.
    pub io_profile: IoProfile,
    pub rt: RtConfig,
    pub sim: SimConfig,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ControlConfig {
    pub mode: ControlMode,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LinkConfig {
    /// Peer address on the WireGuard network, for example "10.8.0.3:7400".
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
            sample_rate: 48_000,
            block_size: 0,
            io_profile: IoProfile::default(),
            rt: RtConfig::default(),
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
        if let Some(core) = a.rt.core {
            anyhow::ensure!(core < 256, "audio.rt.core out of range");
        }
        anyhow::ensure!(
            (0..=99).contains(&a.rt.priority),
            "audio.rt.priority must be 0..=99"
        );
        Ok(())
    }

    /// Default config as commented TOML (for `x32rm default-config`).
    pub fn default_toml() -> String {
        let body = toml::to_string_pretty(&Config::default()).expect("serialize default config");
        format!(
            "# x32rm config. Secrets: prefer {ENV_WEB_PASSWORD} and {ENV_LINK_PSK} in the environment\n\
             # (systemd: /etc/x32rm/x32rm.env) over the password/psk keys below.\n\
             # audio.io_profile: \"40x16\" | \"32x8\" | \"32x2\" (+2 solo outputs each)\n\
             # audio.backend: \"sim\" | \"dante\" | \"alsa\"; control.mode: \"x32\" | \"sq\" | \"off\"\n\n{body}"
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
    fn explicit_missing_file_is_error() {
        let d = tempfile::tempdir().unwrap();
        assert!(Config::load(Some(&d.path().join("nope.toml"))).is_err());
    }
}
