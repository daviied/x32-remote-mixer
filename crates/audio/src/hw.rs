//! Hardware backends (Linux): `dante` (Inferno through dc-core), `usb` (any ALSA device:
//! console X-USB card, USB interface) and `dante_usb` (both; the DSP runs on the Dante clock
//! and the USB device is resampled by the dc-core drift loop on its own thread).
//!
//! Ports: engine input `i` comes from `inputs[i]`; engine output `o` goes to every port in
//! `outputs[o]`. Port strings in the config: "dante:N", "usb:N" (1-based) or "off".
//!
//! Other platforms: the types build (for the config), `start` fails.

#![cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, unused_imports, unused_variables)
)]

use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{
    AudioBackend, AudioBuf, AudioBufMut, AudioProcess, RtConfig, RunningStream, StreamConfig,
    StreamStats,
};

/// A device channel, 0-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    Off,
    Dante(usize),
    Usb(usize),
}

impl FromStr for Port {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let s = s.trim().to_ascii_lowercase();
        if s == "off" || s.is_empty() {
            return Ok(Port::Off);
        }
        let (kind, n) = s
            .split_once(':')
            .ok_or_else(|| format!("port {s:?}: use dante:N, usb:N or off"))?;
        let n: usize = n
            .parse()
            .map_err(|_| format!("port {s:?}: bad channel number"))?;
        if n == 0 {
            return Err(format!("port {s:?}: channels start at 1"));
        }
        match kind {
            "dante" => Ok(Port::Dante(n - 1)),
            "usb" => Ok(Port::Usb(n - 1)),
            _ => Err(format!("port {s:?}: use dante:N, usb:N or off")),
        }
    }
}

impl std::fmt::Display for Port {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Port::Off => write!(f, "off"),
            Port::Dante(n) => write!(f, "dante:{}", n + 1),
            Port::Usb(n) => write!(f, "usb:{}", n + 1),
        }
    }
}

/// `[audio.dante]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DanteSettings {
    /// Name in Dante Controller.
    pub name: String,
    /// Interface address to bind (empty = default).
    pub bind: String,
    /// Inferno process ID (port block 14440 + 10 * (id - 1)). dante-card uses 0, 1, 3, 4 and
    /// 17+; 2 is taken by inferno-vsc. Default 6 (ports 14490-14499).
    pub process_id: u16,
    /// Receive and transmit latency, µs.
    pub latency_us: u32,
}

impl Default for DanteSettings {
    fn default() -> Self {
        Self {
            name: "x32rm".into(),
            bind: String::new(),
            process_id: 6,
            latency_us: 1000,
        }
    }
}

/// USB device settings for the hardware backend.
#[derive(Clone, Debug, PartialEq)]
pub struct UsbSettings {
    pub device: String,
    pub inputs: usize,
    pub outputs: usize,
    pub periods: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dante,
    Usb,
    DanteUsb,
}

pub struct HwBackend {
    pub mode: Mode,
    pub dante: DanteSettings,
    pub usb: UsbSettings,
    /// Clock master for `DanteUsb`: true = USB (not available yet).
    pub usb_clock: bool,
    /// Engine input -> device channel.
    pub inputs: Vec<Port>,
    /// Engine output -> device channels.
    pub outputs: Vec<Vec<Port>>,
}

impl HwBackend {
    /// Default patch: inputs 1..N and outputs 1..M on the main device; with `dante_usb`, each
    /// output also goes to the same USB channel.
    pub fn default_patch(
        mode: Mode,
        inputs: usize,
        outputs: usize,
        usb_outputs: usize,
    ) -> (Vec<Port>, Vec<Vec<Port>>) {
        let main = |i| {
            if mode == Mode::Usb {
                Port::Usb(i)
            } else {
                Port::Dante(i)
            }
        };
        let ins = (0..inputs).map(main).collect();
        let outs = (0..outputs)
            .map(|o| {
                let mut v = vec![main(o)];
                if mode == Mode::DanteUsb && o < usb_outputs {
                    v.push(Port::Usb(o));
                }
                v
            })
            .collect();
        (ins, outs)
    }

    fn counts(&self) -> (usize, usize, usize, usize) {
        let mut c = (0, 0, 0, 0);
        for p in &self.inputs {
            match *p {
                Port::Dante(n) => c.0 = c.0.max(n + 1),
                Port::Usb(n) => c.2 = c.2.max(n + 1),
                Port::Off => {}
            }
        }
        for p in self.outputs.iter().flatten() {
            match *p {
                Port::Dante(n) => c.1 = c.1.max(n + 1),
                Port::Usb(n) => c.3 = c.3.max(n + 1),
                Port::Off => {}
            }
        }
        c
    }
}

/// Planar buffers of one block, and the patch between devices and the engine.
struct Patch {
    block: usize,
    inputs: Vec<Port>,
    outputs: Vec<Vec<Port>>,
    eng_in: Vec<f32>,
    eng_out: Vec<f32>,
    dante_in: Vec<f32>,
    dante_out: Vec<f32>,
    usb_in: Vec<f32>,
    usb_out: Vec<f32>,
}

impl Patch {
    fn new(b: &HwBackend, cfg: &StreamConfig, dante: (usize, usize), usb: (usize, usize)) -> Self {
        let n = cfg.block_size;
        Self {
            block: n,
            inputs: b.inputs.clone(),
            outputs: b.outputs.clone(),
            eng_in: vec![0.0; cfg.inputs * n],
            eng_out: vec![0.0; cfg.outputs * n],
            dante_in: vec![0.0; dante.0 * n],
            dante_out: vec![0.0; dante.1 * n],
            usb_in: vec![0.0; usb.0 * n],
            usb_out: vec![0.0; usb.1 * n],
        }
    }

    fn gather(&mut self) {
        let n = self.block;
        for (i, p) in self.inputs.iter().enumerate() {
            let dst = &mut self.eng_in[i * n..(i + 1) * n];
            let src = match *p {
                Port::Dante(c) => self.dante_in.get(c * n..(c + 1) * n),
                Port::Usb(c) => self.usb_in.get(c * n..(c + 1) * n),
                Port::Off => None,
            };
            match src {
                Some(s) => dst.copy_from_slice(s),
                None => dst.fill(0.0),
            }
        }
    }

    fn scatter(&mut self) {
        let n = self.block;
        self.dante_out.fill(0.0);
        self.usb_out.fill(0.0);
        for (o, ports) in self.outputs.iter().enumerate() {
            let Some(src) = self.eng_out.get(o * n..(o + 1) * n) else {
                continue;
            };
            for p in ports {
                let dst = match *p {
                    Port::Dante(c) => self.dante_out.get_mut(c * n..(c + 1) * n),
                    Port::Usb(c) => self.usb_out.get_mut(c * n..(c + 1) * n),
                    Port::Off => None,
                };
                if let Some(d) = dst {
                    d.copy_from_slice(src);
                }
            }
        }
    }

    fn run(&mut self, cfg: &StreamConfig, process: &mut dyn AudioProcess) {
        self.gather();
        process.process(
            AudioBuf::new(&self.eng_in, cfg.inputs, self.block),
            AudioBufMut::new(&mut self.eng_out, cfg.outputs, self.block),
        );
        self.scatter();
    }
}

struct HwStream {
    stop: Arc<AtomicBool>,
    stats: Arc<StreamStats>,
    threads: Vec<JoinHandle<()>>,
}

impl RunningStream for HwStream {
    fn stats(&self) -> Arc<StreamStats> {
        self.stats.clone()
    }
    fn stop(mut self: Box<Self>) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl AudioBackend for HwBackend {
    fn name(&self) -> &'static str {
        match self.mode {
            Mode::Dante => "dante",
            Mode::Usb => "usb",
            Mode::DanteUsb => "dante_usb",
        }
    }

    fn start(
        self: Box<Self>,
        cfg: StreamConfig,
        rt: RtConfig,
        process: Box<dyn AudioProcess>,
    ) -> anyhow::Result<Box<dyn RunningStream>> {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (rt, process);
            anyhow::bail!(
                "backend \"{}\" runs on Linux only; use \"sim\"",
                self.name()
            );
        }
        #[cfg(target_os = "linux")]
        self.start_linux(cfg, rt, process)
    }
}

impl HwBackend {
    #[cfg(target_os = "linux")]
    fn start_linux(
        self: Box<Self>,
        cfg: StreamConfig,
        rt: RtConfig,
        process: Box<dyn AudioProcess>,
    ) -> anyhow::Result<Box<dyn RunningStream>> {
        anyhow::ensure!(
            self.inputs.len() == cfg.inputs,
            "input patch has {} entries, engine has {} inputs",
            self.inputs.len(),
            cfg.inputs
        );
        anyhow::ensure!(
            self.outputs.len() == cfg.outputs,
            "output patch has {} entries, engine has {} outputs",
            self.outputs.len(),
            cfg.outputs
        );
        anyhow::ensure!(
            !(self.mode == Mode::DanteUsb && self.usb_clock),
            "audio.clock = \"usb\" is not available yet; use \"dante\""
        );
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(StreamStats::default());
        stats
            .block_period_ns
            .store(cfg.block_period_ns(), Ordering::Relaxed);
        let threads = match self.mode {
            Mode::Usb => vec![usb::start(
                *self,
                cfg,
                rt,
                process,
                stop.clone(),
                stats.clone(),
            )?],
            Mode::Dante | Mode::DanteUsb => vec![dante::start(
                *self,
                cfg,
                rt,
                process,
                stop.clone(),
                stats.clone(),
            )?],
        };
        Ok(Box::new(HwStream {
            stop,
            stats,
            threads,
        }))
    }
}

/// Plain USB: the DSP runs on the device clock (one period = one block).
#[cfg(target_os = "linux")]
mod usb {
    use super::*;
    use dc_core::pcm::{pick_rate, UsbConfig, UsbStream};

    const FULL: f32 = 2_147_483_648.0;

    pub fn start(
        b: HwBackend,
        cfg: StreamConfig,
        rt: RtConfig,
        mut process: Box<dyn AudioProcess>,
        stop: Arc<AtomicBool>,
        stats: Arc<StreamStats>,
    ) -> anyhow::Result<JoinHandle<()>> {
        let dev = b.usb.device.clone();
        let rate = pick_rate(&dev, None, cfg.sample_rate)?;
        anyhow::ensure!(
            rate == cfg.sample_rate,
            "{dev} cannot run at {} Hz (nearest {rate} Hz)",
            cfg.sample_rate
        );
        let uc = UsbConfig {
            device: &dev,
            rate,
            period: cfg.block_size,
            periods: b.usb.periods,
            nearest: false,
        };
        let mut cap = UsbStream::open(&uc, alsa_dir(false))?;
        let mut play = UsbStream::open(&uc, alsa_dir(true))?;
        anyhow::ensure!(
            cap.period() == cfg.block_size,
            "{dev}: period {} instead of {}",
            cap.period(),
            cfg.block_size
        );
        if !play.link(&cap) {
            log::warn!("{dev}: cannot link capture and playback");
        }
        let (cch, pch) = (cap.channels(), play.channels());
        let mut patch = Patch::new(&b, &cfg, (0, 0), (cch, pch));
        let n = cfg.block_size;
        Ok(std::thread::Builder::new()
            .name("x32rm-usb-audio".into())
            .spawn(move || {
                for w in crate::rt::setup_audio_thread(&rt) {
                    log::warn!("usb audio thread: {w}");
                }
                let mut inter_in = vec![0i32; n * cch];
                let mut inter_out = vec![0i32; n * pch];
                let restart = |cap: &mut UsbStream, play: &mut UsbStream| -> bool {
                    play.stop();
                    cap.stop();
                    if play.prepare().is_err() || cap.prepare().is_err() {
                        return false;
                    }
                    let silence = vec![0i32; n * pch];
                    let mut left = play.buffer();
                    while left > 0 {
                        let k = left.min(n);
                        if play.write(&silence[..k * pch]).is_err() {
                            return false;
                        }
                        left -= k;
                    }
                    true
                };
                if !restart(&mut cap, &mut play) {
                    log::error!("{dev}: cannot start the stream");
                    return;
                }
                stats.running.store(true, Ordering::Relaxed);
                while !stop.load(Ordering::Relaxed) {
                    if cap.read(&mut inter_in).is_err() {
                        stats.xruns.fetch_add(1, Ordering::Relaxed);
                        if !restart(&mut cap, &mut play) {
                            std::thread::sleep(Duration::from_millis(500));
                        }
                        continue;
                    }
                    let t0 = Instant::now();
                    for c in 0..cch {
                        for f in 0..n {
                            patch.usb_in[c * n + f] = inter_in[f * cch + c] as f32 / FULL;
                        }
                    }
                    patch.run(&cfg, process.as_mut());
                    for c in 0..pch {
                        for f in 0..n {
                            inter_out[f * pch + c] =
                                (patch.usb_out[c * n + f].clamp(-1.0, 1.0) * (FULL - 256.0)) as i32;
                        }
                    }
                    stats.record(t0.elapsed().as_nanos() as u64);
                    if play.write(&inter_out).is_err() {
                        stats.xruns.fetch_add(1, Ordering::Relaxed);
                        let _ = restart(&mut cap, &mut play);
                    }
                }
                play.stop();
                cap.stop();
                stats.running.store(false, Ordering::Relaxed);
            })?)
    }

    pub fn alsa_dir(playback: bool) -> alsa::Direction {
        if playback {
            alsa::Direction::Playback
        } else {
            alsa::Direction::Capture
        }
    }
}

/// Dante (and optional USB on its own thread): the DSP runs on the PTP media clock.
#[cfg(target_os = "linux")]
mod dante {
    use super::*;
    use dc_core::block::{read_planar, write_planar, BlockClock};
    use dc_core::device::{DeviceConfig, DeviceStats};
    use dc_core::inferno::{DanteConfig, Inferno};
    use dc_core::media::MediaTime;
    use dc_core::ring::SharedRing;

    /// Frames per Dante packet the transmitter may read ahead.
    const PACKET: i64 = 32;

    fn ring_frames(rate: u32) -> usize {
        // About 1.4 s: large against any stall, small in memory.
        (rate as usize * 4 / 3).next_power_of_two()
    }

    pub fn start(
        b: HwBackend,
        cfg: StreamConfig,
        rt: RtConfig,
        mut process: Box<dyn AudioProcess>,
        stop: Arc<AtomicBool>,
        stats: Arc<StreamStats>,
    ) -> anyhow::Result<JoinHandle<()>> {
        let (din, dout, uin, uout) = b.counts();
        let with_usb = b.mode == Mode::DanteUsb;
        let (uin, uout) = if with_usb {
            (uin.max(b.usb.inputs), uout.max(b.usb.outputs))
        } else {
            (0, 0)
        };
        let (din, dout) = (din.max(1), dout.max(1));
        let frames = ring_frames(cfg.sample_rate);
        let rx = SharedRing::new(frames, din);
        let tx = SharedRing::new(frames, dout);
        let dcfg = DanteConfig {
            name: b.dante.name.clone(),
            model: "x32rm".into(),
            bind: (!b.dante.bind.is_empty()).then(|| b.dante.bind.clone()),
            sample_rate: cfg.sample_rate,
            rx_channels: din,
            tx_channels: dout,
            latency_ns: b.dante.latency_us.saturating_mul(1000),
            process_id: b.dante.process_id,
        };
        let (mut inferno, mut clocks) = Inferno::start(
            &dcfg,
            Some(rx.clone()),
            Some(tx.clone()),
            if with_usb { 2 } else { 1 },
        )?;
        let mut media = MediaTime::new(clocks.remove(0), cfg.sample_rate);
        let usb_media = if with_usb {
            Some(MediaTime::new(clocks.remove(0), cfg.sample_rate))
        } else {
            None
        };
        let usb_rings = with_usb.then(|| {
            (
                SharedRing::new(frames, uout.max(1)),
                SharedRing::new(frames, uin.max(1)),
            )
        });
        let mut patch = Patch::new(&b, &cfg, (din, dout), (uin, uout));
        let n = cfg.block_size;
        // Output of input block p goes out at p + delay: one block of DSP time, one block of
        // wake-up slack and one packet.
        let delay = 2 * n + PACKET as usize;
        let usb_dev = b.usb.clone();
        Ok(std::thread::Builder::new()
            .name("x32rm-dante-audio".into())
            .spawn(move || {
                for w in crate::rt::setup_audio_thread(&rt) {
                    log::warn!("dante audio thread: {w}");
                }
                let stopped = || stop.load(Ordering::Relaxed);
                let Some(start) = inferno.wait_and_start(&mut media, &stopped, &dcfg.name) else {
                    inferno.shutdown();
                    return;
                };
                let mut usb_thread = None;
                if let (Some(mut um), Some((to_dev, from_dev))) = (usb_media, usb_rings.clone()) {
                    um.set_start(start);
                    let stop2 = stop.clone();
                    let dc = DeviceConfig {
                        device: usb_dev.device.clone(),
                        period: n,
                        periods: usb_dev.periods,
                        taps: 32,
                        loop_bw_hz: 0.5,
                    };
                    let rate = cfg.sample_rate;
                    usb_thread = std::thread::Builder::new()
                        .name("x32rm-usb-bridge".into())
                        .spawn(move || {
                            let st = DeviceStats::default();
                            dc_core::device::run(
                                &dc,
                                rate,
                                to_dev,
                                from_dev,
                                &mut um,
                                &st,
                                &|| stop2.load(Ordering::Relaxed),
                            );
                        })
                        .map_err(|e| log::error!("usb bridge thread: {e}"))
                        .ok();
                }
                let mut clock = BlockClock::new(n, delay, frames);
                let mut raw = vec![0i32; n * din.max(uin).max(1)];
                let mut frame = vec![0i32; dout.max(uout).max(1)];
                stats.running.store(true, Ordering::Relaxed);
                while !stopped() {
                    std::thread::sleep(Duration::from_micros(250));
                    let Some(now) = media.now_rel() else {
                        clock.reset();
                        continue;
                    };
                    while let Some(due) = clock.next_due(now, PACKET) {
                        if due.restart {
                            tx.clear();
                            if let Some((to_dev, _)) = &usb_rings {
                                to_dev.clear();
                            }
                        }
                        let t0 = Instant::now();
                        read_planar(&rx, due.pos, n, &mut raw, &mut patch.dante_in);
                        if let Some((_, from_dev)) = &usb_rings {
                            read_planar(from_dev, due.pos, n, &mut raw, &mut patch.usb_in);
                        }
                        patch.run(&cfg, process.as_mut());
                        write_planar(&tx, due.out_pos, n, &patch.dante_out, &mut frame);
                        if let Some((to_dev, _)) = &usb_rings {
                            write_planar(to_dev, due.out_pos, n, &patch.usb_out, &mut frame);
                        }
                        stats.record(t0.elapsed().as_nanos() as u64);
                    }
                    stats.xruns.store(
                        clock.late + clock.resyncs.saturating_sub(1),
                        Ordering::Relaxed,
                    );
                }
                stats.running.store(false, Ordering::Relaxed);
                if let Some(t) = usb_thread {
                    let _ = t.join();
                }
                inferno.shutdown();
                // The rings outlive Inferno: `rx`, `tx` and `usb_rings` drop here.
                drop((rx, tx, usb_rings));
            })?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_parse() {
        assert_eq!("dante:3".parse::<Port>().unwrap(), Port::Dante(2));
        assert_eq!("USB:1".parse::<Port>().unwrap(), Port::Usb(0));
        assert_eq!("off".parse::<Port>().unwrap(), Port::Off);
        assert!("usb:0".parse::<Port>().is_err());
        assert!("adat:1".parse::<Port>().is_err());
        assert_eq!(Port::Usb(4).to_string(), "usb:5");
    }

    #[test]
    fn default_patch_mirrors_outputs_to_usb() {
        let (i, o) = HwBackend::default_patch(Mode::DanteUsb, 4, 3, 2);
        assert_eq!(i[3], Port::Dante(3));
        assert_eq!(o[1], vec![Port::Dante(1), Port::Usb(1)]);
        assert_eq!(o[2], vec![Port::Dante(2)]);
    }
}
