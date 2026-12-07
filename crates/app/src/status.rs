//! `/api/status` JSON.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::Instant;

use audio::StreamStats;
use serde_json::{json, Value};

use crate::config::{Backend, ClockSource, Config, ControlMode, Transport};

pub struct Status {
    pub api: Arc<crate::api::Api>,
    pub started: Instant,
    pub cfg: Config,
    pub stream: Option<Arc<StreamStats>>,
    pub audio_error: Option<String>,
    pub clients: Option<engine::x32server::ClientList>,
    pub link: Arc<proto::LinkStats>,
    /// Remote role only.
    pub bridge: Option<Arc<bridge::BridgeStats>>,
    pub media_site: Option<(Arc<media::site::MediaStats>, Arc<proto::MediaCtl>)>,
    pub media_remote: Option<(Arc<media::remote::RxStats>, Arc<proto::MediaCtl>)>,
}

fn mode_name(code: u8) -> Option<&'static str> {
    media::mode::Mode::from_code(code).map(|m| m.as_str())
}

fn cpu_temp_c() -> Option<f64> {
    let t = std::fs::read_to_string("/sys/class/thermal/thermal_zone0/temp").ok()?;
    Some(t.trim().parse::<f64>().ok()? / 1000.0)
}

impl web::StatusSource for Status {
    fn config(&self) -> Option<Value> {
        Some(self.api.config())
    }

    fn set_config(&self, v: Value) -> Result<Value, String> {
        self.api.set_config(v)
    }

    fn scenes(&self) -> Option<Value> {
        self.api.scenes()
    }

    fn scene_cmd(&self, cmd: &str, n: usize, name: &str, note: &str) -> Result<(), String> {
        self.api.scene_cmd(cmd, n, name, note)
    }

    fn scene_file(&self, n: usize) -> Option<Vec<u8>> {
        self.api.scene_file(n)
    }

    fn scene_import(&self, n: usize, b: &[u8]) -> Result<(), String> {
        self.api.scene_import(n, b)
    }

    fn logs(&self) -> Vec<String> {
        self.api.logs.lines()
    }

    fn restart(&self) -> Result<(), String> {
        self.api.restart()
    }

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
                "state": if self.link.up.load(Relaxed) { "up" } else { "down" },
                "transport": match self.cfg.link.transport { Transport::Wireguard => "wireguard", Transport::Lan => "lan" },
                "peer": if self.cfg.link.peer.is_empty() { None } else { Some(&self.cfg.link.peer) },
                "peer_name": self.link.peer.lock().unwrap().clone(),
                "rtt_ms": self.link.rtt_us.load(Relaxed) as f64 / 1000.0,
                "tx_bytes": self.link.tx_bytes.load(Relaxed),
                "rx_bytes": self.link.rx_bytes.load(Relaxed),
                "sessions": self.link.sessions.load(Relaxed),
                "error": self.link.last_error.lock().unwrap().clone(),
                "loss_pct": self.media_site.as_ref().map(|(m, _)| m.loss_x100.load(Relaxed) as f64 / 100.0),
                "bitrate_kbps": self.media_site.as_ref().map(|(m, _)| m.sent_bps.load(Relaxed) as f64 / 1000.0),
                "bandwidth_mode": self.media_site.as_ref().map(|(_, c)| c)
                    .or(self.media_remote.as_ref().map(|(_, c)| c))
                    .and_then(|c| mode_name(c.mode.load(Relaxed))),
            },
            "media": self.media_site.as_ref().map(|(m, c)| json!({
                "selection": format!("{:?}", self.cfg.media.bandwidth).to_lowercase(),
                "mode": mode_name(c.mode.load(Relaxed)),
                "peer": m.peer.lock().unwrap().clone(),
                "sent_kbps": m.sent_bps.load(Relaxed) as f64 / 1000.0,
                "received_kbps": m.recv_bps.load(Relaxed) as f64 / 1000.0,
                "loss_pct": m.loss_x100.load(Relaxed) as f64 / 100.0,
                "jitter_ms": m.jitter_us.load(Relaxed) as f64 / 1000.0,
                "capacity_kbps": m.capacity_kbps.load(Relaxed),
                "probing": m.probing.load(Relaxed),
                "streams": m.streams.load(Relaxed),
                "solo": c.solo.lock().unwrap().iter().map(|&x| x + 1).collect::<Vec<_>>(),
                "log": m.log.lock().unwrap().iter().cloned().collect::<Vec<_>>(),
            })).or_else(|| self.media_remote.as_ref().map(|(r, c)| json!({
                "mode": mode_name(c.mode.load(Relaxed)),
                "packets": r.packets.load(Relaxed),
                "lost": r.lost.load(Relaxed),
                "late": r.late.load(Relaxed),
                "concealed": r.concealed.load(Relaxed),
                "underruns": r.underruns.load(Relaxed),
                "jitter_ms": r.jitter_us.load(Relaxed) as f64 / 1000.0,
                "audio_streams": r.streams.load(Relaxed),
                "meters": r.meters_fresh.load(Relaxed),
                "card_device": self.cfg.media.card_device,
            }))),
            "x32": self.bridge.as_ref().map(|b| json!({
                "address": self.cfg.link.x32,
                "up": b.x32_up.load(Relaxed),
                "info": b.x32_info.lock().unwrap().clone(),
                "rx": b.x32_rx.load(Relaxed),
                "tx": b.x32_tx.load(Relaxed),
                "full_reads": b.full_reads.load(Relaxed),
                "to_site": b.to_site.load(Relaxed),
                "from_site": b.from_site.load(Relaxed),
            })),
            "control": {
                "mode": match self.cfg.control.mode { ControlMode::X32 => "x32", ControlMode::Sq => "sq", ControlMode::Off => "off" },
                "clients": self.clients.as_ref().map(|c| c.0.lock().unwrap().clone()).unwrap_or_default(),
            },
        })
    }
}
