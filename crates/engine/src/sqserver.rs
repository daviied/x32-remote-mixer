//! SQ MIDI server (control mode "sq"): TCP 51325, NRPN messages of the published A&H
//! "SQ MIDI Protocol", mapped to the X32 model by `sqproto::Map`.
//!
//! - Set from a client: applied to the model (origin `Sq(id)`), sent to the other clients.
//! - Get: answered with a set message of the current value.
//! - Increment / decrement: one step (level 1 dB, pan 1/32, switch toggle).
//! - Changes from any other origin (web, remote X32, scenes) go to every client.
//!
//! The MixPad protocol (TCP 51326) and UDP meters are not here yet: they need captures.

use std::net::SocketAddr;
use std::sync::Arc;

use model::{Origin, Shared};
use sqproto::{encode_set, Event, Map, Parser};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast::error::RecvError;

use crate::x32server::ClientList;

#[derive(Clone, Debug)]
pub struct SqServerConfig {
    pub bind: SocketAddr,
    /// MIDI channel, 0-based (SQ default: channel 1 = 0).
    pub midi_channel: u8,
}

/// Runs until `shutdown` completes.
pub async fn run(
    cfg: SqServerConfig,
    mixer: Shared,
    list: ClientList,
    shutdown: impl std::future::Future<Output = ()>,
) -> anyhow::Result<()> {
    let lis = TcpListener::bind(cfg.bind)
        .await
        .map_err(|e| anyhow::anyhow!("SQ MIDI bind {}: {e}", cfg.bind))?;
    log::info!(
        "SQ MIDI server on tcp {} (MIDI channel {})",
        cfg.bind,
        cfg.midi_channel + 1
    );
    let map = Arc::new(Map::new());
    let mut next = 1u32;
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => return Ok(()),
            r = lis.accept() => {
                let (sock, peer) = match r {
                    Ok(x) => x,
                    Err(e) => {
                        log::warn!("SQ MIDI accept: {e}");
                        continue;
                    }
                };
                let id = next;
                next += 1;
                log::info!("SQ MIDI client {id} from {peer}");
                let name = format!("SQ MIDI {peer}");
                list.0.lock().unwrap().push(name.clone());
                let (m, map, list, ch) = (mixer.clone(), map.clone(), list.clone(), cfg.midi_channel);
                tokio::spawn(async move {
                    if let Err(e) = client(sock, id, ch, m, &map).await {
                        log::info!("SQ MIDI client {id}: {e}");
                    }
                    list.0.lock().unwrap().retain(|n| n != &name);
                    log::info!("SQ MIDI client {id} gone");
                });
            }
        }
    }
}

async fn client(
    mut sock: TcpStream,
    id: u32,
    ch: u8,
    mixer: Shared,
    map: &Map,
) -> anyhow::Result<()> {
    sock.set_nodelay(true).ok();
    let mut changes = mixer.lock().unwrap().subscribe();
    let mut parser = Parser::new(ch);
    let mut buf = [0u8; 2048];
    let mut out: Vec<u8> = Vec::with_capacity(4096);
    loop {
        tokio::select! {
            r = sock.read(&mut buf) => {
                let n = r?;
                if n == 0 {
                    return Ok(());
                }
                let mut evs = Vec::new();
                parser.feed(&buf[..n], |e| evs.push(e));
                {
                    let mut m = mixer.lock().unwrap();
                    for e in evs {
                        handle(e, id, ch, &mut m, map, &mut out);
                    }
                }
            }
            c = changes.recv() => {
                match c {
                    Ok(c) => {
                        if c.origin == Origin::Sq(id) {
                            continue;
                        }
                        if let Some(e) = map.by_id(c.id) {
                            out.extend(encode_set(ch, e.param, map.to_sq(e, &c.value)));
                        }
                    }
                    // Too far behind: the client polls with get messages anyway.
                    Err(RecvError::Lagged(n)) => log::warn!("SQ MIDI client {id}: {n} changes dropped"),
                    Err(RecvError::Closed) => return Ok(()),
                }
            }
        }
        if !out.is_empty() {
            sock.write_all(&out).await?;
            out.clear();
        }
    }
}

fn handle(e: Event, id: u32, ch: u8, m: &mut model::Mixer, map: &Map, out: &mut Vec<u8>) {
    match e {
        Event::Set { param, value } => {
            if let Some(en) = map.by_param(param) {
                m.set(en.id, map.to_x32(en, value), Origin::Sq(id));
            }
        }
        Event::Get { param } => {
            if let Some(en) = map.by_param(param) {
                out.extend(encode_set(ch, param, map.to_sq(en, m.get(en.id))));
            }
        }
        Event::Inc { param } | Event::Dec { param } => {
            if let Some(en) = map.by_param(param) {
                let up = matches!(e, Event::Inc { .. });
                let v = map.step(en, m.get(en.id), up);
                m.set(en.id, v, Origin::Sq(id));
                // The client needs the new value too.
                out.extend(encode_set(ch, param, map.to_sq(en, m.get(en.id))));
            }
        }
    }
}
