//! x32rm: software X32 mixer. One binary, two roles (site, remote).

mod config;
mod status;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context;
use audio::{AudioBackend, RunningStream, StreamConfig};
use clap::{Parser, Subcommand};
use engine::IoProfile;

use config::{Backend, Config, Role};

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
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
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
        } => {
            bench(seconds, profile, rate, block);
            Ok(())
        }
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
            run(cfg)
        }
    }
}

fn bench(seconds: f64, profile: Option<IoProfile>, rate: Option<u32>, block: Option<usize>) {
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
            let res = engine::bench::run(p, r, b, seconds);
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
        "Single thread, Phase 1 placeholder graph. % = share of one block period on one core."
    );
}

fn start_audio(cfg: &Config) -> anyhow::Result<(Box<dyn RunningStream>, engine::Control)> {
    let a = &cfg.audio;
    let sc = StreamConfig {
        sample_rate: a.sample_rate,
        block_size: a.block(),
        inputs: a.io_profile.inputs(),
        outputs: a.io_profile.outputs(),
    };
    let backend: Box<dyn AudioBackend> = match a.backend {
        Backend::Sim => Box::new(audio::sim::SimBackend { sim: a.sim.clone() }),
        Backend::Dante | Backend::Alsa => {
            anyhow::bail!("backend {:?} comes in Phase 5; use \"sim\"", a.backend)
        }
    };
    // Phase 3 connects the control side to the OSC server.
    let (graph, control) = engine::Graph::new(a.io_profile, a.sample_rate, a.block());
    let s = backend
        .start(sc, a.rt, Box::new(graph))
        .context("start audio")?;
    log::info!(
        "audio: {} {} Hz, block {}, {} in / {} out (outputs {}-{} = solo L/R)",
        backend_name(a.backend),
        a.sample_rate,
        a.block(),
        sc.inputs,
        sc.outputs,
        sc.outputs - 1,
        sc.outputs
    );
    Ok((s, control))
}

fn backend_name(b: Backend) -> &'static str {
    match b {
        Backend::Sim => "sim",
        Backend::Dante => "dante",
        Backend::Alsa => "alsa",
    }
}

fn run(cfg: Config) -> anyhow::Result<()> {
    let web_cfg = web::WebConfig {
        bind: cfg.web.bind.clone(),
        password: cfg.web.password.clone(),
    };
    // Check the password before audio starts, so a bad config fails at once.
    web::Auth::new(&web_cfg.password)?;

    let (stream, _control, audio_error) = match cfg.role {
        Role::Site => match start_audio(&cfg) {
            Ok((s, c)) => (Some(s), Some(c), None),
            Err(e) => {
                log::error!("{e:#}");
                (None, None, Some(format!("{e:#}")))
            }
        },
        Role::Remote => {
            log::info!("remote role: X32 control sync comes in Phase 6");
            (None, None, None)
        }
    };
    let status = Arc::new(status::Status {
        started: Instant::now(),
        cfg,
        stream: stream.as_ref().map(|s| s.stats()),
        audio_error,
    });

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    rt.block_on(web::serve(web_cfg, status, shutdown_signal()))?;
    if let Some(s) = stream {
        s.stop();
    }
    log::info!("stopped");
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
