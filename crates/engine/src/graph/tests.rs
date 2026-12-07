use super::*;
use dsp::dynamics::GateMode;
use dsp::eq::EqType;

const B: usize = 64;

fn run(g: &mut Graph, inputs: &[f32], blocks: usize) -> Vec<f32> {
    let n_in = g.profile().inputs();
    let n_out = g.profile().outputs();
    let mut out = vec![0.0; n_out * B];
    for _ in 0..blocks {
        g.process(
            AudioBuf::new(inputs, n_in, B),
            AudioBufMut::new(&mut out, n_out, B),
        );
    }
    out
}

fn dc(profile: IoProfile, ch: usize, v: f32) -> Vec<f32> {
    let mut x = vec![0.0; profile.inputs() * B];
    x[ch * B..(ch + 1) * B].fill(v);
    x
}

fn out_ch(out: &[f32], o: usize) -> f32 {
    out[o * B + B - 1]
}

fn push(c: &mut Control, p: Param) {
    c.params.push(p).unwrap();
}

const C3DB: f32 = std::f32::consts::FRAC_1_SQRT_2;

#[test]
fn center_pan_to_main() {
    let p = IoProfile::In40Out16;
    let (mut g, _c) = Graph::new(p, 48_000, B);
    let out = run(&mut g, &dc(p, 0, 1.0), 2);
    assert!((out_ch(&out, 0) - C3DB).abs() < 1e-6);
    assert!((out_ch(&out, 1) - C3DB).abs() < 1e-6);
}

#[test]
fn mute_ramps_to_silence() {
    let p = IoProfile::In32Out8;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    push(
        &mut c,
        Param::Mute {
            strip: Strip::Input(0),
            on: true,
        },
    );
    let out = run(&mut g, &dc(p, 0, 1.0), 1);
    assert!(out[0] > 0.6);
    let out = run(&mut g, &dc(p, 0, 1.0), 10);
    assert_eq!(out_ch(&out, 0), 0.0);
}

#[test]
fn send_reaches_bus_output() {
    let p = IoProfile::In40Out16;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    push(
        &mut c,
        Param::Send {
            ch: 3,
            bus: 0,
            gain: 0.5,
            tap: Tap::Post,
        },
    );
    let out = run(&mut g, &dc(p, 3, 1.0), 10);
    // Default routing: output 4 (index 3) = bus 1.
    assert!((out_ch(&out, 3) - 0.5).abs() < 1e-6);
}

#[test]
fn bus_to_main_and_matrix() {
    let p = IoProfile::In40Out16;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    push(
        &mut c,
        Param::LrOn {
            strip: Strip::Input(0),
            on: false,
        },
    );
    push(
        &mut c,
        Param::Send {
            ch: 0,
            bus: 2,
            gain: 1.0,
            tap: Tap::Post,
        },
    );
    push(
        &mut c,
        Param::LrOn {
            strip: Strip::Bus(2),
            on: true,
        },
    );
    push(
        &mut c,
        Param::Fader {
            strip: Strip::Bus(2),
            gain: 0.5,
        },
    );
    push(
        &mut c,
        Param::MtxSend {
            src: Strip::Bus(2),
            mtx: 1,
            l: 1.0,
            r: 0.0,
            tap: Tap::Pre,
        },
    );
    push(
        &mut c,
        Param::Route {
            out: 4,
            src: Source::Mtx(2),
        },
    );
    let out = run(&mut g, &dc(p, 0, 1.0), 10);
    assert!((out_ch(&out, 0) - 0.5 * C3DB).abs() < 1e-5);
    // Pre-fader matrix send ignores the bus fader.
    assert!((out_ch(&out, 4) - 1.0).abs() < 1e-5);
}

#[test]
fn main_fader_and_balance() {
    let p = IoProfile::In32Out2;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    push(
        &mut c,
        Param::Fader {
            strip: Strip::MainSt,
            gain: 0.5,
        },
    );
    push(
        &mut c,
        Param::Pan {
            strip: Strip::MainSt,
            pan: 1.0,
        },
    );
    let out = run(&mut g, &dc(p, 0, 1.0), 10);
    assert!(out_ch(&out, 0).abs() < 1e-6);
    assert!((out_ch(&out, 1) - 0.5 * C3DB).abs() < 1e-5);
}

#[test]
fn solo_output_follows_main_then_pfl() {
    let p = IoProfile::In32Out2;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    let mut x = dc(p, 0, 1.0);
    x[B..2 * B].fill(0.25);
    push(
        &mut c,
        Param::Fader {
            strip: Strip::Input(1),
            gain: 0.0,
        },
    );
    let out = run(&mut g, &x, 10);
    assert!((out_ch(&out, 2) - out_ch(&out, 0)).abs() < 1e-6);
    push(
        &mut c,
        Param::Solo {
            strip: Strip::Input(1),
            on: true,
            afl: false,
        },
    );
    let out = run(&mut g, &x, 1);
    assert!((out_ch(&out, 2) - 0.25).abs() < 1e-6);
    assert!((out_ch(&out, 3) - 0.25).abs() < 1e-6);
}

#[test]
fn monitor_source_off_and_bus_pair() {
    let p = IoProfile::In32Out2;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    push(
        &mut c,
        Param::Monitor {
            gain: 1.0,
            source: MonSource::Off,
        },
    );
    let out = run(&mut g, &dc(p, 0, 1.0), 4);
    assert_eq!(out_ch(&out, 2), 0.0);
    push(
        &mut c,
        Param::Send {
            ch: 0,
            bus: 5,
            gain: 1.0,
            tap: Tap::Post,
        },
    );
    push(
        &mut c,
        Param::Monitor {
            gain: 1.0,
            source: MonSource::Bus(4),
        },
    );
    let out = run(&mut g, &dc(p, 0, 1.0), 10);
    assert_eq!(out_ch(&out, 2), 0.0);
    assert!((out_ch(&out, 3) - 1.0).abs() < 1e-6);
}

#[test]
fn route_input_direct() {
    let p = IoProfile::In32Out8;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    push(
        &mut c,
        Param::Route {
            out: 5,
            src: Source::Input(7),
        },
    );
    let out = run(&mut g, &dc(p, 6, 0.3), 1);
    assert_eq!(out_ch(&out, 5), 0.3);
}

#[test]
fn oscillator_to_bus() {
    let p = IoProfile::In40Out16;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    push(
        &mut c,
        Param::Osc {
            on: true,
            kind: OscType::Sine,
            f: 1000.0,
            gain: 0.1,
            dest: 0,
        },
    );
    let x = vec![0.0; p.inputs() * B];
    let mut pk = 0.0f32;
    for _ in 0..50 {
        let out = run(&mut g, &x, 1);
        pk = pk.max(peak(&out[3 * B..4 * B]));
    }
    assert!((pk - 0.1 * std::f32::consts::SQRT_2).abs() < 0.01, "{pk}");
}

#[test]
fn meters_are_sent() {
    let p = IoProfile::In32Out8;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    run(&mut g, &dc(p, 2, 0.5), 30);
    let f = c.meters.pop().expect("meter frame");
    assert_eq!(f.inputs[2], 0.5);
    assert!(f.outputs[0] > 0.3);
}

#[test]
fn trim_hpf_gate_dyn_eq_chain() {
    let p = IoProfile::In32Out2;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    let s = Strip::Input(0);
    push(&mut c, Param::Trim { ch: 0, gain: -2.0 });
    push(
        &mut c,
        Param::Hpf {
            ch: 0,
            on: true,
            slope: HpSlope::Db24,
            f: 100.0,
        },
    );
    push(
        &mut c,
        Param::Gate {
            ch: 0,
            set: GateSet {
                on: true,
                mode: GateMode::Gate,
                thr: -20.0,
                ..Default::default()
            },
            key: 0,
            kf: KeyFilt::default(),
        },
    );
    push(
        &mut c,
        Param::Dyn {
            strip: s,
            set: DynSet {
                on: true,
                thr: -40.0,
                ..Default::default()
            },
            pre_eq: false,
            key: 0,
            kf: KeyFilt::default(),
        },
    );
    push(
        &mut c,
        Param::EqBand {
            strip: s,
            band: 1,
            set: BandSet {
                kind: EqType::Peq,
                f: 1000.0,
                g: 6.0,
                q: 2.0,
            },
        },
    );
    // DC is removed by the HPF; the meter shows the inverted, trimmed input.
    run(&mut g, &dc(p, 0, 0.25), 200);
    let mut f = MeterFrame::default();
    while let Ok(m) = c.meters.pop() {
        f = m;
    }
    assert!((f.inputs[0] - 0.5).abs() < 1e-6);
    assert!(f.gate_gr[0] > 10.0, "{}", f.gate_gr[0]);
}

#[test]
fn workers_give_the_same_result() {
    let p = IoProfile::In40Out16;
    let mut x = vec![0.0; p.inputs() * B];
    for (i, v) in x.iter_mut().enumerate() {
        *v = ((i * 7919) % 1000) as f32 / 1000.0 - 0.5;
    }
    let setup = |c: &mut Control| {
        for ch in 0..40u8 {
            push(
                c,
                Param::Send {
                    ch,
                    bus: ch % 16,
                    gain: 0.5,
                    tap: Tap::Pre,
                },
            );
            push(
                c,
                Param::Pan {
                    strip: Strip::Input(ch),
                    pan: ch as f32 / 40.0 - 0.5,
                },
            );
        }
    };
    let (mut a, mut ca) = Graph::new(p, 48_000, B);
    setup(&mut ca);
    let w = Workers {
        threads: 3,
        ..Default::default()
    };
    let (mut b, mut cb) = Graph::with_workers(p, 48_000, B, &w);
    assert_eq!(b.workers(), 3);
    setup(&mut cb);
    let oa = run(&mut a, &x, 20);
    let ob = run(&mut b, &x, 20);
    for (u, v) in oa.iter().zip(&ob) {
        assert!((u - v).abs() < 1e-5);
    }
}

#[test]
fn media_tap_carries_inputs_main_and_raw_meters() {
    let p = IoProfile::In32Out8;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    let x = dc(p, 2, 0.5);
    run(&mut g, &x, 1);
    assert_eq!(c.media.audio.slots(), 0, "off by default");
    c.media.on.store(true, std::sync::atomic::Ordering::Relaxed);
    run(&mut g, &x, 2);
    let ch = c.media.channels;
    assert_eq!(ch, 34);
    assert_eq!(c.media.audio.slots(), 2 * ch * B);
    let r = c.media.audio.read_chunk(ch * B).unwrap();
    let (a, b) = r.as_slices();
    let v: Vec<f32> = a.iter().chain(b).copied().collect();
    r.commit_all();
    assert_eq!(v[2 * B + 5], 0.5);
    assert_eq!(v[B + 5], 0.0);
    // Main L: input 3 at center pan, 0 dB fader default? Only check it is the main output.
    let main_l = v[32 * B + B - 1];
    let out = run(&mut g, &x, 1);
    assert!((main_l - out_ch(&out, 0)).abs() < 1e-6);
    // Raw meters: peak 0.5, mean square 0.25.
    let mut f = None;
    while let Ok(m) = c.meters.pop() {
        f = Some(m);
    }
    run(&mut g, &x, 40);
    while let Ok(m) = c.meters.pop() {
        f = Some(m);
    }
    let f = f.expect("meter frame");
    assert_eq!(f.raw_peak[2], 0.5);
    assert!((f.raw_ms[2] - 0.25).abs() < 1e-6);
    assert_eq!(f.raw_ms[0], 0.0);
}

#[test]
fn fx_send_and_return_reach_main() {
    let p = IoProfile::In40Out16;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    // ch 4 -> bus 1 only; FX1 = flat stereo GEQ fed by bus 1 (both sides); return 1 to main.
    push(
        &mut c,
        Param::LrOn {
            strip: Strip::Input(3),
            on: false,
        },
    );
    push(
        &mut c,
        Param::Send {
            ch: 3,
            bus: 0,
            gain: 0.5,
            tap: Tap::Post,
        },
    );
    push(
        &mut c,
        Param::FxType {
            slot: 0,
            kind: FxKind::Geq { dual: false },
        },
    );
    push(
        &mut c,
        Param::FxSource {
            slot: 0,
            l: 1,
            r: 1,
        },
    );
    // FX return 2 (FX1R) muted: only FX1L reaches main.
    push(
        &mut c,
        Param::Mute {
            strip: Strip::Input(41),
            on: true,
        },
    );
    let out = run(&mut g, &dc(p, 3, 1.0), 20);
    assert!(
        (out_ch(&out, 0) - 0.5 * C3DB).abs() < 1e-4,
        "{}",
        out_ch(&out, 0)
    );
    // An insert-only slot (5) with a type is silent.
    push(
        &mut c,
        Param::FxType {
            slot: 4,
            kind: FxKind::Delay,
        },
    );
    push(
        &mut c,
        Param::FxSource {
            slot: 4,
            l: 1,
            r: 1,
        },
    );
    run(&mut g, &dc(p, 3, 1.0), 4);
    assert!(g.fx_out[8 * B..10 * B].iter().all(|&v| v == 0.0));
}

#[test]
fn bus_insert_runs_the_fx_in_the_strip() {
    let p = IoProfile::In40Out16;
    let (mut g, mut c) = Graph::new(p, 48_000, B);
    push(
        &mut c,
        Param::Send {
            ch: 3,
            bus: 0,
            gain: 1.0,
            tap: Tap::Post,
        },
    );
    // Slot 5: stereo GEQ, master -6 dB (raw 0.3), as a POST insert on bus 1 (L side).
    push(
        &mut c,
        Param::FxType {
            slot: 4,
            kind: FxKind::Geq { dual: false },
        },
    );
    push(
        &mut c,
        Param::FxPar {
            slot: 4,
            i: 31,
            v: 0.3,
        },
    );
    push(
        &mut c,
        Param::Insert {
            strip: Strip::Bus(0),
            insert: Some(Insert {
                slot: 4,
                side: 0,
                pre: false,
            }),
        },
    );
    let out = run(&mut g, &dc(p, 3, 1.0), 10);
    let want = 10f32.powf(-6.0 / 20.0);
    assert!((out_ch(&out, 3) - want).abs() < 1e-3, "{}", out_ch(&out, 3));
}
