//! Offline render tests (spec Phase 4): fader law, pan law, EQ curves, HPF slopes and dynamics
//! curves, measured on rendered audio at 44.1, 48 and 96 kHz through the full X32 path
//! (mixer state -> binder -> graph). One WAV round trip checks `render_wav`.

use dsp::eq::{band_coeffs, EqType};
use dsp::gain::pan_constant_power;
use engine::render::{render, render_wav};
use engine::IoProfile;
use model::{Mixer, Origin};

const RATES: [u32; 3] = [44_100, 48_000, 96_000];
const P: IoProfile = IoProfile::In32Out2;

fn set(m: &mut Mixer, path: &str, text: &str) {
    let id = m.tree().param(path).unwrap_or_else(|| panic!("{path}"));
    let v = m
        .tree()
        .def(id)
        .kind
        .parse(text)
        .unwrap_or_else(|| panic!("{path} {text}"));
    m.set(id, v, Origin::Local);
}

/// Unity main fader, ch 1 at 0 dB, center.
fn base() -> Mixer {
    let mut m = Mixer::new();
    set(&mut m, "/main/st/mix/fader", "+0.0");
    set(&mut m, "/ch/01/mix/fader", "+0.0");
    m
}

fn sine(f: f64, rms_db: f64, secs: f64, rate: u32) -> Vec<f32> {
    let a = 10f64.powf(rms_db / 20.0) * std::f64::consts::SQRT_2;
    let n = (secs * rate as f64) as usize;
    (0..n)
        .map(|i| (a * (std::f64::consts::TAU * f * i as f64 / rate as f64).sin()) as f32)
        .collect()
}

/// RMS in dB of the second half.
fn rms_db(x: &[f32]) -> f64 {
    let h = &x[x.len() / 2..];
    let p = h.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / h.len() as f64;
    10.0 * p.max(1e-30).log10()
}

fn main_lr(m: &Mixer, x: Vec<f32>, rate: u32) -> (f64, f64) {
    let y = render(m, P, rate, &[x]);
    (rms_db(&y[0]), rms_db(&y[1]))
}

#[test]
fn fader_law() {
    for rate in RATES {
        for (text, db) in [
            ("+10.0", 10.0),
            ("+0.0", 0.0),
            ("-10.0", -10.0),
            ("-30.0", -30.0),
            ("-60.0", -60.0),
        ] {
            let mut m = base();
            set(&mut m, "/ch/01/mix/fader", text);
            let (l, r) = main_lr(&m, sine(1000.0, -20.0, 0.2, rate), rate);
            let want = -20.0 + db - 3.0103;
            assert!(
                (l - want).abs() < 0.1 && (r - want).abs() < 0.1,
                "{rate} {text}: {l} {r} want {want}"
            );
        }
        let mut m = base();
        set(&mut m, "/ch/01/mix/fader", "-oo");
        let (l, _) = main_lr(&m, sine(1000.0, -20.0, 0.2, rate), rate);
        assert!(l < -200.0, "{l}");
    }
}

#[test]
fn pan_law() {
    for rate in RATES {
        for pan in [-100.0f32, -50.0, 0.0, 30.0, 100.0] {
            let mut m = base();
            set(&mut m, "/ch/01/mix/pan", &format!("{pan:+.0}"));
            let (l, r) = main_lr(&m, sine(1000.0, -20.0, 0.2, rate), rate);
            let (gl, gr) = pan_constant_power(pan / 100.0);
            for (got, g) in [(l, gl), (r, gr)] {
                let want = -20.0 + 20.0 * (g as f64).max(1e-12).log10();
                if want > -100.0 {
                    assert!(
                        (got - want).abs() < 0.05,
                        "{rate} pan {pan}: {got} want {want}"
                    );
                } else {
                    assert!(got < -100.0, "{rate} pan {pan}: {got}");
                }
            }
        }
    }
}

#[test]
fn eq_curve() {
    for rate in RATES {
        let mut m = base();
        set(&mut m, "/ch/01/eq/1/type", "LCut");
        set(&mut m, "/ch/01/eq/1/f", "100");
        set(&mut m, "/ch/01/eq/2/type", "PEQ");
        set(&mut m, "/ch/01/eq/2/f", "1k00");
        set(&mut m, "/ch/01/eq/2/g", "+12.00");
        set(&mut m, "/ch/01/eq/2/q", "2.0");
        set(&mut m, "/ch/01/eq/4/type", "HShv");
        set(&mut m, "/ch/01/eq/4/g", "-6.00");
        let tree = m.tree();
        let real = |p: &str| {
            tree.def(tree.param(p).unwrap())
                .kind
                .to_real(m.at(p).as_f32()) as f64
        };
        let fs = rate as f64;
        let hs_f = real("/ch/01/eq/4/f");
        let hs_q = real("/ch/01/eq/4/q");
        for f in [40.0, 100.0, 300.0, 1000.0, 3000.0, 10_000.0, 18_000.0] {
            let want = band_coeffs(
                EqType::LCut,
                real("/ch/01/eq/1/f"),
                0.0,
                real("/ch/01/eq/1/q"),
                fs,
            )
            .magnitude_db(f, fs)
                + band_coeffs(
                    EqType::Peq,
                    real("/ch/01/eq/2/f"),
                    12.0,
                    real("/ch/01/eq/2/q"),
                    fs,
                )
                .magnitude_db(f, fs)
                + band_coeffs(EqType::HShv, hs_f, -6.0, hs_q, fs).magnitude_db(f, fs);
            let (l, _) = main_lr(&m, sine(f, -30.0, 0.5, rate), rate);
            let got = l - (-30.0 - 3.0103);
            assert!((got - want).abs() < 0.1, "{rate} {f} Hz: {got} want {want}");
        }
        // The peak is +12 dB at 1 kHz (with the other bands near 0 there).
        let (l, _) = main_lr(&m, sine(1000.0, -30.0, 0.5, rate), rate);
        assert!((l + 33.01 - 12.0).abs() < 0.3, "{l}");
    }
}

#[test]
fn hpf_slopes() {
    for rate in RATES {
        for (slope, db_oct) in [("12", 12.0), ("18", 18.0), ("24", 24.0)] {
            let mut m = base();
            set(&mut m, "/ch/01/preamp/hpon", "ON");
            set(&mut m, "/ch/01/preamp/hpslope", slope);
            set(&mut m, "/ch/01/preamp/hpf", "200");
            let f0 = m
                .tree()
                .def(m.tree().param("/ch/01/preamp/hpf").unwrap())
                .kind
                .to_real(m.at("/ch/01/preamp/hpf").as_f32()) as f64;
            let (a, _) = main_lr(&m, sine(f0 / 4.0, -20.0, 1.0, rate), rate);
            let (b, _) = main_lr(&m, sine(f0 / 8.0, -20.0, 1.0, rate), rate);
            assert!((a - b - db_oct).abs() < 0.7, "{rate} {slope}: {}", a - b);
            let (c, _) = main_lr(&m, sine(f0, -20.0, 0.5, rate), rate);
            assert!(
                (c - (-23.01 - 3.01)).abs() < 0.1,
                "{rate} {slope} at f0: {c}"
            );
        }
    }
}

#[test]
fn compressor_curve() {
    for rate in RATES {
        let mut m = base();
        for (k, v) in [
            ("on", "ON"),
            ("det", "RMS"),
            ("env", "LOG"),
            ("thr", "-30.0"),
            ("ratio", "4.0"),
            ("knee", "0"),
            ("attack", "1"),
            ("release", "50.0"),
        ] {
            set(&mut m, &format!("/ch/01/dyn/{k}"), v);
        }
        for lvl in [-50.0, -30.0, -20.0, -10.0, -3.0] {
            let (l, _) = main_lr(&m, sine(1000.0, lvl, 1.0, rate), rate);
            let over: f64 = lvl + 30.0;
            let want = lvl + if over > 0.0 { -0.75 * over } else { 0.0 } - 3.0103;
            assert!((l - want).abs() < 0.3, "{rate} in {lvl}: {l} want {want}");
        }
    }
}

#[test]
fn gate_and_expander_curves() {
    for rate in RATES {
        let mut m = base();
        for (k, v) in [
            ("on", "ON"),
            ("mode", "GATE"),
            ("thr", "-40.0"),
            ("range", "60.0"),
            ("attack", "0"),
            ("release", "20.0"),
        ] {
            set(&mut m, &format!("/ch/01/gate/{k}"), v);
        }
        let (open, _) = main_lr(&m, sine(1000.0, -30.0, 0.5, rate), rate);
        assert!((open + 33.01).abs() < 0.05, "{open}");
        let (shut, _) = main_lr(&m, sine(1000.0, -50.0, 0.5, rate), rate);
        assert!((shut - (-53.01 - 60.0)).abs() < 0.5, "{shut}");
        set(&mut m, "/ch/01/gate/mode", "EXP2");
        // Peak detector on a sine: the level is the peak, 3 dB over the RMS.
        let (e, _) = main_lr(&m, sine(1000.0, -48.0, 0.5, rate), rate);
        let under = -40.0 - (-48.0 + 3.01);
        assert!((e - (-51.01 - under)).abs() < 0.5, "{e}");
    }
}

#[test]
fn wav_round_trip() {
    let d = tempfile::tempdir().unwrap();
    let (i, o) = (d.path().join("in.wav"), d.path().join("out.wav"));
    let x = sine(1000.0, -20.0, 0.25, 48_000);
    audio::sim::write_wav(&i, &[x.clone(), x], 48_000).unwrap();
    let mut m = base();
    set(&mut m, "/ch/02/mix/fader", "+0.0");
    set(&mut m, "/ch/01/mix/pan", "-100");
    set(&mut m, "/ch/02/mix/pan", "+100");
    assert_eq!(render_wav(&m, P, &i, &o).unwrap(), 48_000);
    let y = audio::sim::load_wav(&o).unwrap();
    assert_eq!(y.len(), P.outputs());
    assert_eq!(y[0].len(), 12_000);
    assert!((rms_db(&y[0]) + 20.0).abs() < 0.05);
    assert!((rms_db(&y[1]) + 20.0).abs() < 0.05);
    // Solo pair follows main when nothing is soloed.
    assert!((rms_db(&y[2]) + 20.0).abs() < 0.05);
}
