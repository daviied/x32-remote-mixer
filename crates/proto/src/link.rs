//! Control-channel session over TCP: handshake, heartbeat (1 s, link down after 3 s of
//! silence), RTT, and a per-parameter coalescer (latest value only, at most 30 Hz each).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use x32osc::Value;

use crate::codec::{hello_key, media_key, session_key, tree_hash, Codec, Role, MAX_FRAME};
use crate::{Msg, VERSION};

pub const HEARTBEAT: Duration = Duration::from_secs(1);
pub const TIMEOUT: Duration = Duration::from_secs(3);
/// Per-parameter send interval (30 Hz).
pub const COALESCE: Duration = Duration::from_millis(33);

/// Live link numbers for the status page.
#[derive(Default, Debug)]
pub struct LinkStats {
    pub up: AtomicBool,
    pub rtt_us: AtomicU64,
    pub tx_bytes: AtomicU64,
    pub rx_bytes: AtomicU64,
    pub sessions: AtomicU64,
    pub peer: Mutex<String>,
    pub last_error: Mutex<String>,
}

impl LinkStats {
    pub fn json(&self) -> String {
        format!(
            "{{\"up\":{},\"rtt_ms\":{:.1},\"tx_bytes\":{},\"rx_bytes\":{},\"sessions\":{},\"peer\":{:?},\"error\":{:?}}}",
            self.up.load(Ordering::Relaxed),
            self.rtt_us.load(Ordering::Relaxed) as f64 / 1000.0,
            self.tx_bytes.load(Ordering::Relaxed),
            self.rx_bytes.load(Ordering::Relaxed),
            self.sessions.load(Ordering::Relaxed),
            self.peer.lock().unwrap().as_str(),
            self.last_error.lock().unwrap().as_str(),
        )
    }
}

/// An open session. `rx` ends (None) when the link goes down; dropping `tx` closes it.
pub struct Session {
    pub tx: mpsc::Sender<Msg>,
    pub rx: mpsc::Receiver<Msg>,
    pub peer_name: String,
    /// Key for the UDP media packets of this session.
    pub media_key: [u8; 32],
    tasks: [JoinHandle<()>; 2],
}

impl Drop for Session {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

async fn read_frame(r: &mut (impl AsyncReadExt + Unpin)) -> Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let n = u32::from_be_bytes(len) as usize;
    ensure!(n <= MAX_FRAME, "frame of {n} bytes is too large");
    let mut b = vec![0u8; n];
    r.read_exact(&mut b).await?;
    Ok(b)
}

fn now_ms(t0: Instant) -> u64 {
    t0.elapsed().as_millis() as u64
}

/// Runs the handshake on a connected stream and starts the session tasks.
pub async fn handshake(
    stream: TcpStream,
    psk: &str,
    role: Role,
    name: &str,
    stats: Arc<LinkStats>,
) -> Result<Session> {
    ensure!(!psk.is_empty(), "link pre-shared key is not set");
    stream.set_nodelay(true)?;
    let (mut rd, mut wr) = stream.into_split();
    let hk = hello_key(psk);
    let (mut enc, mut dec) = (Codec::new(hk), Codec::new(hk));
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce).map_err(|e| anyhow::anyhow!("random nonce: {e}"))?;
    let th = tree_hash(x32osc::Tree::x32());
    wr.write_all(&enc.encode(&Msg::Hello {
        version: VERSION,
        role,
        tree_hash: th,
        nonce,
        name: name.into(),
    }))
    .await?;
    let f = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut rd))
        .await
        .context("no hello from the peer")??;
    let Msg::Hello {
        version,
        role: prole,
        tree_hash: pth,
        nonce: pnonce,
        name: pname,
    } = dec.decode(&f)?
    else {
        anyhow::bail!("the peer did not start with hello");
    };
    ensure!(
        version == VERSION,
        "protocol version {version}, this side has {VERSION}"
    );
    ensure!(
        pth == th,
        "parameter tree differs (different x32rm versions)"
    );
    ensure!(prole != role, "both sides have the same role");
    let (sn, rn) = if role == Role::Site {
        (&nonce, &pnonce)
    } else {
        (&pnonce, &nonce)
    };
    let sk = session_key(psk, sn, rn);
    enc.rekey(sk);
    dec.rekey(sk);

    let (app_tx, mut out_rx) = mpsc::channel::<Msg>(4096);
    let (in_tx, app_rx) = mpsc::channel::<Msg>(4096);
    let (raw_tx, mut raw_rx) = mpsc::channel::<Msg>(4096);
    stats.up.store(true, Ordering::Relaxed);
    stats.sessions.fetch_add(1, Ordering::Relaxed);
    *stats.peer.lock().unwrap() = pname.clone();

    let st = stats.clone();
    let reader = tokio::spawn(async move {
        loop {
            let f = match read_frame(&mut rd).await {
                Ok(f) => f,
                Err(e) => {
                    log::info!("link: read: {e:#}");
                    break;
                }
            };
            st.rx_bytes.fetch_add(f.len() as u64 + 4, Ordering::Relaxed);
            match dec.decode(&f) {
                Ok(m) => {
                    if raw_tx.send(m).await.is_err() {
                        break;
                    }
                }
                Err(e) => {
                    log::warn!("link: {e:#}; closing");
                    *st.last_error.lock().unwrap() = format!("{e:#}");
                    break;
                }
            }
        }
    });
    let st = stats.clone();
    let writer = tokio::spawn(async move {
        let t0 = Instant::now();
        let mut last_rx = Instant::now();
        let mut tick = tokio::time::interval(HEARTBEAT);
        loop {
            let out = tokio::select! {
                m = out_rx.recv() => match m {
                    Some(m) => Some(m),
                    None => break,
                },
                m = raw_rx.recv() => {
                    let Some(m) = m else { break };
                    last_rx = Instant::now();
                    match m {
                        Msg::Heartbeat { t_ms } => Some(Msg::HeartbeatAck { t_ms }),
                        Msg::HeartbeatAck { t_ms } => {
                            st.rtt_us.store(now_ms(t0).saturating_sub(t_ms) * 1000, Ordering::Relaxed);
                            None
                        }
                        m => {
                            if in_tx.send(m).await.is_err() {
                                break;
                            }
                            None
                        }
                    }
                }
                _ = tick.tick() => {
                    if last_rx.elapsed() > TIMEOUT {
                        log::warn!("link: no data for {TIMEOUT:?}; link down");
                        *st.last_error.lock().unwrap() = "heartbeat timeout".into();
                        break;
                    }
                    Some(Msg::Heartbeat { t_ms: now_ms(t0) })
                }
            };
            if let Some(m) = out {
                let f = enc.encode(&m);
                st.tx_bytes.fetch_add(f.len() as u64, Ordering::Relaxed);
                if let Err(e) = wr.write_all(&f).await {
                    log::info!("link: write: {e}");
                    break;
                }
            }
        }
        st.up.store(false, Ordering::Relaxed);
    });
    Ok(Session {
        tx: app_tx,
        rx: app_rx,
        peer_name: pname,
        media_key: media_key(&sk),
        tasks: [reader, writer],
    })
}

/// Keeps the latest value of each parameter and releases it at most every `COALESCE`.
#[derive(Default)]
pub struct Coalescer {
    pending: HashMap<u32, (Value, u8, u64)>,
    last: HashMap<u32, Instant>,
}

impl Coalescer {
    pub fn push(&mut self, id: u32, value: Value, origin: u8, seq: u64) {
        self.pending.insert(id, (value, origin, seq));
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Deltas due at `now`.
    pub fn due(&mut self, now: Instant) -> Vec<Msg> {
        let mut out = Vec::new();
        let last = &mut self.last;
        self.pending.retain(|&id, (v, o, s)| {
            let ok = last
                .get(&id)
                .is_none_or(|t| now.duration_since(*t) >= COALESCE);
            if ok {
                last.insert(id, now);
                out.push(Msg::Delta {
                    id,
                    value: v.clone(),
                    origin: *o,
                    seq: *s,
                });
            }
            !ok
        });
        if last.len() > 20_000 {
            last.retain(|_, t| now.duration_since(*t) < COALESCE);
        }
        out.sort_by_key(|m| {
            if let Msg::Delta { seq, .. } = m {
                *seq
            } else {
                0
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    async fn pair(psk_a: &str, psk_b: &str) -> (Result<Session>, Result<Session>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        let (sa, sb) = (
            Arc::new(LinkStats::default()),
            Arc::new(LinkStats::default()),
        );
        let (pa, pb) = (psk_a.to_string(), psk_b.to_string());
        let site = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            handshake(s, &pa, Role::Site, "site", sa).await
        });
        let s = TcpStream::connect(a).await.unwrap();
        let remote = handshake(s, &pb, Role::Remote, "remote", sb).await;
        (site.await.unwrap(), remote)
    }

    #[tokio::test]
    async fn session_exchanges_messages() {
        let (s, r) = pair("psk-123456", "psk-123456").await;
        let (mut s, mut r) = (s.unwrap(), r.unwrap());
        assert_eq!(s.peer_name, "remote");
        assert_eq!(s.media_key, r.media_key);
        r.tx.send(Msg::Delta {
            id: 5,
            value: Value::F(0.5),
            origin: 2,
            seq: 1,
        })
        .await
        .unwrap();
        assert_eq!(
            s.rx.recv().await.unwrap(),
            Msg::Delta {
                id: 5,
                value: Value::F(0.5),
                origin: 2,
                seq: 1
            }
        );
        s.tx.send(Msg::Mode { mode: 3 }).await.unwrap();
        assert_eq!(r.rx.recv().await.unwrap(), Msg::Mode { mode: 3 });
        // Closing one side ends the other.
        drop(s);
        assert!(tokio::time::timeout(Duration::from_secs(5), r.rx.recv())
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn wrong_psk_is_refused() {
        let (s, r) = pair("psk-aaaaaaa", "psk-bbbbbbb").await;
        assert!(s.is_err() || r.is_err());
    }

    #[test]
    fn coalescer_keeps_latest_and_limits_rate() {
        let mut c = Coalescer::default();
        let t = Instant::now();
        c.push(1, Value::F(0.1), 0, 1);
        c.push(1, Value::F(0.2), 0, 2);
        c.push(2, Value::I(1), 0, 3);
        let d = c.due(t);
        assert_eq!(d.len(), 2);
        assert_eq!(
            d[0],
            Msg::Delta {
                id: 1,
                value: Value::F(0.2),
                origin: 0,
                seq: 2
            }
        );
        c.push(1, Value::F(0.3), 0, 4);
        assert!(c.due(t + Duration::from_millis(10)).is_empty());
        assert_eq!(c.due(t + Duration::from_millis(40)).len(), 1);
    }
}
