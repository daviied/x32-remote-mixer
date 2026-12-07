//! End to end: fake X32 (engine's X32 server) <-> bridge <-> site link <-> site mixer.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bridge::{BridgeConfig, BridgeStats, Exclude};
use engine::graph::MeterFrame;
use engine::link::SiteLinkConfig;
use engine::x32server::{ClientList, Server, X32ServerConfig};
use model::scene::Library;
use model::{Mixer, Origin, Shared};
use proto::{LinkStats, MediaCtl};
use x32osc::Value;

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn get(m: &Shared, path: &str) -> Value {
    let g = m.lock().unwrap();
    let id = g.tree().param(path).unwrap();
    g.get(id).clone()
}

/// Fader values are quantized (X32 steps), so compare with a tolerance.
fn near(m: &Shared, path: &str, v: f32) -> bool {
    (get(m, path).as_f32() - v).abs() < 0.002
}

fn set(m: &Shared, path: &str, v: Value, o: Origin) {
    m.lock().unwrap().set_path(path, v, o);
}

async fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(10), "timeout: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_both_ways_with_policy_and_excludes() {
    let d = tempfile::tempdir().unwrap();
    let x32 = Mixer::new().shared();
    let site = Mixer::new().shared();
    // Different states before connect: the engine must win.
    set(&site, "/ch/01/mix/fader", Value::F(0.3), Origin::Local);
    set(&x32, "/ch/01/mix/fader", Value::F(0.9), Origin::Local);
    // Excluded on both sides: must stay apart.
    set(&site, "/ch/01/config/source", Value::I(1), Origin::Local);
    set(&x32, "/ch/01/config/source", Value::I(5), Origin::Local);

    let (site_ctl, remote_ctl) = (Arc::new(MediaCtl::default()), Arc::new(MediaCtl::default()));
    let osc_port = free_port();
    let x32_addr: SocketAddr = ([127, 0, 0, 1], osc_port).into();
    let srv = Server::new(
        X32ServerConfig {
            bind: x32_addr,
            ..Default::default()
        },
        x32.clone(),
        Arc::new(Library::new(d.path()).unwrap()),
        Arc::new(Mutex::new(MeterFrame::default())),
        ClientList::default(),
    );
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut srx = stop_rx.clone();
    tokio::spawn(srv.run(async move {
        let _ = srx.changed().await;
    }));

    let link_addr: SocketAddr = ([127, 0, 0, 1], free_port()).into();
    let psk = "test-psk-0123456789".to_string();
    tokio::spawn(engine::link::run(
        SiteLinkConfig {
            bind: link_addr,
            psk: psk.clone(),
            name: "site".into(),
        },
        site.clone(),
        Arc::new(LinkStats::default()),
        site_ctl.clone(),
        stop_rx.clone(),
    ));
    tokio::time::sleep(Duration::from_millis(50)).await;

    let stats = Arc::new(BridgeStats::default());
    tokio::spawn(bridge::run(
        BridgeConfig {
            x32: x32_addr,
            site: link_addr.to_string(),
            psk,
            name: "remote".into(),
            exclude: Exclude::default_list(),
        },
        stats.clone(),
        remote_ctl.clone(),
        stop_rx.clone(),
    ));

    // Connect: engine wins, excludes untouched.
    wait("engine state on the X32", || {
        near(&x32, "/ch/01/mix/fader", 0.3)
    })
    .await;
    assert!(near(&site, "/ch/01/mix/fader", 0.3));
    assert_eq!(get(&x32, "/ch/01/config/source"), Value::I(5));
    assert_eq!(get(&site, "/ch/01/config/source"), Value::I(1));
    assert!(stats.x32_up.load(std::sync::atomic::Ordering::Relaxed));

    // X32 -> site.
    set(&x32, "/ch/02/mix/fader", Value::F(0.6), Origin::Local);
    wait("X32 change on the site", || {
        near(&site, "/ch/02/mix/fader", 0.6)
    })
    .await;
    // Site -> X32.
    set(&site, "/ch/03/mix/on", Value::I(0), Origin::Web);
    wait("site change on the X32", || {
        get(&x32, "/ch/03/mix/on") == Value::I(0)
    })
    .await;
    // Excluded change does not cross.
    set(&x32, "/ch/02/config/source", Value::I(9), Origin::Local);
    set(&x32, "/ch/04/mix/fader", Value::F(0.2), Origin::Local);
    wait("later change crosses", || {
        near(&site, "/ch/04/mix/fader", 0.2)
    })
    .await;
    assert_ne!(get(&site, "/ch/02/config/source"), Value::I(9));

    // Scene recall on the X32: the bridge reads it again and the site follows.
    let reads = stats.full_reads.load(std::sync::atomic::Ordering::Relaxed);
    set(&x32, "/ch/05/mix/fader", Value::F(0.1), Origin::Scene);
    set(&x32, "/-show/prepos/current", Value::I(3), Origin::Scene);
    wait("re-read after recall", || {
        stats.full_reads.load(std::sync::atomic::Ordering::Relaxed) > reads
    })
    .await;
    wait("recalled state on the site", || {
        near(&site, "/ch/05/mix/fader", 0.1)
    })
    .await;
    assert_ne!(get(&site, "/-show/prepos/current"), Value::I(3));

    // Media control: same key on both sides, solo on the X32 reaches the site, mode reaches
    // the remote.
    let k = *site_ctl.key.lock().unwrap();
    assert!(k.is_some());
    assert_eq!(k, *remote_ctl.key.lock().unwrap());
    set(&x32, "/-stat/solosw/05", Value::I(1), Origin::Local);
    wait("solo request at the site", || {
        *site_ctl.solo.lock().unwrap() == vec![4u8]
    })
    .await;
    site_ctl.mode.store(2, std::sync::atomic::Ordering::Relaxed);
    wait("mode at the remote", || {
        remote_ctl.mode.load(std::sync::atomic::Ordering::Relaxed) == 2
    })
    .await;

    // Echo check: things stay quiet (no loop) after a burst.
    for i in 0..50 {
        set(
            &site,
            "/ch/06/mix/fader",
            Value::F(i as f32 / 100.0),
            Origin::Web,
        );
    }
    wait("burst end value on the X32", || {
        near(&x32, "/ch/06/mix/fader", 0.49)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(near(&site, "/ch/06/mix/fader", 0.49));
    let _ = stop_tx.send(true);
}

/// The site restarts (link down, then up on the same address): the bridge reconnects and
/// the engine state wins again, also for changes made while the link was down.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnects_after_site_restart() {
    let d = tempfile::tempdir().unwrap();
    let x32 = Mixer::new().shared();
    let site = Mixer::new().shared();
    let osc_port = free_port();
    let x32_addr: SocketAddr = ([127, 0, 0, 1], osc_port).into();
    let srv = Server::new(
        X32ServerConfig {
            bind: x32_addr,
            ..Default::default()
        },
        x32.clone(),
        Arc::new(Library::new(d.path()).unwrap()),
        Arc::new(Mutex::new(MeterFrame::default())),
        ClientList::default(),
    );
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut srx = stop_rx.clone();
    tokio::spawn(srv.run(async move {
        let _ = srx.changed().await;
    }));
    let link_addr: SocketAddr = ([127, 0, 0, 1], free_port()).into();
    let psk = "test-psk-0123456789".to_string();
    let start_site = |stop: tokio::sync::watch::Receiver<bool>| {
        tokio::spawn(engine::link::run(
            SiteLinkConfig {
                bind: link_addr,
                psk: psk.clone(),
                name: "site".into(),
            },
            site.clone(),
            Arc::new(LinkStats::default()),
            Arc::new(MediaCtl::default()),
            stop,
        ))
    };
    let (site_stop, site_rx) = tokio::sync::watch::channel(false);
    let first = start_site(site_rx);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let stats = Arc::new(BridgeStats::default());
    tokio::spawn(bridge::run(
        BridgeConfig {
            x32: x32_addr,
            site: link_addr.to_string(),
            psk: psk.clone(),
            name: "remote".into(),
            exclude: Exclude::default_list(),
        },
        stats.clone(),
        Arc::new(MediaCtl::default()),
        stop_rx.clone(),
    ));
    set(&site, "/ch/04/mix/fader", Value::F(0.2), Origin::Web);
    wait("first sync", || near(&x32, "/ch/04/mix/fader", 0.2)).await;

    // Site goes down. A change on the site while it is down.
    site_stop.send(true).unwrap();
    let _ = first.await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    set(&site, "/ch/05/mix/fader", Value::F(0.4), Origin::Web);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!near(&x32, "/ch/05/mix/fader", 0.4));

    // Site comes back on the same address.
    let (_site_stop2, site_rx2) = tokio::sync::watch::channel(false);
    start_site(site_rx2);
    let t = Instant::now();
    while !near(&x32, "/ch/05/mix/fader", 0.4) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "no resync after reconnect"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Both ways again.
    set(&x32, "/ch/06/mix/fader", Value::F(0.55), Origin::Local);
    wait("X32 change after reconnect", || {
        near(&site, "/ch/06/mix/fader", 0.55)
    })
    .await;
    stop_tx.send(true).unwrap();
}
