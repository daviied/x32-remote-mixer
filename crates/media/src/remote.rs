//! Remote side: receives the site's media, keeps a jitter buffer and decoder per stream, and
//! renders the X-USB card channels (real audio where it is sent, meter-proxy noise
//! elsewhere) and the program mix.
//!
//! The receive thread (`x32rm-media-rx`) also sends hello and report packets to the site
//! every second. The output side calls `Mix::render_card` / `render_program` from the
//! playback thread (or a timer when there is no device).

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;
use proto::MediaCtl;

use crate::codec::{CodecKind, Decoder};
use crate::jitter::{JitterBuffer, Pop};
use crate::mode::{Mode, ModeTable};
use crate::packet::{
    self, Header, Kind, Report, F_PCM16, F_STEREO, STREAM_CONTROL, STREAM_PROGRAM,
};
use crate::proxy::Proxy;
use crate::resample::Resampler;
use crate::{FRAME, RATE};

#[derive(Clone, Debug)]
pub struct RemoteConfig {
    /// Site media address (UDP, the link port).
    pub site: SocketAddr,
    pub table: ModeTable,
    /// Card channels (X-USB: 32).
    pub card_channels: usize,
    /// Card output rate (the X32 runs at 44.1 or 48 kHz).
    pub card_rate: u32,
    /// Program mix on two card channels (0-based), if set.
    pub program_on_card: Option<[usize; 2]>,
}

#[derive(Debug, Default)]
pub struct RxStats {
    pub packets: AtomicU64,
    pub lost: AtomicU64,
    pub late: AtomicU64,
    pub bytes: AtomicU64,
    pub jitter_us: AtomicU64,
    pub concealed: AtomicU64,
    pub underruns: AtomicU64,
    /// Streams with real audio now.
    pub streams: AtomicU64,
    pub meters_fresh: AtomicBool,
}

struct Stream {
    jb: JitterBuffer,
    dec: Option<Decoder>,
    stereo: bool,
    kind: CodecKind,
    /// Decoded 48 kHz samples (interleaved for stereo).
    pcm: Vec<f32>,
    frame: Vec<f32>,
    last_rx: Instant,
    last_seq: Option<u32>,
    transit: Option<f64>,
    jitter: f64,
}

impl Stream {
    fn new(stereo: bool, kind: CodecKind, target: usize) -> Self {
        Self {
            jb: JitterBuffer::new(target),
            dec: Decoder::new(kind, if stereo { 2 } else { 1 }).ok(),
            stereo,
            kind,
            pcm: Vec::new(),
            frame: vec![0.0; FRAME * if stereo { 2 } else { 1 }],
            last_rx: Instant::now(),
            last_seq: None,
            transit: None,
            jitter: 0.0,
        }
    }

    /// Makes at least `n` samples (per channel) ready.
    fn pull(&mut self, n: usize, st: &RxStats) {
        let ch = if self.stereo { 2 } else { 1 };
        while self.pcm.len() < n * ch {
            let Some(dec) = self.dec.as_mut() else {
                self.pcm.resize(n * ch, 0.0);
                return;
            };
            let ok = match self.jb.pop() {
                Pop::Frame(d) => dec.decode(&d, &mut self.frame).is_ok(),
                Pop::Lost { fec } => {
                    st.concealed.fetch_add(1, Relaxed);
                    dec.conceal(fec.as_deref(), &mut self.frame).is_ok()
                }
                Pop::Wait => false,
            };
            if !ok {
                self.frame.fill(0.0);
            }
            self.pcm.extend_from_slice(&self.frame);
        }
    }
}

struct State {
    streams: HashMap<u8, Stream>,
    meters: Vec<(f32, f32)>,
    last_meter: Instant,
    target: usize,
}

/// Output side of the receiver.
pub struct Mix {
    cfg: RemoteConfig,
    st: Arc<Mutex<State>>,
    stats: Arc<RxStats>,
    proxies: Vec<Proxy>,
    rs: Vec<Resampler>,
    rs_prog: [Resampler; 2],
    out_fifo: Vec<Vec<f32>>,
    prog_fifo: [Vec<f32>; 2],
}

/// Is a stream still sending (else the channel falls back to the proxy).
const STREAM_IDLE: Duration = Duration::from_millis(500);
const METER_STALE: Duration = Duration::from_secs(2);

impl Mix {
    fn source(&mut self, frames48: usize) -> Vec<Vec<f32>> {
        let mut s = self.st.lock().unwrap();
        let now = Instant::now();
        let fresh = now.duration_since(s.last_meter) < METER_STALE;
        self.stats.meters_fresh.store(fresh, Relaxed);
        let n = self.cfg.card_channels;
        let mut out = vec![vec![0.0f32; frames48]; n + 2];
        let mut active = 0;
        for (c, o) in out.iter_mut().enumerate().take(n) {
            let st = &self.stats;
            match s.streams.get_mut(&(c as u8)) {
                Some(x) if now.duration_since(x.last_rx) < STREAM_IDLE => {
                    x.pull(frames48, st);
                    o.copy_from_slice(&x.pcm[..frames48]);
                    x.pcm.drain(..frames48);
                    active += 1;
                }
                _ => {
                    if fresh {
                        let (p, r) = s.meters.get(c).copied().unwrap_or((0.0, 0.0));
                        self.proxies[c].set(p, r);
                        self.proxies[c].fill(o);
                    }
                }
            }
        }
        self.stats.streams.store(active, Relaxed);
        if let Some(x) = s.streams.get_mut(&STREAM_PROGRAM) {
            if now.duration_since(x.last_rx) < STREAM_IDLE {
                x.pull(frames48, &self.stats);
                let (l, r) = out.split_at_mut(n + 1);
                for (i, f) in x.pcm[..2 * frames48].chunks(2).enumerate() {
                    l[n][i] = f[0];
                    r[0][i] = f[1];
                }
                x.pcm.drain(..2 * frames48);
            }
        }
        out
    }

    /// Ensures `frames` output-rate samples are ready in the fifos.
    fn fill(&mut self, frames: usize) {
        while self.out_fifo[0].len() < frames {
            let chunk = 240; // 5 ms at 48 kHz
            let src = self.source(chunk);
            let n = self.cfg.card_channels;
            for (c, s) in src.iter().enumerate().take(n) {
                self.rs[c].process(s, &mut self.out_fifo[c]);
            }
            for k in 0..2 {
                self.rs_prog[k].process(&src[n + k], &mut self.prog_fifo[k]);
            }
        }
    }

    /// Card output: `frames` frames of `card_channels` interleaved samples.
    pub fn render_card(&mut self, out: &mut [f32], frames: usize) {
        let n = self.cfg.card_channels;
        self.fill(frames);
        for c in 0..n {
            for (i, v) in self.out_fifo[c].drain(..frames).enumerate() {
                out[i * n + c] = v;
            }
        }
        if let Some([l, r]) = self.cfg.program_on_card {
            for (i, (a, b)) in self.prog_fifo[0]
                .iter()
                .zip(&self.prog_fifo[1])
                .take(frames)
                .enumerate()
            {
                if l < n {
                    out[i * n + l] = *a;
                }
                if r < n {
                    out[i * n + r] = *b;
                }
            }
        }
        let k = frames.min(self.prog_fifo[0].len());
        self.prog_fifo[0].drain(..k);
        self.prog_fifo[1].drain(..k);
    }
}

/// Starts the receive thread. Returns the output side.
pub fn spawn(
    cfg: RemoteConfig,
    ctl: Arc<MediaCtl>,
    stats: Arc<RxStats>,
    stop: Arc<AtomicBool>,
) -> Result<(Mix, JoinHandle<()>)> {
    let bind: SocketAddr = if cfg.site.is_ipv4() {
        "0.0.0.0:0".parse()?
    } else {
        "[::]:0".parse()?
    };
    let sock = UdpSocket::bind(bind)?;
    sock.set_read_timeout(Some(Duration::from_millis(100)))?;
    let target = |m: Mode, t: &ModeTable| (t.get(m).jitter_ms as usize).div_ceil(20);
    let st = Arc::new(Mutex::new(State {
        streams: HashMap::new(),
        meters: Vec::new(),
        last_meter: Instant::now() - METER_STALE,
        target: target(Mode::Medium, &cfg.table),
    }));
    let n = cfg.card_channels;
    let meter_hz = cfg.table.medium.meter_hz.max(1);
    let mix = Mix {
        cfg: cfg.clone(),
        st: st.clone(),
        stats: stats.clone(),
        proxies: (0..n)
            .map(|c| Proxy::new(RATE, meter_hz, c as u32 * 7919 + 1))
            .collect(),
        rs: (0..n)
            .map(|_| Resampler::new(RATE, cfg.card_rate))
            .collect(),
        rs_prog: [
            Resampler::new(RATE, cfg.card_rate),
            Resampler::new(RATE, cfg.card_rate),
        ],
        out_fifo: vec![Vec::new(); n],
        prog_fifo: [Vec::new(), Vec::new()],
    };
    let h = std::thread::Builder::new()
        .name("x32rm-media-rx".into())
        .spawn(move || {
            let mut buf = vec![0u8; 65_536];
            let mut out = Vec::new();
            let (mut hello_seq, mut report_seq) = (1u32, 1u32);
            let mut last_tx = Instant::now() - Duration::from_secs(2);
            let (mut iv_start, mut iv_packets, mut iv_bytes) = (Instant::now(), 0u32, 0u64);
            let (mut base_lost, mut base_late) = (0u64, 0u64);
            let t0 = Instant::now();
            let mut last_mode = proto::MODE_UNKNOWN;
            while !stop.load(Relaxed) {
                let key = *ctl.key.lock().unwrap();
                let now = Instant::now();
                // Mode from the site: jitter target.
                let m = ctl.mode.load(Relaxed);
                if m != last_mode {
                    last_mode = m;
                    if let Some(mode) = Mode::from_code(m) {
                        let mut s = st.lock().unwrap();
                        s.target = target(mode, &cfg.table);
                        let t = s.target;
                        for x in s.streams.values_mut() {
                            x.jb.set_target(t);
                        }
                    }
                }
                if let Some(k) = key {
                    if now.duration_since(last_tx) >= Duration::from_secs(1) {
                        let el = now.duration_since(iv_start).as_millis() as u32;
                        let jitter = st
                            .lock()
                            .unwrap()
                            .streams
                            .values()
                            .map(|x| x.jitter)
                            .fold(0.0, f64::max);
                        stats
                            .jitter_us
                            .store((jitter / RATE as f64 * 1e6) as u64, Relaxed);
                        let lost = stats.lost.load(Relaxed);
                        let late = stats.late.load(Relaxed);
                        let r = Report {
                            interval_ms: el.max(1),
                            packets: iv_packets,
                            lost: (lost - base_lost) as u32,
                            late: (late - base_late) as u32,
                            bytes: iv_bytes as u32,
                            jitter_us: stats.jitter_us.load(Relaxed) as u32,
                        };
                        base_lost = lost;
                        base_late = late;
                        (iv_start, iv_packets, iv_bytes) = (now, 0, 0);
                        let h = Header {
                            kind: Kind::Hello,
                            stream: STREAM_CONTROL,
                            flags: 0,
                            seq: hello_seq,
                            ts: 0,
                        };
                        packet::seal(&k, &h, &[], &mut out);
                        let _ = sock.send_to(&out, cfg.site);
                        let h = Header {
                            kind: Kind::Report,
                            stream: STREAM_CONTROL,
                            flags: 0,
                            seq: report_seq,
                            ts: 0,
                        };
                        packet::seal(&k, &h, &r.encode(), &mut out);
                        let _ = sock.send_to(&out, cfg.site);
                        hello_seq = hello_seq.wrapping_add(1);
                        report_seq = report_seq.wrapping_add(1);
                        last_tx = now;
                    }
                }
                let Ok((len, from)) = sock.recv_from(&mut buf) else {
                    continue;
                };
                if from.ip() != cfg.site.ip() {
                    continue;
                }
                let Some(k) = key else { continue };
                let Ok((h, pl)) = packet::open(&k, &buf[..len]) else {
                    continue;
                };
                stats.packets.fetch_add(1, Relaxed);
                stats.bytes.fetch_add(len as u64, Relaxed);
                iv_packets += 1;
                iv_bytes += len as u64;
                match h.kind {
                    Kind::Meter => {
                        if let Some((p, r)) = crate::meters::decode(pl) {
                            let mut s = st.lock().unwrap();
                            s.meters = p.into_iter().zip(r).collect();
                            s.last_meter = now;
                        }
                    }
                    Kind::Audio => {
                        let stereo = h.flags & F_STEREO != 0;
                        let kind = if h.flags & F_PCM16 != 0 {
                            CodecKind::Pcm16
                        } else {
                            CodecKind::Opus
                        };
                        let mut s = st.lock().unwrap();
                        let t = s.target;
                        let x = s
                            .streams
                            .entry(h.stream)
                            .or_insert_with(|| Stream::new(stereo, kind, t));
                        if x.stereo != stereo || x.kind != kind {
                            *x = Stream::new(stereo, kind, t);
                        }
                        // A stream that was idle starts fresh.
                        if now.duration_since(x.last_rx) > STREAM_IDLE {
                            *x = Stream::new(stereo, kind, t);
                        }
                        x.last_rx = now;
                        if let Some(l) = x.last_seq {
                            if packet::seq_after(h.seq, l) {
                                let gap = h.seq.wrapping_sub(l).wrapping_sub(1);
                                if gap < 1000 {
                                    stats.lost.fetch_add(gap as u64, Relaxed);
                                }
                                x.last_seq = Some(h.seq);
                            } else {
                                stats.late.fetch_add(1, Relaxed);
                                // A late packet that was counted lost is not lost after all.
                                // Only this thread writes `lost`.
                                let v = stats.lost.load(Relaxed);
                                stats.lost.store(v.saturating_sub(1), Relaxed);
                            }
                        } else {
                            x.last_seq = Some(h.seq);
                        }
                        // RFC 3550 interarrival jitter (48 kHz units).
                        let arrival = now.duration_since(t0).as_secs_f64() * RATE as f64;
                        let tr = arrival - h.ts as f64;
                        if let Some(p) = x.transit {
                            let d = (tr - p).abs();
                            x.jitter += (d - x.jitter) / 16.0;
                        }
                        x.transit = Some(tr);
                        x.jb.push(h.seq, pl.to_vec());
                        let u: u64 = s.streams.values().map(|x| x.jb.stats.underruns).sum();
                        stats.underruns.store(u, Relaxed);
                    }
                    Kind::Probe | Kind::Hello | Kind::Report => {}
                }
            }
        })?;
    Ok((mix, h))
}
