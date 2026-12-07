//! Site sender -> UDP (localhost) -> remote receiver, with a fake engine tap.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use media::mode::{ModeTable, Selection};
use media::remote::{self, RemoteConfig, RxStats};
use media::site::{self, MediaStats, SiteConfig, Tap};
use proto::MediaCtl;

const N_IN: usize = 4;
const BLOCK: usize = 64;

fn free_udp() -> SocketAddr {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

fn tone(f: f32, a: f32, n: u64) -> f32 {
    a * (2.0 * std::f32::consts::PI * f * n as f32 / 48_000.0).sin()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

struct Run {
    card: Vec<Vec<f32>>,
    site: Arc<MediaStats>,
    rx: Arc<RxStats>,
}

/// Runs for `secs` and returns the last second of each card channel.
fn run(selection: Selection, solo: Vec<u8>, program_on_card: Option<[usize; 2]>, secs: f32) -> Run {
    run_lossy(selection, solo, program_on_card, secs, 0)
}

/// UDP relay between remote and site that drops `loss` % of the site -> remote packets.
fn relay(site: SocketAddr, loss: u32, stop: Arc<AtomicBool>) -> SocketAddr {
    let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    s.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
    let a = s.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut remote: Option<SocketAddr> = None;
        let mut rng = 12345u32;
        let mut b = vec![0u8; 65_536];
        while !stop.load(Relaxed) {
            let Ok((n, from)) = s.recv_from(&mut b) else {
                continue;
            };
            if from == site {
                rng = rng.wrapping_mul(1_103_515_245).wrapping_add(12345);
                if (rng >> 16) % 100 < loss {
                    continue;
                }
                if let Some(r) = remote {
                    let _ = s.send_to(&b[..n], r);
                }
            } else {
                remote = Some(from);
                let _ = s.send_to(&b[..n], site);
            }
        }
    });
    a
}

fn run_lossy(
    selection: Selection,
    solo: Vec<u8>,
    program_on_card: Option<[usize; 2]>,
    secs: f32,
    loss: u32,
) -> Run {
    let addr = free_udp();
    let key = [42u8; 32];
    let (sctl, rctl) = (Arc::new(MediaCtl::default()), Arc::new(MediaCtl::default()));
    *sctl.key.lock().unwrap() = Some(key);
    *rctl.key.lock().unwrap() = Some(key);
    *sctl.solo.lock().unwrap() = solo;
    let stop = Arc::new(AtomicBool::new(false));
    let ch = N_IN + 2;
    let (mut prod, cons) = rtrb::RingBuffer::new(ch * BLOCK * 400);
    let on = Arc::new(AtomicBool::new(false));
    let tap = Tap {
        audio: cons,
        on: on.clone(),
        channels: ch,
        block: BLOCK,
        rate: 48_000,
    };
    let site_stats = Arc::new(MediaStats::default());
    let table = ModeTable::default();
    let mut h = site::spawn(
        SiteConfig {
            bind: addr,
            selection,
            table: table.clone(),
            fec_loss_pct: 5,
            max_channels: 32,
        },
        tap,
        Box::new(|| (vec![0.5, 0.0, 0.0, 0.0], vec![0.1, 0.0, 0.0, 0.0])),
        sctl.clone(),
        site_stats.clone(),
        stop.clone(),
    )
    .unwrap();
    let rx = Arc::new(RxStats::default());
    let to_site = if loss > 0 {
        relay(addr, loss, stop.clone())
    } else {
        addr
    };
    let (mut mix, rh) = remote::spawn(
        RemoteConfig {
            site: to_site,
            table,
            card_channels: N_IN,
            card_rate: 48_000,
            program_on_card,
        },
        rctl.clone(),
        rx.clone(),
        stop.clone(),
    )
    .unwrap();
    h.push(rh);
    // The remote learns the mode from the control link; here it is copied by hand.
    let t0 = Instant::now();
    let mut n: u64 = 0;
    let mut card = vec![Vec::new(); N_IN];
    let mut out = vec![0.0f32; 960 * N_IN];
    let mut next = Instant::now();
    while t0.elapsed().as_secs_f32() < secs {
        rctl.mode.store(sctl.mode.load(Relaxed), Relaxed);
        // Engine: 20 ms of blocks.
        for _ in 0..15 {
            if on.load(Relaxed) && prod.slots() >= ch * BLOCK {
                let mut blk = vec![0.0f32; ch * BLOCK];
                for i in 0..BLOCK {
                    let k = n + i as u64;
                    blk[i] = tone(1000.0, 0.5, k); // input 1
                    blk[3 * BLOCK + i] = tone(500.0, 0.25, k); // input 4
                    blk[N_IN * BLOCK + i] = tone(300.0, 0.3, k); // main L
                    blk[(N_IN + 1) * BLOCK + i] = tone(300.0, 0.3, k); // main R
                }
                let c = prod.write_chunk_uninit(ch * BLOCK).unwrap();
                c.fill_from_iter(blk);
            }
            n += BLOCK as u64;
        }
        // Card: 20 ms.
        mix.render_card(&mut out, 960);
        for c in 0..N_IN {
            card[c].extend((0..960).map(|i| out[i * N_IN + c]));
        }
        next += Duration::from_millis(20);
        if let Some(d) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
    }
    stop.store(true, Relaxed);
    for t in h {
        t.join().unwrap();
    }
    let last: Vec<Vec<f32>> = card
        .into_iter()
        .map(|c| c[c.len() - 48_000..].to_vec())
        .collect();
    Run {
        card: last,
        site: site_stats,
        rx,
    }
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-9).log10()
}

#[test]
fn medium_mode_proxy_and_solo() {
    let r = run(Selection::Medium, vec![3], None, 3.0);
    // Input 1: meter proxy at RMS 0.1, peak 0.5.
    let p = r.card[0].iter().fold(0.0f32, |a, v| a.max(v.abs()));
    assert!(
        (db(rms(&r.card[0])) - db(0.1)).abs() < 2.0,
        "proxy rms {} dB",
        db(rms(&r.card[0]))
    );
    assert!((db(p) - db(0.5)).abs() < 1.0, "proxy peak {} dB", db(p));
    // Input 2: silent meters -> silence.
    assert_eq!(rms(&r.card[1]), 0.0);
    // Input 4 is soloed: its real audio (sine 0.25 peak -> RMS 0.177).
    let x = rms(&r.card[3]);
    assert!(
        (db(x) - db(0.25 / 2f32.sqrt())).abs() < 1.0,
        "solo rms {} dB",
        db(x)
    );
    assert!(r.rx.packets.load(Relaxed) > 100);
    assert!(r.site.recv_bps.load(Relaxed) > 0, "no reports at the site");
    assert_eq!(r.rx.lost.load(Relaxed), 0);
}

#[test]
fn high_mode_sends_all_channels_and_program() {
    let r = run(Selection::High, vec![], Some([1, 2]), 2.5);
    let x = rms(&r.card[0]);
    assert!(
        (db(x) - db(0.5 / 2f32.sqrt())).abs() < 1.0,
        "ch1 rms {} dB",
        db(x)
    );
    // Card 2 and 3 carry the program (main L/R sine 0.3).
    let p = rms(&r.card[1]);
    assert!(
        (db(p) - db(0.3 / 2f32.sqrt())).abs() < 1.0,
        "program rms {} dB",
        db(p)
    );
    assert!(r.rx.streams.load(Relaxed) >= N_IN as u64);
    assert!(r.site.sent_bps.load(Relaxed) > 0);
}

#[test]
fn auto_goes_down_on_loss_and_conceals() {
    // 10 % loss: Auto leaves Medium for Low after 5 s; the solo channel keeps playing.
    let r = run_lossy(Selection::Auto, vec![3], None, 8.0, 10);
    let log = r.site.log.lock().unwrap().clone();
    assert!(log.iter().any(|l| l.contains("auto: low")), "{log:?}");
    assert!(r.rx.lost.load(Relaxed) > 0);
    assert!(r.rx.concealed.load(Relaxed) > 0);
    let x = rms(&r.card[3]);
    assert!(
        db(x) > db(0.25 / 2f32.sqrt()) - 3.0,
        "solo rms {} dB",
        db(x)
    );
}
