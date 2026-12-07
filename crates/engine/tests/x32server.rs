//! X32 OSC server behaviour, request by request and over real UDP.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine::graph::MeterFrame;
use engine::x32server::{ClientList, Server, X32ServerConfig};
use model::scene::Library;
use model::{Mixer, Origin, Shared};
use x32osc::osc::parse_meter_blob;
use x32osc::{Arg, Message, Value};

fn setup() -> (Server, Shared, tempfile::TempDir) {
    let d = tempfile::tempdir().unwrap();
    let mixer = Mixer::new().shared();
    let lib = Arc::new(Library::new(d.path()).unwrap());
    let mut f = MeterFrame::default();
    f.inputs[0] = 0.5;
    f.buses[3] = 0.25;
    let s = Server::new(
        X32ServerConfig::default(),
        mixer.clone(),
        lib,
        Arc::new(Mutex::new(f)),
        ClientList::default(),
    );
    (s, mixer, d)
}

fn a(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

fn q(addr: &str, args: Vec<Arg>) -> Message {
    Message::new(addr, args)
}

#[test]
fn discovery_replies() {
    let (mut s, _, _d) = setup();
    let r = s.handle(Message::query("/xinfo"), a(5000));
    assert_eq!(r[0].addr, "/xinfo");
    assert_eq!(r[0].args[1], Arg::Str("x32rm".into()));
    assert_eq!(r[0].args[2], Arg::Str("X32".into()));
    assert_eq!(r[0].args[3], Arg::Str("4.06".into()));
    let r = s.handle(Message::query("/info"), a(5000));
    assert_eq!(r[0].args.len(), 4);
    let r = s.handle(Message::query("/status"), a(5000));
    assert_eq!(r[0].args[0], Arg::Str("active".into()));
}

#[test]
fn set_get_and_push_to_other_clients_only() {
    let (mut s, m, _d) = setup();
    s.handle(Message::query("/xremote"), a(1));
    s.handle(Message::query("/xremote"), a(2));
    let mut rx = m.lock().unwrap().subscribe();
    let r = s.handle(q("/ch/01/mix/fader", vec![Arg::Float(0.75)]), a(1));
    assert!(r.is_empty(), "a set has no reply");
    let c = rx.try_recv().unwrap();
    let targets = s.push_targets(c.origin, Instant::now());
    assert_eq!(targets, vec![a(2)]);
    // Get returns the quantized value with the right type.
    let r = s.handle(Message::query("/ch/01/mix/fader"), a(2));
    match r[0].args[0] {
        Arg::Float(f) => assert!((f - 0.75).abs() < 0.001),
        _ => panic!("float expected"),
    }
    let r = s.handle(Message::query("/ch/01/mix/on"), a(2));
    assert_eq!(r[0].args[0], Arg::Int(1));
    // Strings
    s.handle(q("/ch/01/config/name", vec![Arg::Str("Kick".into())]), a(2));
    let r = s.handle(Message::query("/ch/01/config/name"), a(1));
    assert_eq!(r[0].args[0], Arg::Str("Kick".into()));
    // Unknown address: no reply.
    assert!(s
        .handle(Message::query("/ch/99/mix/fader"), a(1))
        .is_empty());
}

#[test]
fn node_requests() {
    let (mut s, _, _d) = setup();
    let r = s.handle(q("/node", vec![Arg::Str("ch/01/mix".into())]), a(1));
    assert_eq!(
        r[0].args[0],
        Arg::Str("/ch/01/mix ON -oo ON +0 OFF -oo\n".into())
    );
    let r = s.handle(q("/node", vec![Arg::Str("/ch/01/mix/pan".into())]), a(1));
    assert_eq!(r[0].args[0], Arg::Str("/ch/01/mix/pan +0\n".into()));
    assert!(s
        .handle(q("/node", vec![Arg::Str("nothing".into())]), a(1))
        .is_empty());
}

#[test]
fn meters_and_subscriptions() {
    let (mut s, _, _d) = setup();
    s.handle(q("/meters", vec![Arg::Str("/meters/1".into())]), a(1));
    s.handle(
        q(
            "/batchsubscribe",
            vec![
                Arg::Str("m2".into()),
                Arg::Str("/meters/2".into()),
                Arg::Int(0),
                Arg::Int(0),
                Arg::Int(2),
            ],
        ),
        a(1),
    );
    s.handle(
        q(
            "/formatsubscribe",
            vec![
                Arg::Str("fdr".into()),
                Arg::Str("/ch/**/mix/fader".into()),
                Arg::Int(1),
                Arg::Int(4),
                Arg::Int(1),
            ],
        ),
        a(1),
    );
    let now = Instant::now();
    let out = s.tick(now);
    let m1 = out.iter().find(|(_, m)| m.addr == "/meters/1").unwrap();
    let Arg::Blob(b) = &m1.1.args[0] else {
        panic!()
    };
    let v = parse_meter_blob(b).unwrap();
    assert_eq!(v.len(), 96);
    assert_eq!(v[0], 0.5);
    // batchsubscribe with time factor 2: not on the first tick, on the second.
    assert!(!out.iter().any(|(_, m)| m.addr == "m2"));
    let out = s.tick(now);
    let m2 = out.iter().find(|(_, m)| m.addr == "m2").unwrap();
    let Arg::Blob(b) = &m2.1.args[0] else {
        panic!()
    };
    let v = parse_meter_blob(b).unwrap();
    assert_eq!(v.len(), 49);
    assert_eq!(v[3], 0.25);
    let f = out.iter().find(|(_, m)| m.addr == "fdr").unwrap();
    let Arg::Blob(b) = &f.1.args[0] else { panic!() };
    assert_eq!(parse_meter_blob(b).unwrap().len(), 4);
    // Expiry after 10 s without /renew.
    assert!(s.tick(now + Duration::from_secs(11)).is_empty());
}

#[test]
fn renew_extends() {
    let (mut s, _, _d) = setup();
    s.handle(q("/meters", vec![Arg::Str("/meters/0".into())]), a(1));
    let later = Instant::now() + Duration::from_secs(8);
    // /renew is handled "now"; the subscription then lasts 10 s from now, so it is alive at +8 s.
    s.handle(q("/renew", vec![Arg::Str("/meters/0".into())]), a(1));
    assert_eq!(s.tick(later).len(), 1);
    s.handle(Message::query("/unsubscribe"), a(1));
    assert!(s.tick(later).is_empty());
}

#[test]
fn scenes_save_load() {
    let (mut s, m, _d) = setup();
    m.lock()
        .unwrap()
        .set_path("/ch/02/mix/on", Value::I(0), Origin::Web);
    let r = s.handle(
        q(
            "/save",
            vec![
                Arg::Str("scene".into()),
                Arg::Int(3),
                Arg::Str("Service".into()),
                Arg::Str("".into()),
            ],
        ),
        a(1),
    );
    assert_eq!(r[0].args, vec![Arg::Str("scene".into()), Arg::Int(1)]);
    let r = s.handle(Message::query("/-show/showfile/scene/003/name"), a(1));
    assert_eq!(r[0].args[0], Arg::Str("Service".into()));
    m.lock()
        .unwrap()
        .set_path("/ch/02/mix/on", Value::I(1), Origin::Web);
    let r = s.handle(
        q("/load", vec![Arg::Str("scene".into()), Arg::Int(3)]),
        a(1),
    );
    assert_eq!(r[0].args[1], Arg::Int(1));
    assert_eq!(m.lock().unwrap().at("/ch/02/mix/on"), &Value::I(0));
    let r = s.handle(
        q("/load", vec![Arg::Str("scene".into()), Arg::Int(9)]),
        a(1),
    );
    assert_eq!(r[0].args[1], Arg::Int(0), "empty slot fails");
}

#[test]
fn solo_switch_sets_any_solo_and_clearsolo() {
    let (mut s, m, _d) = setup();
    s.handle(q("/-stat/solosw/05", vec![Arg::Int(1)]), a(1));
    assert_eq!(m.lock().unwrap().at("/-stat/solo"), &Value::I(1));
    s.handle(q("/-action/clearsolo", vec![Arg::Int(1)]), a(1));
    assert_eq!(m.lock().unwrap().at("/-stat/solosw/05"), &Value::I(0));
    assert_eq!(m.lock().unwrap().at("/-stat/solo"), &Value::I(0));
}

#[tokio::test]
async fn live_udp_roundtrip_and_push() {
    let d = tempfile::tempdir().unwrap();
    let mixer = Mixer::new().shared();
    let port = std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let cfg = X32ServerConfig {
        bind: a(port),
        ..Default::default()
    };
    let srv = Server::new(
        cfg,
        mixer.clone(),
        Arc::new(Library::new(d.path()).unwrap()),
        Arc::new(Mutex::new(MeterFrame::default())),
        ClientList::default(),
    );
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let h = tokio::spawn(srv.run(async move {
        let _ = rx.await;
    }));
    tokio::time::sleep(Duration::from_millis(50)).await;

    let c1 = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let c2 = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut buf = [0u8; 2048];
    c1.send_to(&Message::query("/xinfo").encode(), a(port))
        .await
        .unwrap();
    let (n, _) = tokio::time::timeout(Duration::from_secs(2), c1.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(Message::decode(&buf[..n]).unwrap().addr, "/xinfo");

    c2.send_to(&Message::query("/xremote").encode(), a(port))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    c1.send_to(&q("/ch/07/mix/on", vec![Arg::Int(0)]).encode(), a(port))
        .await
        .unwrap();
    let (n, _) = tokio::time::timeout(Duration::from_secs(2), c2.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        Message::decode(&buf[..n]).unwrap(),
        q("/ch/07/mix/on", vec![Arg::Int(0)])
    );

    // A change from elsewhere (web UI) reaches the /xremote client too.
    mixer
        .lock()
        .unwrap()
        .set_path("/ch/08/mix/fader", Value::F(1.0), Origin::Web);
    let (n, _) = tokio::time::timeout(Duration::from_secs(2), c2.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(Message::decode(&buf[..n]).unwrap().addr, "/ch/08/mix/fader");
    tx.send(()).unwrap();
    h.await.unwrap().unwrap();
}
