//! Site role: mixer state, audio engine, parameter binding, X32 OSC server, autosave.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use audio::{AudioBackend, RunningStream, StreamConfig};
use engine::bind::Binder;
use engine::graph::MeterFrame;
use engine::x32server::{ClientList, Server, X32ServerConfig};
use engine::{Control, Param};
use model::scene::Library;
use model::{persist, Mixer, Shared};
use rtrb::Producer;
use tokio::sync::broadcast::error::RecvError;

use crate::config::{Backend, ClockSource, Config, ControlMode};

pub struct Site {
    pub mixer: Shared,
    pub lib: Arc<Library>,
    pub meters: Arc<Mutex<MeterFrame>>,
    pub clients: ClientList,
    pub stream: Option<Box<dyn RunningStream>>,
    pub audio_error: Option<String>,
    pub link: Arc<proto::LinkStats>,
    pub media_ctl: Arc<proto::MediaCtl>,
    pub media: Arc<media::site::MediaStats>,
    media_stop: Arc<std::sync::atomic::AtomicBool>,
    control: Option<Control>,
    state_path: PathBuf,
}

fn start_audio(cfg: &Config) -> anyhow::Result<(Box<dyn RunningStream>, Control)> {
    let a = &cfg.audio;
    let sc = StreamConfig {
        sample_rate: a.sample_rate,
        block_size: a.block(),
        inputs: a.io_profile.inputs(),
        outputs: a.io_profile.outputs(),
    };
    let backend: Box<dyn AudioBackend> = match a.backend {
        Backend::Sim => Box::new(audio::sim::SimBackend { sim: a.sim.clone() }),
        Backend::Dante | Backend::Usb | Backend::DanteUsb => {
            use audio::hw::{HwBackend, Mode, UsbSettings};
            let (inputs, outputs) = a.patch()?;
            Box::new(HwBackend {
                mode: match a.backend {
                    Backend::Usb => Mode::Usb,
                    Backend::DanteUsb => Mode::DanteUsb,
                    _ => Mode::Dante,
                },
                dante: a.dante.clone(),
                usb: UsbSettings {
                    device: a.usb.device.clone(),
                    inputs: a.usb.inputs,
                    outputs: a.usb.outputs,
                    periods: a.usb.periods,
                },
                usb_clock: a.clock == ClockSource::Usb,
                inputs,
                outputs,
            })
        }
    };
    let (graph, control) =
        engine::Graph::with_workers(a.io_profile, a.sample_rate, a.block(), &a.workers);
    let s = backend
        .start(sc, a.rt, Box::new(graph))
        .context("start audio")?;
    log::info!(
        "audio: {} {} Hz, block {}, {} in / {} out (outputs {}-{} = solo L/R)",
        a.backend.as_str(),
        a.sample_rate,
        a.block(),
        sc.inputs,
        sc.outputs,
        sc.outputs - 1,
        sc.outputs
    );
    Ok((s, control))
}

impl Site {
    /// Loads state and scenes, starts audio. Audio errors are kept for the status page.
    pub fn start(cfg: &Config) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&cfg.state_dir)
            .with_context(|| format!("state dir {}", cfg.state_dir.display()))?;
        let mixer = Mixer::new().shared();
        let lib = Arc::new(Library::new(cfg.state_dir.join("scenes"))?);
        let state_path = cfg.state_dir.join("state.scn");
        match persist::load_state(&mixer, &state_path) {
            Ok(Some(st)) => log::info!(
                "state loaded from {} ({} values, {} bad tokens)",
                state_path.display(),
                st.changed,
                st.bad_tokens
            ),
            Ok(None) => log::info!("no state file; using defaults"),
            Err(e) => log::error!("state load {}: {e:#}; using defaults", state_path.display()),
        }
        lib.refresh(&mut mixer.lock().unwrap());
        let (stream, control, audio_error) = match start_audio(cfg) {
            Ok((s, c)) => (Some(s), Some(c), None),
            Err(e) => {
                log::error!("{e:#}");
                (None, None, Some(format!("{e:#}")))
            }
        };
        Ok(Self {
            mixer,
            lib,
            meters: Arc::new(Mutex::new(MeterFrame::default())),
            clients: ClientList::default(),
            stream,
            audio_error,
            link: Arc::default(),
            media_ctl: Arc::default(),
            media: Arc::default(),
            media_stop: Arc::default(),
            control,
            state_path,
        })
    }

    /// Starts the async tasks. Call inside the tokio runtime.
    pub fn spawn(&mut self, cfg: &Config, shutdown: tokio::sync::watch::Receiver<bool>) {
        if let Some(control) = self.control.take() {
            let Control {
                params,
                meters: meter_rx,
                media: tap,
            } = control;
            self.start_media(cfg, tap);
            tokio::spawn(bind_task(
                self.mixer.clone(),
                params,
                meter_rx,
                cfg.audio.io_profile.inputs(),
                self.meters.clone(),
            ));
        }
        persist::spawn_autosave(
            self.mixer.clone(),
            self.state_path.clone(),
            Duration::from_secs(2),
            Duration::from_secs(10),
        );
        if cfg.link.psk.is_empty() {
            log::warn!("link.psk is not set: the control link to a remote is off");
        } else {
            let lc = engine::link::SiteLinkConfig {
                bind: cfg.link.bind.parse().expect("validated"),
                psk: cfg.link.psk.clone(),
                name: cfg.link.name.clone(),
            };
            let (m, st, sd) = (self.mixer.clone(), self.link.clone(), shutdown.clone());
            let ctl = self.media_ctl.clone();
            tokio::spawn(async move {
                if let Err(e) = engine::link::run(lc, m, st, ctl, sd).await {
                    log::error!("{e:#}");
                }
            });
        }
        match cfg.control.mode {
            ControlMode::X32 => {
                let x = &cfg.control.x32;
                let sc = X32ServerConfig {
                    bind: x.bind,
                    name: x.name.clone(),
                    model: x.model.clone(),
                    firmware: x.firmware.clone(),
                };
                let srv = Server::new(
                    sc,
                    self.mixer.clone(),
                    self.lib.clone(),
                    self.meters.clone(),
                    self.clients.clone(),
                );
                let mut sd = shutdown.clone();
                tokio::spawn(async move {
                    if let Err(e) = srv
                        .run(async move {
                            let _ = sd.wait_for(|v| *v).await;
                        })
                        .await
                    {
                        log::error!("{e:#}");
                    }
                });
            }
            ControlMode::Sq => {
                let sc = engine::sqserver::SqServerConfig {
                    bind: cfg.control.sq.bind,
                    midi_channel: cfg.control.sq.midi_channel - 1,
                };
                let (m, list, mut sd) =
                    (self.mixer.clone(), self.clients.clone(), shutdown.clone());
                tokio::spawn(async move {
                    let stop = async move {
                        let _ = sd.wait_for(|v| *v).await;
                    };
                    if let Err(e) = engine::sqserver::run(sc, m, list, stop).await {
                        log::error!("{e:#}");
                    }
                });
            }
            ControlMode::Off => log::info!("control mode off: no app protocol server"),
        }
    }

    /// Monitor streams to the remote (needs the control link for the key).
    fn start_media(&mut self, cfg: &Config, tap: engine::graph::MediaTap) {
        if cfg.link.psk.is_empty() {
            return;
        }
        let m = &cfg.media;
        let sc = media::site::SiteConfig {
            bind: cfg.link.bind.parse().expect("validated"),
            selection: m.bandwidth,
            table: m.modes.clone(),
            fec_loss_pct: m.fec_loss_pct,
            max_channels: m.max_channels,
        };
        let n_in = tap.channels - 2;
        let t = media::site::Tap {
            audio: tap.audio,
            on: tap.on,
            channels: tap.channels,
            block: tap.block,
            rate: tap.rate,
        };
        let mf = self.meters.clone();
        let meters: media::site::MeterFn = Box::new(move || {
            let f = mf.lock().unwrap();
            let p = f.raw_peak[..n_in].to_vec();
            let r = f.raw_ms[..n_in].iter().map(|v| v.sqrt()).collect();
            (p, r)
        });
        match media::site::spawn(
            sc,
            t,
            meters,
            self.media_ctl.clone(),
            self.media.clone(),
            self.media_stop.clone(),
        ) {
            Ok(_) => log::info!("media: monitor streams on udp {}", cfg.link.bind),
            Err(e) => log::error!("media: {e:#}"),
        }
    }

    pub fn stop(self) {
        self.media_stop
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Err(e) = persist::save_state(&self.mixer, &self.state_path) {
            log::error!("state save at exit: {e}");
        }
        if let Some(s) = self.stream {
            s.stop();
        }
    }
}

async fn push_all(p: &mut Producer<Param>, buf: &mut Vec<Param>) {
    for x in buf.drain(..) {
        let mut x = x;
        loop {
            if p.is_abandoned() {
                return;
            }
            match p.push(x) {
                Ok(()) => break,
                Err(rtrb::PushError::Full(v)) => {
                    x = v;
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
        }
    }
}

/// Sends parameter changes to the audio thread and collects its meter frames.
async fn bind_task(
    mixer: Shared,
    mut params: Producer<Param>,
    mut meter_rx: rtrb::Consumer<MeterFrame>,
    inputs: usize,
    meters: Arc<Mutex<MeterFrame>>,
) {
    let binder = Binder::new(inputs);
    let mut rx = mixer.lock().unwrap().subscribe();
    let mut buf = Vec::new();
    binder.full(&mixer.lock().unwrap(), &mut buf);
    push_all(&mut params, &mut buf).await;
    let mut iv = tokio::time::interval(Duration::from_millis(20));
    loop {
        tokio::select! {
            c = rx.recv() => {
                match c {
                    Ok(c) => binder.on_change(&mixer.lock().unwrap(), c.id, &mut buf),
                    Err(RecvError::Lagged(_)) => binder.full(&mixer.lock().unwrap(), &mut buf),
                    Err(RecvError::Closed) => return,
                }
                push_all(&mut params, &mut buf).await;
            }
            _ = iv.tick() => {
                let mut latest = None;
                while let Ok(f) = meter_rx.pop() {
                    latest = Some(f);
                }
                if let Some(f) = latest {
                    *meters.lock().unwrap() = f;
                }
            }
        }
    }
}
