//! X32 OSC server (UDP 10023) for X32-Edit and Mixing Station.
//!
//! Discovery (`/xinfo`, `/info`, `/status`), get/set of every parameter, `/node`, `/xremote`
//! push, meter subscriptions (`/meters`, `/batchsubscribe`, `/formatsubscribe`, `/renew`,
//! `/unsubscribe`), scenes (`/load`, `/save`, `/delete`) and `/-action/clearsolo`.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket as StdUdp};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use model::scene::Library;
use model::{Origin, Shared};
use tokio::net::UdpSocket;
use tokio::sync::broadcast::error::RecvError;
use x32osc::osc::meter_blob;
use x32osc::{Arg, Message, ParamId, Value};

use crate::graph::MeterFrame;

/// Subscriptions and /xremote expire after this time unless renewed.
pub const EXPIRY: Duration = Duration::from_secs(10);
/// Meter and subscription period.
pub const TICK: Duration = Duration::from_millis(50);

#[derive(Clone, Debug)]
pub struct X32ServerConfig {
    pub bind: SocketAddr,
    pub name: String,
    pub model: String,
    pub firmware: String,
}

impl Default for X32ServerConfig {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:10023".parse().unwrap(),
            name: "x32rm".into(),
            model: "X32".into(),
            firmware: "4.06".into(),
        }
    }
}

/// Connected clients, for the status page.
#[derive(Clone, Debug, Default)]
pub struct ClientList(pub Arc<Mutex<Vec<String>>>);

enum SubKind {
    Meters(u8),
    Format(Vec<ParamId>),
}

struct Sub {
    reply: String,
    kind: SubKind,
    until: Instant,
    every: u32,
    count: u32,
}

struct Client {
    id: u32,
    xremote_until: Option<Instant>,
    subs: Vec<Sub>,
    last_seen: Instant,
}

/// Meter values for `/meters/N` from the latest engine frame. Unknown banks are zeros.
pub fn meter_bank(n: u8, f: &MeterFrame) -> Vec<f32> {
    // Gain reduction in dB to a linear gain factor.
    let gr = |db: f32| 10f32.powf(-db / 20.0);
    let ch = |i: usize| f.inputs.get(i).copied().unwrap_or(0.0);
    match n {
        // 32 ch, 8 aux, 8 fx returns, 16 bus, 6 mtx
        0 => {
            let mut v: Vec<f32> = (0..40).map(ch).collect();
            v.extend([0.0; 8]);
            v.extend(f.buses);
            v.extend(f.mtx);
            v
        }
        // 32 ch, 32 gate gain, 32 dyn gain (1.0 = no reduction)
        1 => {
            let mut v: Vec<f32> = (0..32).map(ch).collect();
            v.extend(f.gate_gr[..32].iter().map(|&d| gr(d)));
            v.extend(f.dyn_gr[..32].iter().map(|&d| gr(d)));
            v
        }
        // 16 bus, 6 mtx, L, R, mono, 16 bus dyn, 6 mtx dyn, LR dyn, mono dyn
        2 => {
            let mut v = f.buses.to_vec();
            v.extend(f.mtx);
            v.extend([f.main[0], f.main[1], f.mono]);
            v.extend(f.bus_gr.iter().map(|&d| gr(d)));
            v.extend([1.0; 6]);
            v.extend([gr(f.main_gr), 1.0]);
            v
        }
        // 6 aux sends, 8 aux returns, 8 fx returns
        3 => {
            let mut v = vec![0.0; 6];
            v.extend((32..40).map(ch));
            v.extend([0.0; 8]);
            v
        }
        4 => vec![0.0; 82],
        5 => vec![0.0; 27],
        6 => vec![0.0; 4],
        7 => vec![0.0; 16],
        8 => vec![0.0; 6],
        9 | 10 => vec![0.0; 32],
        11 => vec![0.0; 5],
        12 => vec![0.0; 4],
        13 | 16 => vec![0.0; 48],
        14 => vec![0.0; 80],
        _ => Vec::new(),
    }
}

/// Local address this host uses to reach `peer` (for /xinfo and /status).
fn local_ip_for(peer: SocketAddr) -> IpAddr {
    StdUdp::bind(if peer.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .and_then(|s| {
        s.connect(peer)?;
        s.local_addr()
    })
    .map(|a| a.ip())
    .unwrap_or(peer.ip())
}

fn meters_index(path: &str) -> Option<u8> {
    path.strip_prefix("/meters/")?.parse().ok()
}

/// Expands "/ch/**/mix/fader" for numbers `start..=end` (2 digits).
fn expand_pattern(t: &x32osc::Tree, pat: &str, start: i32, end: i32) -> Vec<ParamId> {
    if !pat.contains('*') {
        return t.param(pat).into_iter().collect();
    }
    (start..=end)
        .filter_map(|n| {
            let p = pat
                .replacen("**", &format!("{n:02}"), 1)
                .replacen('*', &n.to_string(), 1);
            t.param(&p)
        })
        .collect()
}

pub struct Server {
    cfg: X32ServerConfig,
    mixer: Shared,
    lib: Arc<Library>,
    meters: Arc<Mutex<MeterFrame>>,
    list: ClientList,
    clients: HashMap<SocketAddr, Client>,
    next_id: u32,
}

impl Server {
    pub fn new(
        cfg: X32ServerConfig,
        mixer: Shared,
        lib: Arc<Library>,
        meters: Arc<Mutex<MeterFrame>>,
        list: ClientList,
    ) -> Self {
        Self {
            cfg,
            mixer,
            lib,
            meters,
            list,
            clients: HashMap::new(),
            next_id: 1,
        }
    }

    fn client(&mut self, a: SocketAddr) -> &mut Client {
        let id = &mut self.next_id;
        let c = self.clients.entry(a).or_insert_with(|| {
            let c = Client {
                id: *id,
                xremote_until: None,
                subs: Vec::new(),
                last_seen: Instant::now(),
            };
            *id += 1;
            c
        });
        c.last_seen = Instant::now();
        c
    }

    /// Handles one request. Returns the replies to send to the sender.
    pub fn handle(&mut self, m: Message, from: SocketAddr) -> Vec<Message> {
        let now = Instant::now();
        let cid = self.client(from).id;
        let s = |x: &str| Arg::Str(x.into());
        let mut out = Vec::new();
        match m.addr.as_str() {
            "/xinfo" => {
                let ip = local_ip_for(from).to_string();
                out.push(Message::new(
                    "/xinfo",
                    vec![
                        s(&ip),
                        s(&self.cfg.name),
                        s(&self.cfg.model),
                        s(&self.cfg.firmware),
                    ],
                ));
            }
            "/info" => out.push(Message::new(
                "/info",
                vec![
                    s("V2.07"),
                    s("osc-server"),
                    s(&self.cfg.model),
                    s(&self.cfg.firmware),
                ],
            )),
            "/status" => {
                let ip = local_ip_for(from).to_string();
                out.push(Message::new(
                    "/status",
                    vec![s("active"), s(&ip), s(&self.cfg.name)],
                ));
            }
            "/xremote" => self.client(from).xremote_until = Some(now + EXPIRY),
            "/node" => {
                if let Some(p) = m.args.first().and_then(Arg::as_str) {
                    let path = if p.starts_with('/') {
                        p.to_string()
                    } else {
                        format!("/{p}")
                    };
                    let g = self.mixer.lock().unwrap();
                    let t = g.tree();
                    let text = if let Some(n) = t.node(&path) {
                        Some(g.node_text(n))
                    } else {
                        t.param(&path)
                            .map(|id| format!("{path} {}", t.def(id).kind.format(g.get(id))))
                    };
                    if let Some(text) = text {
                        out.push(Message::new("/node", vec![Arg::Str(text + "\n")]));
                    }
                }
            }
            "/meters" | "/batchsubscribe" | "/formatsubscribe" => self.subscribe(&m, from, now),
            "/renew" => {
                let name = m.args.first().and_then(Arg::as_str).map(str::to_string);
                let c = self.client(from);
                for sub in c.subs.iter_mut() {
                    if name.as_deref().is_none_or(|n| n == sub.reply) {
                        sub.until = now + EXPIRY;
                    }
                }
            }
            "/unsubscribe" => self.client(from).subs.clear(),
            "/load" | "/save" | "/delete" => out.push(self.scene_cmd(&m, cid)),
            "/-action/clearsolo" => {
                let mut g = self.mixer.lock().unwrap();
                for n in 1..=80 {
                    g.set_path(
                        &format!("/-stat/solosw/{n:02}"),
                        Value::I(0),
                        Origin::Osc(cid),
                    );
                }
                g.set_path("/-stat/solo", Value::I(0), Origin::Osc(cid));
            }
            path => {
                let mut g = self.mixer.lock().unwrap();
                let Some(id) = g.tree().param(path) else {
                    log::trace!("osc: unknown {path}");
                    return out;
                };
                let kind = g.tree().def(id).kind;
                match m.args.first() {
                    None => out.push(Message::new(path, vec![kind.to_arg(g.get(id))])),
                    Some(a) => {
                        if let Some(v) = kind.from_arg(a) {
                            g.set(id, v, Origin::Osc(cid));
                            if path.starts_with("/-stat/solosw/") {
                                let any = (1..=80)
                                    .any(|n| g.at(&format!("/-stat/solosw/{n:02}")).as_i32() != 0);
                                g.set_path("/-stat/solo", Value::I(any as i32), Origin::Osc(cid));
                            }
                        }
                    }
                }
            }
        }
        out
    }

    fn subscribe(&mut self, m: &Message, from: SocketAddr, now: Instant) {
        let a = &m.args;
        let int = |i: usize| a.get(i).and_then(Arg::as_i32).unwrap_or(0);
        let sub = match m.addr.as_str() {
            "/meters" => {
                let Some(p) = a.first().and_then(Arg::as_str) else {
                    return;
                };
                let Some(n) = meters_index(p) else { return };
                // Optional trailing time factor; ignore other arguments.
                Sub {
                    reply: p.into(),
                    kind: SubKind::Meters(n),
                    until: now + EXPIRY,
                    every: 1,
                    count: 0,
                }
            }
            "/batchsubscribe" => {
                let (Some(alias), Some(p)) = (
                    a.first().and_then(Arg::as_str),
                    a.get(1).and_then(Arg::as_str),
                ) else {
                    return;
                };
                let Some(n) = meters_index(p) else { return };
                let tf = int(4).max(1) as u32;
                Sub {
                    reply: alias.into(),
                    kind: SubKind::Meters(n),
                    until: now + EXPIRY,
                    every: tf,
                    count: 0,
                }
            }
            _ => {
                let (Some(alias), Some(p)) = (
                    a.first().and_then(Arg::as_str),
                    a.get(1).and_then(Arg::as_str),
                ) else {
                    return;
                };
                let ids = expand_pattern(self.mixer.lock().unwrap().tree(), p, int(2), int(3));
                if ids.is_empty() {
                    return;
                }
                let tf = int(4).max(1) as u32;
                Sub {
                    reply: alias.into(),
                    kind: SubKind::Format(ids),
                    until: now + EXPIRY,
                    every: tf,
                    count: 0,
                }
            }
        };
        let c = self.client(from);
        c.subs.retain(|s| s.reply != sub.reply);
        c.subs.push(sub);
    }

    fn scene_cmd(&mut self, m: &Message, cid: u32) -> Message {
        let what = m
            .args
            .first()
            .and_then(Arg::as_str)
            .unwrap_or("")
            .to_string();
        let n = m.args.get(1).and_then(Arg::as_i32).unwrap_or(-1);
        let ok = if what != "scene" || !(0..100).contains(&n) {
            false
        } else {
            let mut g = self.mixer.lock().unwrap();
            let r = match m.addr.as_str() {
                "/load" => self
                    .lib
                    .load(n as usize, &mut g, Origin::Osc(cid))
                    .map(|st| {
                        log::info!(
                            "scene {n:03} loaded: {} changed, {} bad tokens",
                            st.changed,
                            st.bad_tokens
                        );
                    }),
                "/save" => {
                    let name = m.args.get(2).and_then(Arg::as_str).unwrap_or("");
                    let note = m.args.get(3).and_then(Arg::as_str).unwrap_or("");
                    self.lib.save(n as usize, &mut g, name, note)
                }
                _ => self.lib.delete(n as usize, &mut g),
            };
            if let Err(e) = &r {
                log::warn!("{} scene {n}: {e:#}", m.addr);
            }
            r.is_ok()
        };
        Message::new(m.addr.clone(), vec![Arg::Str(what), Arg::Int(ok as i32)])
    }

    /// Periodic work: meters and subscriptions due now, expiry. Returns (destination, message).
    pub fn tick(&mut self, now: Instant) -> Vec<(SocketAddr, Message)> {
        let frame = *self.meters.lock().unwrap();
        let mut out = Vec::new();
        let g = self.mixer.lock().unwrap();
        for (addr, c) in self.clients.iter_mut() {
            c.subs.retain(|s| s.until > now);
            for s in c.subs.iter_mut() {
                s.count += 1;
                if s.count < s.every {
                    continue;
                }
                s.count = 0;
                let blob = match &s.kind {
                    SubKind::Meters(n) => meter_blob(&meter_bank(*n, &frame)),
                    SubKind::Format(ids) => {
                        let mut b = Vec::with_capacity(4 + ids.len() * 4);
                        // verify against X32-Edit: count of values, as in meter blobs.
                        b.extend_from_slice(&(ids.len() as i32).to_le_bytes());
                        for &id in ids {
                            let v = g.get(id);
                            if g.tree().def(id).kind.is_continuous() {
                                b.extend_from_slice(&v.as_f32().to_le_bytes());
                            } else {
                                b.extend_from_slice(&v.as_i32().to_le_bytes());
                            }
                        }
                        b
                    }
                };
                out.push((*addr, Message::new(s.reply.clone(), vec![Arg::Blob(blob)])));
            }
        }
        drop(g);
        // Forget clients that did nothing for a minute and have nothing active.
        self.clients.retain(|_, c| {
            c.xremote_until.is_some_and(|t| t > now)
                || !c.subs.is_empty()
                || now - c.last_seen < Duration::from_secs(60)
        });
        let mut l: Vec<String> = self
            .clients
            .iter()
            .filter(|(_, c)| c.xremote_until.is_some_and(|t| t > now))
            .map(|(a, _)| a.to_string())
            .collect();
        l.sort();
        *self.list.0.lock().unwrap() = l;
        out
    }

    /// Destinations for a change: all /xremote clients except the one it came from.
    pub fn push_targets(&self, origin: Origin, now: Instant) -> Vec<SocketAddr> {
        self.clients
            .iter()
            .filter(|(_, c)| {
                c.xremote_until.is_some_and(|t| t > now) && origin != Origin::Osc(c.id)
            })
            .map(|(a, _)| *a)
            .collect()
    }

    /// Runs the server until `shutdown` resolves.
    pub async fn run(
        mut self,
        shutdown: impl std::future::Future<Output = ()>,
    ) -> anyhow::Result<()> {
        let sock = UdpSocket::bind(self.cfg.bind)
            .await
            .map_err(|e| anyhow::anyhow!("X32 OSC bind {}: {e}", self.cfg.bind))?;
        sock.set_broadcast(true).ok();
        log::info!(
            "X32 OSC server on udp {} ({} \"{}\" fw {})",
            self.cfg.bind,
            self.cfg.model,
            self.cfg.name,
            self.cfg.firmware
        );
        let mut rx = self.mixer.lock().unwrap().subscribe();
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut buf = vec![0u8; 65_536];
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                _ = &mut shutdown => return Ok(()),
                r = sock.recv_from(&mut buf) => {
                    let (n, from) = match r {
                        Ok(x) => x,
                        Err(e) => { log::debug!("osc recv: {e}"); continue; }
                    };
                    match Message::decode(&buf[..n]) {
                        Ok(m) => for reply in self.handle(m, from) {
                            let _ = sock.send_to(&reply.encode(), from).await;
                        },
                        Err(e) => log::trace!("osc decode from {from}: {e}"),
                    }
                }
                c = rx.recv() => match c {
                    Ok(c) => {
                        let targets = self.push_targets(c.origin, Instant::now());
                        if targets.is_empty() { continue; }
                        let msg = {
                            let g = self.mixer.lock().unwrap();
                            let d = g.tree().def(c.id);
                            Message::new(d.path.clone(), vec![d.kind.to_arg(&c.value)]).encode()
                        };
                        for t in targets {
                            let _ = sock.send_to(&msg, t).await;
                        }
                    }
                    Err(RecvError::Lagged(n)) => log::warn!("osc push lagged by {n} changes"),
                    Err(RecvError::Closed) => return Ok(()),
                },
                _ = tick.tick() => {
                    for (to, m) in self.tick(Instant::now()) {
                        let _ = sock.send_to(&m.encode(), to).await;
                    }
                }
            }
        }
    }
}
