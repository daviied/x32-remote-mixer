//! Simple playback output (remote role: X-USB card into the X32). Not real-time critical:
//! a plain thread that asks `render` for each period and writes it to ALSA.
//!
//! With an empty device name (or off Linux) a timer thread calls `render` every 20 ms and
//! drops the audio ("control only"), so receive statistics stay right.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Fills `out` with `frames` interleaved frames of `channels` channels.
pub type Render = Box<dyn FnMut(&mut [f32], usize) + Send>;

pub struct PlaybackConfig {
    /// ALSA device ("" = no output).
    pub device: String,
    pub rate: u32,
    /// Channels `render` makes. The device may have more (the rest is silence).
    pub channels: usize,
    /// Period in frames (default 240 = 5 ms at 48 kHz).
    pub period: usize,
    pub periods: u32,
}

pub fn start(
    cfg: PlaybackConfig,
    render: Render,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<JoinHandle<()>> {
    if cfg.device.is_empty() {
        return null(cfg, render, stop);
    }
    #[cfg(target_os = "linux")]
    {
        alsa_out::start(cfg, render, stop)
    }
    #[cfg(not(target_os = "linux"))]
    {
        anyhow::bail!(
            "audio output device {:?}: ALSA output is Linux only",
            cfg.device
        )
    }
}

fn null(
    cfg: PlaybackConfig,
    mut render: Render,
    stop: Arc<AtomicBool>,
) -> anyhow::Result<JoinHandle<()>> {
    let frames = (cfg.rate / 50) as usize;
    Ok(std::thread::Builder::new()
        .name("x32rm-play-null".into())
        .spawn(move || {
            let mut buf = vec![0.0f32; frames * cfg.channels];
            let mut next = Instant::now();
            while !stop.load(Relaxed) {
                render(&mut buf, frames);
                next += Duration::from_millis(20);
                match next.checked_duration_since(Instant::now()) {
                    Some(d) => std::thread::sleep(d),
                    None => next = Instant::now(),
                }
            }
        })?)
}

#[cfg(target_os = "linux")]
mod alsa_out {
    use super::*;
    use dc_core::pcm::{UsbConfig, UsbStream};

    const FULL: f32 = 2_147_483_647.0;

    pub fn start(
        cfg: PlaybackConfig,
        mut render: Render,
        stop: Arc<AtomicBool>,
    ) -> anyhow::Result<JoinHandle<()>> {
        let uc = UsbConfig {
            device: &cfg.device,
            rate: cfg.rate,
            period: cfg.period,
            periods: cfg.periods,
            nearest: false,
        };
        let mut play = UsbStream::open(&uc, alsa::Direction::Playback)?;
        anyhow::ensure!(
            play.rate() == cfg.rate,
            "{}: runs at {} Hz, not {} Hz",
            cfg.device,
            play.rate(),
            cfg.rate
        );
        let dch = play.channels();
        let n = play.period();
        let ch = cfg.channels;
        log::info!(
            "playback: {} {} Hz, {} channels (using {}), period {}",
            cfg.device,
            cfg.rate,
            dch,
            ch.min(dch),
            n
        );
        Ok(std::thread::Builder::new()
            .name("x32rm-play".into())
            .spawn(move || {
                let mut f = vec![0.0f32; n * ch];
                let mut out = vec![0i32; n * dch];
                let restart = |p: &mut UsbStream| -> bool {
                    p.stop();
                    if p.prepare().is_err() {
                        return false;
                    }
                    // Pre-fill with silence.
                    let silence = vec![0i32; n * dch];
                    let mut left = p.buffer();
                    while left > 0 {
                        let k = left.min(n);
                        if p.write(&silence[..k * dch]).is_err() {
                            return false;
                        }
                        left -= k;
                    }
                    true
                };
                if !restart(&mut play) {
                    log::error!("playback {}: cannot start", cfg.device);
                    return;
                }
                while !stop.load(Relaxed) {
                    render(&mut f, n);
                    for i in 0..n {
                        for c in 0..dch {
                            out[i * dch + c] = if c < ch {
                                (f[i * ch + c].clamp(-1.0, 1.0) * FULL) as i32
                            } else {
                                0
                            };
                        }
                    }
                    if let Err(e) = play.write(&out) {
                        log::warn!("playback {}: {e}; restarting", cfg.device);
                        std::thread::sleep(Duration::from_millis(100));
                        if !restart(&mut play) {
                            std::thread::sleep(Duration::from_secs(1));
                        }
                    }
                }
                play.stop();
            })?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn null_output_calls_render_in_real_time() {
        let n = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let k = n.clone();
        let h = start(
            PlaybackConfig {
                device: String::new(),
                rate: 48_000,
                channels: 2,
                period: 240,
                periods: 4,
            },
            Box::new(move |b, f| {
                assert_eq!(b.len(), f * 2);
                k.fetch_add(f, Relaxed);
            }),
            stop.clone(),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(210));
        stop.store(true, Relaxed);
        h.join().unwrap();
        let got = n.load(Relaxed);
        assert!((7_000..14_000).contains(&got), "{got} frames in 0.2 s");
    }
}
