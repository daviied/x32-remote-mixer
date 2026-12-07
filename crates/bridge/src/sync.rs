//! The sync loop: one task owns both state copies, the X32 socket and the link session.

use std::collections::{HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use model::{Mixer, Origin};
use proto::codec::Role;
use proto::link::handshake;
use proto::{Coalescer, LinkStats, MediaCtl, Msg, Session};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{mpsc, watch};
use x32osc::{Arg, Message, ParamId, Value};

use crate::Exclude;

/// X32 needs `/xremote` at least every 10 s.
const XREMOTE_EVERY: Duration = Duration::from_secs(9);
/// No reply for this long: the X32 is gone.
const X32_TIMEOUT: Duration = Duration::from_secs(15);
const PROBE_EVERY: Duration = Duration::from_secs(3);
/// A full read is done when no `/node` reply came for this long.
const READ_QUIET: Duration = Duration::from_millis(800);
const READ_MAX: Duration = Duration::from_secs(20);
/// Messages to the X32 per 10 ms tick (about 5000/s).
const SEND_PER_TICK: usize = 50;

#[derive(Clone, Debug)]
pub struct BridgeConfig {
    /// The real X32, for example 192.168.1.50:10023.
    pub x32: SocketAddr,
    /// Site control link, host:port (over the VPN or the LAN).
    pub site: String,
    pub psk: String,
    pub name: String,
    pub exclude: Exclude,
}

#[derive(Default, Debug)]
pub struct BridgeStats {
    pub link: Arc<LinkStats>,
    pub x32_up: AtomicBool,
    pub x32_rx: AtomicU64,
    pub x32_tx: AtomicU64,
    pub to_site: AtomicU64,
    pub from_site: AtomicU64,
    pub full_reads: AtomicU64,
    /// X32 name, model and firmware from /xinfo.
    pub x32_info: Mutex<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
    /// No full read running.
    Idle,
    /// After the X32 (re)appears: then the engine state is pushed to the X32.
    Connect,
    /// After a scene recall on the X32: then the X32 state goes to the engine.
    SceneRecall,
}

struct State {
    cfg: BridgeConfig,
    stats: Arc<BridgeStats>,
    mirror: Mixer,
    x32: Mixer,
    /// Param excluded (by ID).
    excluded: Vec<bool>,
    out: VecDeque<Message>,
    co: Coalescer,
    session: Option<Session>,
    site_synced: bool,
    x32_ready: bool,
    read: Read,
    /// Site changes during a scene-recall read: they win over the values read.
    site_dirty: HashSet<ParamId>,
    read_started: Instant,
    last_node: Instant,
    last_x32: Option<Instant>,
    ctl: Arc<MediaCtl>,
    /// X32 solo switches changed: tell the site which channels to send.
    solo_dirty: bool,
}

impl State {
    fn send_x32(&mut self, id: ParamId, v: &Value) {
        let def = self.x32.tree().def(id);
        self.out
            .push_back(Message::new(def.path.clone(), vec![def.kind.to_arg(v)]));
        self.x32.set(id, v.clone(), Origin::Remote);
    }

    /// Pushes every mirror value that differs on the X32 (engine wins).
    fn push_all_to_x32(&mut self) {
        let n = self.mirror.tree().params.len() as ParamId;
        let mut k = 0;
        for id in 0..n {
            if !self.excluded[id as usize] && self.mirror.get(id) != self.x32.get(id) {
                let v = self.mirror.get(id).clone();
                self.send_x32(id, &v);
                k += 1;
            }
        }
        log::info!("bridge: engine state pushed to the X32 ({k} values differ)");
    }

    /// Takes every X32 value that differs into the mirror and sends it to the site (X32 wins).
    fn take_all_from_x32(&mut self) {
        let n = self.mirror.tree().params.len() as ParamId;
        let mut k = 0;
        for id in 0..n {
            if self.site_dirty.contains(&id) {
                // Changed on the site during the read: the X32 copy may be stale.
                if self.mirror.get(id) != self.x32.get(id) {
                    let v = self.mirror.get(id).clone();
                    self.send_x32(id, &v);
                }
            } else if !self.excluded[id as usize] {
                let v = self.x32.get(id).clone();
                if let Some(c) = self.mirror.set(id, v, Origin::Osc(0)) {
                    self.co.push(c.id, c.value, 1, c.seq);
                    k += 1;
                }
            }
        }
        log::info!("bridge: X32 scene state sent to the engine ({k} values)");
    }

    fn start_read(&mut self, why: Read) {
        self.read = why;
        // During a recall read the X32 stays usable: site changes still go to it.
        self.x32_ready = why == Read::SceneRecall;
        self.site_dirty.clear();
        self.read_started = Instant::now();
        self.last_node = Instant::now();
        self.stats.full_reads.fetch_add(1, Ordering::Relaxed);
        let t = self.x32.tree();
        for n in &t.nodes {
            if !n.params.is_empty() && !n.params.iter().all(|&p| self.excluded[p as usize]) {
                self.out.push_back(Message::new(
                    "/node",
                    vec![Arg::Str(n.path.trim_start_matches('/').to_string())],
                ));
            }
        }
    }

    fn finish_read(&mut self) {
        let why = self.read;
        self.read = Read::Idle;
        self.x32_ready = true;
        log::info!("bridge: X32 state read ({:?})", why);
        match why {
            Read::Connect if self.site_synced => self.push_all_to_x32(),
            Read::SceneRecall => self.take_all_from_x32(),
            _ => {}
        }
    }

    fn on_x32(&mut self, m: Message) {
        self.stats.x32_rx.fetch_add(1, Ordering::Relaxed);
        let first = self.last_x32.is_none();
        self.last_x32 = Some(Instant::now());
        if first {
            log::info!("bridge: X32 at {} answers", self.cfg.x32);
            self.stats.x32_up.store(true, Ordering::Relaxed);
            self.start_read(Read::Connect);
        }
        match m.addr.as_str() {
            "/xinfo" => {
                let s: Vec<&str> = m.args.iter().filter_map(Arg::as_str).collect();
                *self.stats.x32_info.lock().unwrap() = s.join(" ");
            }
            "node" | "/node" => {
                self.last_node = Instant::now();
                if let Some(text) = m.args.first().and_then(Arg::as_str) {
                    // Excluded values are kept too: they are what the X32 has.
                    self.x32.apply_line(text.trim(), Origin::Osc(0));
                }
            }
            "/-show/prepos/current" => {
                if self.read == Read::Idle && self.x32_ready {
                    log::info!("bridge: scene recall on the X32; reading its state");
                    self.start_read(Read::SceneRecall);
                }
            }
            path => {
                let t = self.x32.tree();
                let Some(id) = t.param(path) else { return };
                let Some(v) = m.args.first().and_then(|a| t.def(id).kind.from_arg(a)) else {
                    return;
                };
                self.x32.set(id, v.clone(), Origin::Osc(0));
                if path.starts_with("/-stat/solosw/") {
                    self.solo_dirty = true;
                }
                if self.excluded[id as usize] || self.read != Read::Idle {
                    return;
                }
                // Echo suppression: only a value new to the mirror goes on.
                if let Some(c) = self.mirror.set(id, v, Origin::Osc(0)) {
                    self.co.push(c.id, c.value, 1, c.seq);
                }
            }
        }
    }

    fn on_site(&mut self, m: Msg) {
        self.stats.from_site.fetch_add(1, Ordering::Relaxed);
        let n = self.mirror.tree().params.len() as u32;
        match m {
            Msg::Snapshot { values, .. } => {
                // Remote (re)connect: the engine wins.
                for (id, v) in values {
                    if id < n {
                        self.mirror.set(id, v, Origin::Remote);
                    }
                }
                self.site_synced = true;
                self.co = Coalescer::default();
                if self.x32_ready {
                    self.push_all_to_x32();
                }
            }
            Msg::Delta { id, value, .. } if id < n => {
                if self.read == Read::SceneRecall {
                    self.site_dirty.insert(id);
                }
                if self.mirror.set(id, value.clone(), Origin::Remote).is_some()
                    && !self.excluded[id as usize]
                    && self.x32_ready
                    && self.x32.get(id) != &value
                {
                    self.send_x32(id, &value);
                }
            }
            Msg::Mode { mode } => {
                self.ctl.mode.store(mode, Ordering::Relaxed);
            }
            _ => {}
        }
    }

    /// Input channels (0-based) soloed on the X32: /-stat/solosw/01..32.
    fn soloed(&self) -> Vec<u8> {
        let t = self.x32.tree();
        (1..=32u8)
            .filter(|n| {
                t.param(&format!("/-stat/solosw/{n:02}"))
                    .is_some_and(|id| self.x32.get(id).as_i32() != 0)
            })
            .map(|n| n - 1)
            .collect()
    }
}

async fn connect(
    site: String,
    psk: String,
    name: String,
    stats: Arc<LinkStats>,
) -> anyhow::Result<Session> {
    let s = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&site))
        .await
        .map_err(|_| anyhow::anyhow!("connect {site}: timeout"))??;
    handshake(s, &psk, Role::Remote, &name, stats).await
}

/// Runs until `shutdown` turns true.
pub async fn run(
    cfg: BridgeConfig,
    stats: Arc<BridgeStats>,
    ctl: Arc<MediaCtl>,
    mut shutdown: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let sock = UdpSocket::bind(if cfg.x32.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .await?;
    sock.connect(cfg.x32).await?;
    let mirror = Mixer::new();
    let excluded = mirror
        .tree()
        .params
        .iter()
        .map(|p| cfg.exclude.matches(&p.path))
        .collect();
    let mut st = State {
        cfg: cfg.clone(),
        stats: stats.clone(),
        mirror,
        x32: Mixer::new(),
        excluded,
        out: VecDeque::new(),
        co: Coalescer::default(),
        session: None,
        site_synced: false,
        x32_ready: false,
        read: Read::Idle,
        site_dirty: HashSet::new(),
        read_started: Instant::now(),
        last_node: Instant::now(),
        last_x32: None,
        ctl,
        solo_dirty: false,
    };
    let (conn_tx, mut conn_rx) = mpsc::channel::<anyhow::Result<Session>>(1);
    let mut connecting = false;
    let mut next_connect = Instant::now();
    let mut backoff = Duration::from_secs(1);
    let mut last_xremote = Instant::now() - XREMOTE_EVERY;
    let mut last_probe = Instant::now() - PROBE_EVERY;
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    let mut buf = vec![0u8; 65_536];
    log::info!("bridge: X32 {} <-> site {}", cfg.x32, cfg.site);
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            r = sock.recv(&mut buf) => {
                if let Ok(n) = r {
                    if let Ok(m) = Message::decode(&buf[..n]) {
                        st.on_x32(m);
                    }
                }
            }
            m = async { st.session.as_mut().unwrap().rx.recv().await }, if st.session.is_some() => match m {
                Some(m) => st.on_site(m),
                None => {
                    log::info!("bridge: site link down");
                    st.session = None;
                    *st.ctl.key.lock().unwrap() = None;
                    st.site_synced = false;
                    next_connect = Instant::now() + backoff;
                }
            },
            r = conn_rx.recv() => {
                connecting = false;
                match r {
                    Some(Ok(s)) => {
                        log::info!("bridge: site link up ({})", s.peer_name);
                        *st.ctl.key.lock().unwrap() = Some(s.media_key);
                        st.session = Some(s);
                        st.solo_dirty = true;
                        backoff = Duration::from_secs(1);
                    }
                    Some(Err(e)) => {
                        log::warn!("bridge: site link: {e:#}");
                        *stats.link.last_error.lock().unwrap() = format!("{e:#}");
                        next_connect = Instant::now() + backoff;
                        backoff = (backoff * 2).min(Duration::from_secs(10));
                    }
                    None => {}
                }
            }
            _ = tick.tick() => {
                let now = Instant::now();
                // Site link: (re)connect.
                if st.session.is_none() && !connecting && now >= next_connect {
                    connecting = true;
                    let (tx, c) = (conn_tx.clone(), cfg.clone());
                    let ls = stats.link.clone();
                    tokio::spawn(async move {
                        let _ = tx.send(connect(c.site, c.psk, c.name, ls).await).await;
                    });
                }
                // X32 liveness, subscription and probes.
                if let Some(t) = st.last_x32 {
                    if now.duration_since(t) > X32_TIMEOUT {
                        log::warn!("bridge: X32 at {} does not answer", cfg.x32);
                        st.last_x32 = None;
                        st.x32_ready = false;
                        st.read = Read::Idle;
                        st.out.clear();
                        stats.x32_up.store(false, Ordering::Relaxed);
                    }
                }
                if now.duration_since(last_probe) >= PROBE_EVERY {
                    last_probe = now;
                    st.out.push_front(Message::query("/xinfo"));
                }
                if now.duration_since(last_xremote) >= XREMOTE_EVERY {
                    last_xremote = now;
                    st.out.push_front(Message::query("/xremote"));
                }
                if st.read != Read::Idle
                    && st.out.iter().all(|m| m.addr != "/node")
                    && (now.duration_since(st.last_node) > READ_QUIET || now.duration_since(st.read_started) > READ_MAX)
                {
                    st.finish_read();
                }
                for _ in 0..SEND_PER_TICK {
                    let Some(m) = st.out.pop_front() else { break };
                    if sock.send(&m.encode()).await.is_ok() {
                        stats.x32_tx.fetch_add(1, Ordering::Relaxed);
                    }
                }
                // Solo on the X32: the site sends those channels' real audio.
                if st.solo_dirty {
                    if let Some(s) = &st.session {
                        st.solo_dirty = false;
                        let channels = st.soloed();
                        *st.ctl.solo.lock().unwrap() = channels.clone();
                        let _ = s.tx.try_send(Msg::SoloRequest { channels });
                    }
                }
                // Changes to the site (coalesced, 30 Hz per parameter).
                if let Some(s) = &st.session {
                    if st.site_synced {
                        for m in st.co.due(now) {
                            stats.to_site.fetch_add(1, Ordering::Relaxed);
                            if s.tx.try_send(m).is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
