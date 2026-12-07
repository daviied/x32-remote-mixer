//! Site side of the control link: listens for the remote role, sends the engine state, and
//! syncs changes in both directions.
//!
//! Conflict policy (site part): when the remote (re)connects, the engine state wins: the
//! site sends an authoritative snapshot. An authoritative snapshot from the remote (scene
//! recall on the real X32) is taken as is. Otherwise the last change wins.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use model::{Origin, Shared};
use proto::codec::Role;
use proto::link::handshake;
use proto::{Coalescer, LinkStats, MediaCtl, Msg};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, watch};
use x32osc::Value;

#[derive(Clone, Debug)]
pub struct SiteLinkConfig {
    pub bind: SocketAddr,
    pub psk: String,
    pub name: String,
}

/// Origin code on the wire.
pub fn origin_code(o: Origin) -> u8 {
    match o {
        Origin::Local => 0,
        Origin::Osc(_) => 1,
        Origin::Web => 2,
        Origin::Remote => 3,
        Origin::Scene => 4,
        Origin::Sq(_) => 5,
    }
}

/// Every parameter value.
pub fn snapshot(m: &Shared) -> Vec<(u32, Value)> {
    let m = m.lock().unwrap();
    (0..m.tree().params.len() as u32)
        .map(|id| (id, m.get(id).clone()))
        .collect()
}

/// Applies values from the remote. Unknown IDs are dropped.
fn apply(m: &Shared, values: impl IntoIterator<Item = (u32, Value)>) -> usize {
    let mut m = m.lock().unwrap();
    let n = m.tree().params.len() as u32;
    values
        .into_iter()
        .filter(|(id, _)| *id < n)
        .filter_map(|(id, v)| m.set(id, v, Origin::Remote))
        .count()
}

/// Runs until `shutdown` turns true. One remote at a time; a new connection replaces the old.
pub async fn run(
    cfg: SiteLinkConfig,
    mixer: Shared,
    stats: Arc<LinkStats>,
    ctl: Arc<MediaCtl>,
    mut shutdown: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let l = TcpListener::bind(cfg.bind)
        .await
        .map_err(|e| anyhow::anyhow!("link bind {}: {e}", cfg.bind))?;
    log::info!("link: listening on {}", cfg.bind);
    let mut current: Option<tokio::task::JoinHandle<()>> = None;
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            r = l.accept() => {
                let (s, peer) = match r {
                    Ok(x) => x,
                    Err(e) => {
                        log::warn!("link: accept: {e}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        continue;
                    }
                };
                let (psk, name, m, st, ctl) = (cfg.psk.clone(), cfg.name.clone(), mixer.clone(), stats.clone(), ctl.clone());
                if let Some(t) = current.take() {
                    log::info!("link: new connection from {peer} replaces the old one");
                    t.abort();
                }
                current = Some(tokio::spawn(async move {
                    match handshake(s, &psk, Role::Site, &name, st.clone()).await {
                        Ok(sess) => {
                            log::info!("link: remote \"{}\" connected from {peer}", sess.peer_name);
                            serve(sess, m, ctl).await;
                            log::info!("link: remote disconnected");
                        }
                        Err(e) => {
                            log::warn!("link: {peer}: {e:#}");
                            *st.last_error.lock().unwrap() = format!("{e:#}");
                        }
                    }
                    st.up.store(false, std::sync::atomic::Ordering::Relaxed);
                }));
            }
        }
    }
    if let Some(t) = current {
        t.abort();
    }
    Ok(())
}

async fn serve(mut s: proto::Session, mixer: Shared, ctl: Arc<MediaCtl>) {
    *ctl.key.lock().unwrap() = Some(s.media_key);
    serve_inner(&mut s, mixer, &ctl).await;
    *ctl.key.lock().unwrap() = None;
    ctl.solo.lock().unwrap().clear();
}

async fn serve_inner(s: &mut proto::Session, mixer: Shared, ctl: &MediaCtl) {
    let mut sent_mode = proto::MODE_UNKNOWN;
    // Subscribe before the snapshot so no change falls between them.
    let mut sub = mixer.lock().unwrap().subscribe();
    if s.tx
        .send(Msg::Snapshot {
            authoritative: true,
            values: snapshot(&mixer),
        })
        .await
        .is_err()
    {
        return;
    }
    let mut co = Coalescer::default();
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    loop {
        tokio::select! {
            m = s.rx.recv() => match m {
                None => break,
                Some(Msg::Delta { id, value, .. }) => {
                    apply(&mixer, [(id, value)]);
                }
                Some(Msg::Snapshot { authoritative: true, values }) => {
                    let n = apply(&mixer, values);
                    log::info!("link: remote state taken (scene recall on the X32): {n} changes");
                }
                Some(Msg::Scene { kind, slot }) => log::info!("link: remote scene event {kind} slot {slot}"),
                Some(Msg::SoloRequest { channels }) => *ctl.solo.lock().unwrap() = channels,
                Some(_) => {}
            },
            c = sub.recv() => match c {
                Ok(c) if c.origin != Origin::Remote => co.push(c.id, c.value, origin_code(c.origin), c.seq),
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    log::warn!("link: {n} changes lost locally; sending a full snapshot");
                    if s.tx.send(Msg::Snapshot { authoritative: true, values: snapshot(&mixer) }).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = tick.tick() => {
                let mode = ctl.mode.load(std::sync::atomic::Ordering::Relaxed);
                if mode != sent_mode && mode != proto::MODE_UNKNOWN {
                    sent_mode = mode;
                    if s.tx.send(Msg::Mode { mode }).await.is_err() {
                        return;
                    }
                }
                for m in co.due(Instant::now()) {
                    if s.tx.send(m).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}
