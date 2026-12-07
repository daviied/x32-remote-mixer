//! x32rm: software X32 mixer. One binary, two roles (site, remote).

mod api;
mod config;
mod logring;
mod site;
mod status;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use clap::{Parser, Subcommand};
use engine::IoProfile;

use config::{Config, Role};

#[derive(Parser)]
#[command(
    name = "x32rm",
    version,
    about = "Software X32 mixer (site and remote roles)"
)]
struct Cli {
    /// Config file (default: /etc/x32rm/config.toml on Linux, ./x32rm.toml elsewhere).
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,
    /// Override the role from the config file.
    #[arg(long, global = true)]
    role: Option<Role>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the configured role (default).
    Run,
    /// Run the full DSP graph offline at each sample rate and print block times.
    Bench {
        /// Seconds of audio per rate.
        #[arg(long, default_value_t = 10.0)]
        seconds: f64,
        /// I/O profile: 40x16, 32x8 or 32x2. Default: all.
        #[arg(long, value_parser = parse_profile)]
        profile: Option<IoProfile>,
        /// Sample rate. Default: 44100, 48000 and 96000.
        #[arg(long)]
        rate: Option<u32>,
        /// Block size. Default: 64 at 44.1/48 kHz, 128 at 96 kHz.
        #[arg(long)]
        block: Option<usize>,
        /// Extra DSP worker threads for the input strips.
        #[arg(long, default_value_t = 0)]
        workers: usize,
    },
    /// Render a WAV file through the mixer offline (WAV channel N = input N).
    Render {
        /// Input WAV (44.1, 48 or 96 kHz).
        input: PathBuf,
        /// Output WAV: all engine outputs (solo pair last), 32-bit float.
        output: PathBuf,
        /// Mixer state: an X32 scene file (.scn). Default: the X32 default state, faders at 0 dB.
        #[arg(long)]
        scene: Option<PathBuf>,
        /// I/O profile: 40x16, 32x8 or 32x2.
        #[arg(long, value_parser = parse_profile, default_value = "40x16")]
        profile: IoProfile,
    },
    /// Measure the real upload of each bandwidth mode (Opus on Linux, PCM16 elsewhere).
    MediaBench {
        /// Seconds per mode.
        #[arg(long, default_value_t = 5.0)]
        seconds: f64,
        /// Input channels.
        #[arg(long, default_value_t = 32)]
        channels: usize,
    },
    /// Print the default config file.
    DefaultConfig,
}

fn parse_profile(s: &str) -> Result<IoProfile, String> {
    toml::Value::String(s.into())
        .try_into()
        .map_err(|_| format!("unknown profile {s:?} (40x16, 32x8, 32x2)"))
}

fn main() -> anyhow::Result<()> {
    let logs = logring::init();
    let cli = Cli::parse();
    match cli.cmd.unwrap_or(Cmd::Run) {
        Cmd::DefaultConfig => {
            print!("{}", Config::default_toml());
            Ok(())
        }
        Cmd::Bench {
            seconds,
            profile,
            rate,
            block,
            workers,
        } => {
            bench(seconds, profile, rate, block, workers);
            Ok(())
        }
        Cmd::MediaBench { seconds, channels } => {
            let (cfg, _) = Config::load(cli.config.as_deref())?;
            println!(
                "codec {:?}, {channels} channels, {seconds} s per mode",
                media::codec::CodecKind::best()
            );
            println!("mode     measured kbit/s  table kbit/s  packets/s");
            for m in [
                media::mode::Mode::High,
                media::mode::Mode::Medium,
                media::mode::Mode::Low,
            ] {
                let r = media::bench::run(m, channels, seconds, &cfg.media.modes)?;
                println!(
                    "{:<8} {:>15.0} {:>13.0} {:>10.0}",
                    m.as_str(),
                    r.kbps,
                    r.expected_kbps,
                    r.packets_per_s
                );
            }
            Ok(())
        }
        Cmd::Render {
            input,
            output,
            scene,
            profile,
        } => render(&input, &output, scene.as_deref(), profile),
        Cmd::Run => {
            let (mut cfg, path) = Config::load(cli.config.as_deref())?;
            if let Some(r) = cli.role {
                cfg.role = r;
            }
            log::info!(
                "x32rm {} role={} config={}",
                env!("CARGO_PKG_VERSION"),
                cfg.role.as_str(),
                path.display()
            );
            run(cfg, path, logs)
        }
    }
}

fn bench(
    seconds: f64,
    profile: Option<IoProfile>,
    rate: Option<u32>,
    block: Option<usize>,
    workers: usize,
) {
    let w = engine::Workers {
        threads: workers,
        ..Default::default()
    };
    let profiles = profile.map(|p| vec![p]).unwrap_or(vec![
        IoProfile::In40Out16,
        IoProfile::In32Out8,
        IoProfile::In32Out2,
    ]);
    let rates = rate
        .map(|r| vec![r])
        .unwrap_or(audio::SAMPLE_RATES.to_vec());
    println!(
        "{:<8} {:>7} {:>6} {:>10} {:>10} {:>10} {:>8} {:>8}",
        "profile", "rate", "block", "mean µs", "p99 µs", "max µs", "mean %", "p99 %"
    );
    for p in profiles {
        for &r in &rates {
            let b = block.unwrap_or_else(|| audio::default_block_size(r));
            let res = engine::bench::run_with(p, r, b, seconds, &w);
            println!(
                "{:<8} {:>7} {:>6} {:>10.1} {:>10.1} {:>10.1} {:>8.2} {:>8.2}",
                format!("{}x{}", p.inputs(), p.outputs()),
                r,
                b,
                res.mean_ns as f64 / 1e3,
                res.p99_ns as f64 / 1e3,
                res.max_ns as f64 / 1e3,
                res.load_mean_pct(),
                res.load_p99_pct()
            );
        }
    }
    println!(
        "All DSP features on, FX 1-4 in send mode (2 reverbs, delay, chorus). {} worker thread(s) + the audio thread. % = share of one block period.",
        workers
    );
}

fn render(
    input: &std::path::Path,
    output: &std::path::Path,
    scene: Option<&std::path::Path>,
    profile: IoProfile,
) -> anyhow::Result<()> {
    use model::{Mixer, Origin};
    let mut m = Mixer::new();
    match scene {
        Some(p) => {
            let bytes = std::fs::read(p)?;
            let f = model::scene::parse_scene(&model::scene::decode_latin1(&bytes));
            let st = model::scene::apply_scene(&mut m, &f, Origin::Scene, |_| false);
            log::info!(
                "scene {:?}: {} lines, {} unknown nodes, {} bad values",
                f.name,
                st.lines,
                st.unknown_nodes,
                st.bad_tokens
            );
        }
        None => {
            for i in 0..profile.inputs() {
                m.set_path(
                    &format!("{}/mix/fader", engine::bind::strip_path(i)),
                    x32osc::Value::F(0.75),
                    Origin::Local,
                );
            }
            m.set_path("/main/st/mix/fader", x32osc::Value::F(0.75), Origin::Local);
        }
    }
    let rate = engine::render::render_wav(&m, profile, input, output)?;
    println!("{} -> {} ({rate} Hz)", input.display(), output.display());
    Ok(())
}

fn run(cfg: Config, path: PathBuf, logs: Arc<logring::LogRing>) -> anyhow::Result<()> {
    let web_cfg = web::WebConfig {
        bind: cfg.web.bind.clone(),
        password: cfg.web.password.clone(),
    };
    // Check the password before audio starts, so a bad config fails at once.
    web::Auth::new(&web_cfg.password)?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let (sd_tx, sd_rx) = tokio::sync::watch::channel(false);

    let mut site = match cfg.role {
        Role::Site => Some(site::Site::start(&cfg)?),
        Role::Remote => None,
    };
    let bridge_stats = Arc::new(bridge::BridgeStats::default());
    let remote_ctl = Arc::new(proto::MediaCtl::default());
    let rx_stats = Arc::new(media::remote::RxStats::default());
    let media_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    if let Some(s) = site.as_mut() {
        let _g = rt.enter();
        s.spawn(&cfg, sd_rx);
    } else {
        let l = &cfg.link;
        let bc = bridge::BridgeConfig {
            x32: l.x32.parse()?,
            site: l.peer.clone(),
            psk: l.psk.clone(),
            name: l.name.clone(),
            exclude: l.exclude_list(),
        };
        let st = bridge_stats.clone();
        let ctl = remote_ctl.clone();
        rt.spawn(async move {
            if let Err(e) = bridge::run(bc, st, ctl, sd_rx).await {
                log::error!("bridge: {e:#}");
            }
        });
        if let Err(e) = start_remote_media(
            &cfg,
            remote_ctl.clone(),
            rx_stats.clone(),
            media_stop.clone(),
        ) {
            log::error!("media: {e:#}; control sync goes on without monitor audio");
        }
    }
    let api = Arc::new(api::Api {
        path,
        running: cfg.clone(),
        saved: std::sync::Mutex::new(cfg.clone()),
        logs,
        scenes: site.as_ref().map(|s| (s.lib.clone(), s.mixer.clone())),
        media_ctl: site.as_ref().map(|s| s.media_ctl.clone()),
    });
    let status = Arc::new(status::Status {
        api,
        started: Instant::now(),
        stream: site
            .as_ref()
            .and_then(|s| s.stream.as_ref().map(|s| s.stats())),
        audio_error: site.as_ref().and_then(|s| s.audio_error.clone()),
        clients: site.as_ref().map(|s| s.clients.clone()),
        link: site
            .as_ref()
            .map_or_else(|| bridge_stats.link.clone(), |s| s.link.clone()),
        bridge: site.is_none().then(|| bridge_stats.clone()),
        media_site: site
            .as_ref()
            .map(|s| (s.media.clone(), s.media_ctl.clone())),
        media_remote: site
            .is_none()
            .then(|| (rx_stats.clone(), remote_ctl.clone())),
        cfg,
    });

    let r = rt.block_on(web::serve(web_cfg, status, shutdown_signal()));
    let _ = sd_tx.send(true);
    media_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    if let Some(s) = site {
        s.stop();
    }
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
    log::info!("stopped");
    r
}

/// Remote: media receiver and card output (or a null output for control only).
fn start_remote_media(
    cfg: &Config,
    ctl: Arc<proto::MediaCtl>,
    stats: Arc<media::remote::RxStats>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> anyhow::Result<()> {
    use std::net::ToSocketAddrs;
    let m = &cfg.media;
    let site = cfg
        .link
        .peer
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| anyhow::anyhow!("link.peer {:?}: no address", cfg.link.peer))?;
    let rc = media::remote::RemoteConfig {
        site,
        table: m.modes.clone(),
        card_channels: m.card_channels,
        card_rate: m.card_rate,
        program_on_card: (m.program_channels.len() == 2)
            .then(|| [m.program_channels[0] - 1, m.program_channels[1] - 1]),
    };
    let (mut mix, _h) = media::remote::spawn(rc, ctl, stats, stop.clone())?;
    let pc = audio::playback::PlaybackConfig {
        device: m.card_device.clone(),
        rate: m.card_rate,
        channels: m.card_channels,
        period: 240,
        periods: 4,
    };
    if m.card_device.is_empty() {
        log::info!(
            "media: no media.card_device; control only (monitor audio is received and dropped)"
        );
    }
    audio::playback::start(pc, Box::new(move |b, f| mix.render_card(b, f)), stop)?;
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
    log::info!("shutting down");
}
