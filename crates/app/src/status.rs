//! `/api/status` JSON.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::Instant;

use audio::StreamStats;
use serde_json::{json, Value};

use crate::config::{Backend, ClockSource, Config, ControlMode, Transport};

pub struct Status {
    pub started: Instant,
    pub cfg: Config,
    pub stream: Option<Arc<StreamStats>>,
    pub audio_error: Option<String>,
    pub clients: Option<engine::x32server::ClientList>,
}

fn cpu_temp_c() -> Option<f64> {
    let t = std::fs::read_to_string("/sys/class/thermal/thermal_zone0/temp").ok()?;
    Some(t.trim().parse::<f64>().ok()? / 1000.0)
}

impl web::StatusSource for Status {
    fn status(&self) -> Value {
        let a = &self.cfg.audio;
        let site = self.cfg.role == crate::config::Role::Site;
        let audio = if site {
            let s = self.stream.as_deref();
            json!({
                "backend": a.backend.as_str(),
                "clock": match a.clock_master() {
                    None => "sim",
                    Some(ClockSource::Dante) => "dante",
                    Some(ClockSource::Usb) => "usb",
                },
                "usb_device": matches!(a.backend, Backend::Usb | Backend::DanteUsb).then_some(&a.usb.device),
                "running": s.is_some_and(|s| s.running.load(Relaxed)),
                "error": self.audio_error,
                "sample_rate": a.sample_rate,
                "block_size": a.block(),
                "inputs": a.io_profile.inputs(),
                "outputs": a.io_profile.outputs(),
                "load_pct": s.map(|s| s.load_percent()),
                "max_block_us": s.map(|s| s.take_max_ns() / 1000),
                "xruns": s.map(|s| s.xruns.load(Relaxed)),
            })
        } else {
            json!({ "backend": null, "running": false, "error": "remote role: monitor audio comes in Phase 7" })
        };
        json!({
            "role": self.cfg.role.as_str(),
            "version": env!("CARGO_PKG_VERSION"),
            "uptime_s": self.started.elapsed().as_secs(),
            "cpu_temp_c": cpu_temp_c(),
            "audio": audio,
            "link": {
                "state": "down",
                "transport": match self.cfg.link.transport { Transport::Wireguard => "wireguard", Transport::Lan => "lan" },
                "peer": if self.cfg.link.peer.is_empty() { None } else { Some(&self.cfg.link.peer) },
                "rtt_ms": null, "loss_pct": null, "bitrate_kbps": null, "bandwidth_mode": null,
            },
            "control": {
                "mode": match self.cfg.control.mode { ControlMode::X32 => "x32", ControlMode::Sq => "sq", ControlMode::Off => "off" },
                "clients": self.clients.as_ref().map(|c| c.0.lock().unwrap().clone()).unwrap_or_default(),
            },
        })
    }
}
