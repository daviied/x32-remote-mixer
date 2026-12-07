//! SQ MIDI server: set, get, increment, and changes from other origins.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine::sqserver::{run, SqServerConfig};
use engine::x32server::ClientList;
use model::{Mixer, Origin};
use sqproto::nrpn::param;
use sqproto::{encode_get, encode_set, Event, Parser};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const CH: u8 = 0;

async fn next_set(s: &mut TcpStream, p: &mut Parser, want: u16) -> u16 {
    let mut buf = [0u8; 512];
    loop {
        let n = tokio::time::timeout(Duration::from_secs(3), s.read(&mut buf))
            .await
            .expect("reply in time")
            .unwrap();
        assert!(n > 0, "closed");
        let mut got = None;
        p.feed(&buf[..n], |e| {
            if let Event::Set { param, value } = e {
                if param == want {
                    got = Some(value);
                }
            }
        });
        if let Some(v) = got {
            return v;
        }
    }
}

#[tokio::test]
async fn sq_midi_round_trip() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mixer = Arc::new(Mutex::new(Mixer::new()));
    let list = ClientList::default();
    let cfg = SqServerConfig {
        bind: format!("127.0.0.1:{port}").parse().unwrap(),
        midi_channel: CH,
    };
    let (m, l) = (mixer.clone(), list.clone());
    tokio::spawn(run(cfg, m, l, std::future::pending()));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut a = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut b = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (mut pa, mut pb) = (Parser::new(CH), Parser::new(CH));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(list.0.lock().unwrap().len(), 2);

    // A: channel 1 fader to 0 dB. The model follows, B gets it, A does not get an echo.
    let fader = param(0x40, 0);
    a.write_all(&encode_set(CH, fader, 15196)).await.unwrap();
    let v = next_set(&mut b, &mut pb, fader).await;
    assert!((v as i32 - 15196).abs() <= 6, "{v}");
    let f = mixer.lock().unwrap().at("/ch/01/mix/fader").as_f32();
    assert!((f - 0.75).abs() < 0.002, "{f}");

    // Web mutes channel 2: both clients get mute = 1.
    mixer
        .lock()
        .unwrap()
        .set_path("/ch/02/mix/on", x32osc::Value::I(0), Origin::Web);
    assert_eq!(next_set(&mut a, &mut pa, param(0, 1)).await, 1);
    assert_eq!(next_set(&mut b, &mut pb, param(0, 1)).await, 1);

    // Get: LR fader (default -inf -> 0).
    let lr = param(0x4F, 0);
    a.write_all(&encode_get(CH, lr)).await.unwrap();
    assert_eq!(next_set(&mut a, &mut pa, lr).await, 0);

    // Increment from -inf: A gets the new value.
    let s = 0xB0 | CH;
    a.write_all(&[s, 0x63, 0x4F, s, 0x62, 0x00, s, 0x60, 0x00])
        .await
        .unwrap();
    let v = next_set(&mut a, &mut pa, lr).await;
    assert!(v > 0 && v < 15196 - 70 * 118, "{v}");

    drop(a);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(list.0.lock().unwrap().len(), 1);
}
