//! `x32rm media-bench`: measures the real upload of each bandwidth mode. The site sender
//! runs on a synthetic tap (tones and noise on every channel, solos in use) and sends to a
//! local socket that counts the bytes.

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use proto::MediaCtl;

use crate::mode::{Mode, ModeTable, Selection};
use crate::packet::{self, Header, Kind, STREAM_CONTROL};
use crate::site::{self, MediaStats, SiteConfig, Tap};

#[derive(Clone, Debug)]
pub struct BenchResult {
    pub mode: Mode,
    /// Measured payload + UDP/IP + WireGuard estimate, kbit/s.
    pub kbps: f64,
    /// The table's estimate.
    pub expected_kbps: f64,
    pub packets_per_s: f64,
}

/// Runs one mode for `secs` seconds with `channels` inputs.
pub fn run(mode: Mode, channels: usize, secs: f64, table: &ModeTable) -> Result<BenchResult> {
    let key = [9u8; 32];
    let ctl = Arc::new(MediaCtl::default());
    *ctl.key.lock().unwrap() = Some(key);
    *ctl.solo.lock().unwrap() = (0..channels as u8).collect();
    let stop = Arc::new(AtomicBool::new(false));
    let addr = UdpSocket::bind("127.0.0.1:0")?.local_addr()?;
    let ch = channels + 2;
    let block = 64;
    let (mut prod, cons) = rtrb::RingBuffer::new(ch * block * 800);
    let on = Arc::new(AtomicBool::new(false));
    let tap = Tap {
        audio: cons,
        on: on.clone(),
        channels: ch,
        block,
        rate: crate::RATE,
    };
    let stats = Arc::new(MediaStats::default());
    let selection = match mode {
        Mode::High => Selection::High,
        Mode::Medium => Selection::Medium,
        Mode::Low => Selection::Low,
    };
    let n = channels;
    let h = site::spawn(
        SiteConfig {
            bind: addr,
            selection,
            table: table.clone(),
            fec_loss_pct: 5,
            max_channels: 32,
        },
        tap,
        Box::new(move || (vec![0.5; n], vec![0.1; n])),
        ctl,
        stats,
        stop.clone(),
    )?;
    let rx = UdpSocket::bind("127.0.0.1:0")?;
    rx.set_read_timeout(Some(Duration::from_millis(5)))?;
    let mut buf = vec![0u8; 65_536];
    let mut pkt = Vec::new();
    let mut hello_seq = 1u32;
    let t0 = Instant::now();
    let mut last_hello = t0 - Duration::from_secs(1);
    let (mut bytes, mut packets) = (0u64, 0u64);
    let warm = Duration::from_secs(1);
    let mut rng = 1u32;
    let mut k: u64 = 0;
    while t0.elapsed().as_secs_f64() < secs + warm.as_secs_f64() {
        if last_hello.elapsed() >= Duration::from_millis(500) {
            packet::seal(
                &key,
                &Header {
                    kind: Kind::Hello,
                    stream: STREAM_CONTROL,
                    flags: 0,
                    seq: hello_seq,
                    ts: 0,
                },
                &[],
                &mut pkt,
            );
            rx.send_to(&pkt, addr)?;
            hello_seq += 1;
            last_hello = Instant::now();
        }
        // Feed audio up to real time: a different tone plus noise per channel.
        if on.load(Relaxed) {
            let due = (t0.elapsed().as_secs_f64() * crate::RATE as f64) as u64;
            while k < due {
                if prod.slots() < ch * block {
                    break;
                }
                let mut blk = vec![0.0f32; ch * block];
                for c in 0..ch {
                    let f = 110.0 * (1.0 + c as f32 * 0.37);
                    for i in 0..block {
                        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let noise = (rng >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
                        let t = (k + i as u64) as f32 / crate::RATE as f32;
                        blk[c * block + i] =
                            0.3 * (std::f32::consts::TAU * f * t).sin() + 0.05 * noise;
                    }
                }
                let w = prod.write_chunk_uninit(ch * block).unwrap();
                w.fill_from_iter(blk);
                k += block as u64;
            }
        }
        let until = Instant::now() + Duration::from_millis(5);
        while Instant::now() < until {
            if let Ok((len, _)) = rx.recv_from(&mut buf) {
                if t0.elapsed() >= warm {
                    bytes += len as u64;
                    packets += 1;
                }
            }
        }
    }
    stop.store(true, Relaxed);
    for t in h {
        let _ = t.join();
    }
    // UDP/IP 28 + WireGuard 32 bytes per packet.
    let kbps = (bytes as f64 + packets as f64 * 60.0) * 8.0 / secs / 1000.0;
    Ok(BenchResult {
        mode,
        kbps,
        expected_kbps: table.upload_kbps(mode, channels as u32),
        packets_per_s: packets as f64 / secs,
    })
}
