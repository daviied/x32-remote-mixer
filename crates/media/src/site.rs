//! Site side: encodes the tapped engine audio and meters, sends them to the remote over
//! UDP, reads its receive reports and runs the Auto bandwidth controller.
//!
//! Two plain threads (not real-time, not on the DSP cores): `x32rm-media-tx` reads the
//! engine tap, resamples to 48 kHz, encodes and sends; `x32rm-media-rx` takes the remote's
//! hello and report packets.

use std::collections::{HashMap, VecDeque};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use proto::MediaCtl;

use crate::codec::{CodecKind, Encoder};
use crate::mode::{Auto, Decision, Mode, ModeTable, Sample, Selection};
use crate::packet::{
    self, Header, Kind, Report, F_PCM16, F_STEREO, MAX_PAYLOAD, STREAM_METERS, STREAM_PROGRAM,
};
use crate::resample::Resampler;
use crate::{FRAME, RATE};

#[derive(Clone, Debug)]
pub struct SiteConfig {
    /// UDP address (same port number as the TCP control link).
    pub bind: SocketAddr,
    pub selection: Selection,
    pub table: ModeTable,
    /// Expected loss for Opus in-band FEC (percent).
    pub fec_loss_pct: u8,
    /// Channels that can go to the remote (X-USB card: 32).
    pub max_channels: usize,
}

/// The engine tap (see `engine::graph::MediaTap`): inputs, then main L/R, planar per block.
pub struct Tap {
    pub audio: rtrb::Consumer<f32>,
    pub on: Arc<AtomicBool>,
    pub channels: usize,
    pub block: usize,
    pub rate: u32,
}

/// Input meters now: (peak, rms) per input, linear.
pub type MeterFn = Box<dyn Fn() -> (Vec<f32>, Vec<f32>) + Send>;

#[derive(Debug, Default)]
pub struct MediaStats {
    pub peer: Mutex<String>,
    pub sent_bps: AtomicU64,
    pub recv_bps: AtomicU64,
    /// Loss in 1/100 percent.
    pub loss_x100: AtomicU64,
    pub jitter_us: AtomicU64,
    pub late: AtomicU64,
    pub capacity_kbps: AtomicU64,
    pub probing: AtomicBool,
    pub streams: AtomicU64,
    /// Recent Auto decisions and mode changes.
    pub log: Mutex<VecDeque<String>>,
}

impl MediaStats {
    pub fn note(&self, s: String) {
        log::info!("media: {s}");
        let mut l = self.log.lock().unwrap();
        l.push_back(s);
        while l.len() > 50 {
            l.pop_front();
        }
    }
}

struct Shared {
    peer: Mutex<Option<(SocketAddr, Instant)>>,
    probe: Mutex<Option<(Instant, f64)>>,
}

const PEER_TIMEOUT: Duration = Duration::from_secs(5);

/// Starts both threads. They end when `stop` turns true.
pub fn spawn(
    cfg: SiteConfig,
    tap: Tap,
    meters: MeterFn,
    ctl: Arc<MediaCtl>,
    stats: Arc<MediaStats>,
    stop: Arc<AtomicBool>,
) -> Result<Vec<JoinHandle<()>>> {
    let sock = UdpSocket::bind(cfg.bind).with_context(|| format!("media bind udp {}", cfg.bind))?;
    sock.set_read_timeout(Some(Duration::from_millis(200)))?;
    let rx_sock = sock.try_clone()?;
    let start = cfg.selection.fixed().unwrap_or(Mode::Medium);
    ctl.mode.store(start.code(), Relaxed);
    ctl.selection.store(cfg.selection.code(), Relaxed);
    let sh = Arc::new(Shared {
        peer: Mutex::new(None),
        probe: Mutex::new(None),
    });
    let n_in = tap.channels - 2;
    let tx = {
        let (cfg, ctl, stats, stop, sh) = (
            cfg.clone(),
            ctl.clone(),
            stats.clone(),
            stop.clone(),
            sh.clone(),
        );
        std::thread::Builder::new()
            .name("x32rm-media-tx".into())
            .spawn(move || send_loop(cfg, tap, meters, sock, ctl, stats, stop, sh))?
    };
    let rx = std::thread::Builder::new()
        .name("x32rm-media-rx".into())
        .spawn(move || recv_loop(cfg, n_in, rx_sock, ctl, stats, stop, sh))?;
    Ok(vec![tx, rx])
}

fn recv_loop(
    cfg: SiteConfig,
    n_in: usize,
    sock: UdpSocket,
    ctl: Arc<MediaCtl>,
    stats: Arc<MediaStats>,
    stop: Arc<AtomicBool>,
    sh: Arc<Shared>,
) {
    let mut buf = vec![0u8; 2048];
    let channels = n_in.min(cfg.max_channels) as u32;
    let mut auto = Auto::new(cfg.selection.fixed().unwrap_or(Mode::Medium), channels);
    let mut last_seq: HashMap<Kind, u32> = HashMap::new();
    while !stop.load(Relaxed) {
        let now = Instant::now();
        {
            let mut p = sh.peer.lock().unwrap();
            if p.is_some_and(|(_, t)| now.duration_since(t) > PEER_TIMEOUT) {
                *p = None;
                stats.note("remote media stopped (no hello for 5 s)".into());
            }
        }
        let Ok((n, from)) = sock.recv_from(&mut buf) else {
            continue;
        };
        let Some(key) = *ctl.key.lock().unwrap() else {
            continue;
        };
        let Ok((h, pl)) = packet::open(&key, &buf[..n]) else {
            continue;
        };
        // Replay guard for hello/report: sequence must grow (per session key).
        if let Some(&l) = last_seq.get(&h.kind) {
            if !packet::seq_after(h.seq, l) && h.seq != 0 {
                continue;
            }
        }
        last_seq.insert(h.kind, h.seq);
        match h.kind {
            Kind::Hello => {
                let mut p = sh.peer.lock().unwrap();
                if p.is_none_or(|(a, _)| a != from) {
                    *stats.peer.lock().unwrap() = from.to_string();
                    stats.note(format!("remote media at {from}"));
                }
                *p = Some((from, now));
            }
            Kind::Report => {
                let Some(r) = Report::decode(pl) else {
                    continue;
                };
                stats.recv_bps.store((r.kbps() * 1000.0) as u64, Relaxed);
                stats
                    .loss_x100
                    .store((r.loss_pct() * 100.0) as u64, Relaxed);
                stats.jitter_us.store(r.jitter_us as u64, Relaxed);
                stats.late.fetch_add(r.late as u64, Relaxed);
                // The selection can change at run time (web UI).
                if let Some(m) = Selection::from_code(ctl.selection.load(Relaxed)).fixed() {
                    if ctl.mode.swap(m.code(), Relaxed) != m.code() {
                        stats.note(format!("manual: {}", m.as_str()));
                    }
                    auto.mode = m;
                    continue;
                }
                let s = Sample {
                    sent_kbps: stats.sent_bps.load(Relaxed) as f64 / 1000.0,
                    received_kbps: r.kbps(),
                    loss_pct: r.loss_pct(),
                    rtt_ms: 0.0,
                };
                match auto.tick(now, s, &cfg.table) {
                    Decision::Stay => {}
                    Decision::Switch { to, why } => {
                        ctl.mode.store(to.code(), Relaxed);
                        *sh.probe.lock().unwrap() = None;
                        stats.note(format!("auto: {} ({why})", to.as_str()));
                    }
                    Decision::Probe { kbps } => {
                        *sh.probe.lock().unwrap() = Some((now + crate::mode::PROBE_MAX, kbps));
                        stats.note(format!("auto: probe at {kbps:.0} kbit/s"));
                    }
                }
                if auto.probing().is_none() {
                    *sh.probe.lock().unwrap() = None;
                }
                stats.probing.store(auto.probing().is_some(), Relaxed);
                stats
                    .capacity_kbps
                    .store(auto.capacity_kbps() as u64, Relaxed);
            }
            _ => {}
        }
    }
}

struct Stream {
    enc: Encoder,
    kbps: u32,
    seq: u32,
}

#[allow(clippy::too_many_arguments)]
fn send_loop(
    cfg: SiteConfig,
    mut tap: Tap,
    meters: MeterFn,
    sock: UdpSocket,
    ctl: Arc<MediaCtl>,
    stats: Arc<MediaStats>,
    stop: Arc<AtomicBool>,
    sh: Arc<Shared>,
) {
    let ch = tap.channels;
    let n_in = ch - 2;
    let kind = CodecKind::best();
    let flags = if kind == CodecKind::Pcm16 { F_PCM16 } else { 0 };
    // Opus packets stay under the MTU. PCM16 (sim and tests only) is larger and is left to
    // IP fragmentation.
    let fits = |p: &[u8]| kind == CodecKind::Pcm16 || p.len() <= MAX_PAYLOAD;
    let mut rs: Vec<Resampler> = (0..ch).map(|_| Resampler::new(tap.rate, RATE)).collect();
    let mut fifo: Vec<Vec<f32>> = vec![Vec::new(); ch];
    let mut streams: HashMap<u8, Stream> = HashMap::new();
    let mut frame_no: u32 = 0;
    let mut pkt = Vec::with_capacity(1500);
    let mut payload = Vec::with_capacity(1500);
    let mut pcm = vec![0.0f32; 2 * FRAME];
    let mut meter_seq = 0u32;
    let mut probe_seq = 0u32;
    let mut last_meter = Instant::now();
    let mut sec_start = Instant::now();
    let mut sec_bytes = 0u64;
    let mut was_on = false;
    let mut last_mode = Mode::from_code(ctl.mode.load(Relaxed)).unwrap_or_default();
    while !stop.load(Relaxed) {
        let peer = sh.peer.lock().unwrap().map(|p| p.0);
        let key = *ctl.key.lock().unwrap();
        let (Some(peer), Some(key)) = (peer, key) else {
            if was_on {
                tap.on.store(false, Relaxed);
                was_on = false;
                streams.clear();
            }
            // Drain what is left.
            let n = tap.audio.slots();
            if let Ok(c) = tap.audio.read_chunk(n) {
                c.commit_all();
            }
            fifo.iter_mut().for_each(Vec::clear);
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        if !was_on {
            tap.on.store(true, Relaxed);
            was_on = true;
        }
        let mode = Mode::from_code(ctl.mode.load(Relaxed)).unwrap_or_default();
        if mode != last_mode {
            stats.note(format!("mode {} -> {}", last_mode.as_str(), mode.as_str()));
            last_mode = mode;
        }
        let set = cfg.table.get(mode).clone();
        // Read whole blocks from the tap.
        let need = ch * tap.block;
        let mut got = false;
        while tap.audio.slots() >= need {
            let c = tap.audio.read_chunk(need).unwrap();
            let (a, b) = c.as_slices();
            for (k, r) in rs.iter_mut().enumerate() {
                let lo = k * tap.block;
                let hi = lo + tap.block;
                // The chunk may wrap: copy the planar run out first.
                let run: Vec<f32> = a
                    .iter()
                    .chain(b.iter())
                    .skip(lo)
                    .take(hi - lo)
                    .copied()
                    .collect();
                r.process(&run, &mut fifo[k]);
            }
            c.commit_all();
            got = true;
        }
        let mut send = |h: Header, pl: &[u8], pkt: &mut Vec<u8>| {
            packet::seal(&key, &h, pl, pkt);
            if sock.send_to(pkt, peer).is_ok() {
                sec_bytes += pkt.len() as u64;
            }
        };
        while fifo.iter().all(|f| f.len() >= FRAME) {
            let ts = frame_no.wrapping_mul(FRAME as u32);
            // Which channels carry real audio.
            let list: Vec<u8> = if set.channel_audio {
                (0..n_in.min(cfg.max_channels) as u8).collect()
            } else {
                let s = ctl.solo.lock().unwrap();
                s.iter()
                    .copied()
                    .filter(|&c| (c as usize) < n_in.min(cfg.max_channels))
                    .take(set.solo_channels as usize)
                    .collect()
            };
            let kbps = if set.channel_audio {
                set.channel_kbps
            } else {
                set.solo_kbps
            };
            streams.retain(|id, _| *id == STREAM_PROGRAM || list.contains(id));
            for &c in &list {
                let st = match streams.get_mut(&c) {
                    Some(s) => s,
                    None => match Encoder::new(kind, 1, kbps, cfg.fec_loss_pct) {
                        Ok(enc) => streams.entry(c).or_insert(Stream { enc, kbps, seq: 0 }),
                        Err(e) => {
                            log::warn!("media encoder: {e:#}");
                            continue;
                        }
                    },
                };
                if st.kbps != kbps {
                    let _ = st.enc.set_bitrate(kbps);
                    st.kbps = kbps;
                }
                if st
                    .enc
                    .encode(&fifo[c as usize][..FRAME], &mut payload)
                    .is_ok()
                    && fits(&payload)
                {
                    send(
                        Header {
                            kind: Kind::Audio,
                            stream: c,
                            flags,
                            seq: st.seq,
                            ts,
                        },
                        &payload,
                        &mut pkt,
                    );
                    st.seq = st.seq.wrapping_add(1);
                }
            }
            // Program mix: main L/R, stereo.
            for i in 0..FRAME {
                pcm[2 * i] = fifo[n_in][i];
                pcm[2 * i + 1] = fifo[n_in + 1][i];
            }
            let pk = set.program_kbps;
            if let std::collections::hash_map::Entry::Vacant(v) = streams.entry(STREAM_PROGRAM) {
                match Encoder::new(kind, 2, pk, cfg.fec_loss_pct) {
                    Ok(enc) => {
                        v.insert(Stream {
                            enc,
                            kbps: pk,
                            seq: 0,
                        });
                    }
                    Err(e) => log::warn!("media encoder: {e:#}"),
                }
            }
            if let Some(st) = streams.get_mut(&STREAM_PROGRAM) {
                if st.kbps != pk {
                    let _ = st.enc.set_bitrate(pk);
                    st.kbps = pk;
                }
                if st.enc.encode(&pcm, &mut payload).is_ok() && fits(&payload) {
                    send(
                        Header {
                            kind: Kind::Audio,
                            stream: STREAM_PROGRAM,
                            flags: flags | F_STEREO,
                            seq: st.seq,
                            ts,
                        },
                        &payload,
                        &mut pkt,
                    );
                    st.seq = st.seq.wrapping_add(1);
                }
            }
            // Probe padding: fill up to the probe rate for this 20 ms frame.
            if let Some((until, rate)) = *sh.probe.lock().unwrap() {
                if Instant::now() < until {
                    let want = (rate * 1000.0 / 8.0 / 50.0) as u64;
                    let have = (stats.sent_bps.load(Relaxed) / 8 / 50).min(want);
                    let mut left = want.saturating_sub(have);
                    payload.clear();
                    payload.resize(MAX_PAYLOAD, 0);
                    while left > 100 {
                        let n = (left as usize).min(MAX_PAYLOAD);
                        send(
                            Header {
                                kind: Kind::Probe,
                                stream: 0,
                                flags: 0,
                                seq: probe_seq,
                                ts,
                            },
                            &payload[..n],
                            &mut pkt,
                        );
                        probe_seq = probe_seq.wrapping_add(1);
                        left -= n as u64;
                    }
                }
            }
            for f in fifo.iter_mut() {
                f.drain(..FRAME);
            }
            frame_no = frame_no.wrapping_add(1);
        }
        stats.streams.store(streams.len() as u64, Relaxed);
        // Meter frames.
        if set.meter_hz > 0
            && last_meter.elapsed() >= Duration::from_secs_f64(1.0 / set.meter_hz as f64)
        {
            last_meter = Instant::now();
            let (p, r) = meters();
            let n = p.len().min(cfg.max_channels);
            crate::meters::encode(&p[..n], &r[..n.min(r.len())], &mut payload);
            let ts = frame_no.wrapping_mul(FRAME as u32);
            send(
                Header {
                    kind: Kind::Meter,
                    stream: STREAM_METERS,
                    flags: 0,
                    seq: meter_seq,
                    ts,
                },
                &payload,
                &mut pkt,
            );
            meter_seq = meter_seq.wrapping_add(1);
        }
        let el = sec_start.elapsed();
        if el >= Duration::from_secs(1) {
            stats
                .sent_bps
                .store((sec_bytes as f64 * 8.0 / el.as_secs_f64()) as u64, Relaxed);
            sec_bytes = 0;
            sec_start = Instant::now();
        }
        if !got {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    tap.on.store(false, Relaxed);
}
