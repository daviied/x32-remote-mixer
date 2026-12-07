//! Maps mixer state (X32 model) to audio-thread parameters.
//!
//! Runs on a control thread. A change sends only the parameters of the strip section that
//! changed. DCAs, mute groups, bus/matrix links and solo modes are resolved here.

use dsp::delay::OscType;
use dsp::dynamics::{DynMode, DynSet, GateMode, GateSet, RATIOS};
use dsp::eq::{BandSet, EqType, HpSlope};
use dsp::gain::pan_constant_power;
use model::Mixer;
use x32osc::scale::fader_to_db;
use x32osc::{ParamId, Value};

use crate::graph::{MonSource, Param, Strip, MATRICES};
use crate::strip::{KeyFilt, Tap};
use crate::BUSES;

/// Strip address ("/ch/07" or "/auxin/03") of engine input `i` (0-based).
pub fn strip_path(i: usize) -> String {
    if i < 32 {
        format!("/ch/{:02}", i + 1)
    } else {
        format!("/auxin/{:02}", i - 31)
    }
}

fn path_of(s: Strip) -> String {
    match s {
        Strip::Input(i) => strip_path(i as usize),
        Strip::Bus(i) => format!("/bus/{:02}", i + 1),
        Strip::Mtx(i) => format!("/mtx/{:02}", i + 1),
        Strip::MainSt => "/main/st".into(),
        Strip::MainM => "/main/m".into(),
    }
}

/// Strip and the rest of the path ("mix/fader") of an address.
fn strip_of(path: &str) -> Option<(Strip, &str)> {
    let two = |r: &str| -> Option<(usize, usize)> {
        let n: usize = r.get(..2)?.parse().ok()?;
        (n >= 1).then_some((n - 1, if r.len() > 3 { 3 } else { r.len() }))
    };
    if let Some(r) = path.strip_prefix("/ch/") {
        let (n, k) = two(r)?;
        return (n < 32).then_some((Strip::Input(n as u8), &r[k..]));
    }
    if let Some(r) = path.strip_prefix("/auxin/") {
        let (n, k) = two(r)?;
        return (n < 8).then_some((Strip::Input(32 + n as u8), &r[k..]));
    }
    if let Some(r) = path.strip_prefix("/bus/") {
        let (n, k) = two(r)?;
        return (n < BUSES).then_some((Strip::Bus(n as u8), &r[k..]));
    }
    if let Some(r) = path.strip_prefix("/mtx/") {
        let (n, k) = two(r)?;
        return (n < MATRICES).then_some((Strip::Mtx(n as u8), &r[k..]));
    }
    if let Some(r) = path.strip_prefix("/main/st") {
        return Some((Strip::MainSt, r.trim_start_matches('/')));
    }
    if let Some(r) = path.strip_prefix("/main/m") {
        return Some((Strip::MainM, r.trim_start_matches('/')));
    }
    None
}

fn db_to_lin(db: f32) -> f32 {
    if db.is_finite() {
        10f32.powf(db / 20.0)
    } else {
        0.0
    }
}

fn level(v: &Value) -> f32 {
    db_to_lin(fader_to_db(v.as_f32()))
}

/// Real value (dB, Hz, ms, ...) of a parameter.
fn real(m: &Mixer, path: &str) -> f32 {
    match m.tree().param(path) {
        Some(id) => m.tree().def(id).kind.to_real(m.get(id).as_f32()),
        None => 0.0,
    }
}

fn int(m: &Mixer, path: &str) -> i32 {
    m.at(path).as_i32()
}

fn on(m: &Mixer, path: &str) -> bool {
    int(m, path) != 0
}

/// Key source (X32 `keysrc`: 0 self, 1-32 ch, 33-40 aux, ...) as engine input + 1.
fn key_src(k: i32, inputs: usize) -> u8 {
    if (1..=inputs as i32).contains(&k) && k <= 40 {
        k as u8
    } else {
        0
    }
}

fn key_filt(m: &Mixer, p: &str) -> KeyFilt {
    KeyFilt {
        on: on(m, &format!("{p}/filter/on")),
        kind: int(m, &format!("{p}/filter/type")) as u8,
        f: real(m, &format!("{p}/filter/f")),
    }
}

/// Solo switch number (1-based `/-stat/solosw/NN`) of a strip.
fn solo_index(s: Strip) -> usize {
    match s {
        Strip::Input(i) => i as usize + 1,
        Strip::Bus(i) => 49 + i as usize,
        Strip::Mtx(i) => 65 + i as usize,
        Strip::MainSt => 71,
        Strip::MainM => 72,
    }
}

pub struct Binder {
    inputs: usize,
}

impl Binder {
    pub fn new(inputs: usize) -> Self {
        Self { inputs }
    }

    fn strips(&self) -> impl Iterator<Item = Strip> {
        (0..self.inputs as u8)
            .map(Strip::Input)
            .chain((0..BUSES as u8).map(Strip::Bus))
            .chain((0..MATRICES as u8).map(Strip::Mtx))
            .chain([Strip::MainSt, Strip::MainM])
    }

    /// Fader gain (fader + DCAs, linear) and mute state (mute, DCA off, mute groups).
    fn strip_gain(&self, m: &Mixer, p: &str, grp: bool) -> (f32, bool) {
        let mut db = fader_to_db(m.at(&format!("{p}/mix/fader")).as_f32());
        let mut muted = !on(m, &format!("{p}/mix/on"));
        if grp {
            let dcas = int(m, &format!("{p}/grp/dca"));
            for d in 0..8 {
                if dcas & (1 << d) != 0 {
                    db += fader_to_db(m.at(&format!("/dca/{}/fader", d + 1)).as_f32());
                    muted |= !on(m, &format!("/dca/{}/on", d + 1));
                }
            }
            let mg = int(m, &format!("{p}/grp/mute"));
            for g in 0..6 {
                if mg & (1 << g) != 0 && on(m, &format!("/config/mute/{}", g + 1)) {
                    muted = true;
                }
            }
        }
        (db_to_lin(db.min(10.0 + 10.0 * 8.0)), muted)
    }

    fn level(&self, m: &Mixer, s: Strip, out: &mut Vec<Param>) {
        let grp = matches!(s, Strip::Input(_) | Strip::Bus(_));
        let (gain, muted) = self.strip_gain(m, &path_of(s), grp);
        out.push(Param::Fader { strip: s, gain });
        out.push(Param::Mute {
            strip: s,
            on: muted,
        });
    }

    fn dynamics(&self, m: &Mixer, s: Strip, out: &mut Vec<Param>) {
        let p = format!("{}/dyn", path_of(s));
        let set = DynSet {
            on: on(m, &format!("{p}/on")),
            mode: if int(m, &format!("{p}/mode")) == 1 {
                DynMode::Exp
            } else {
                DynMode::Comp
            },
            rms: int(m, &format!("{p}/det")) == 1,
            log: int(m, &format!("{p}/env")) == 1,
            thr: real(m, &format!("{p}/thr")),
            ratio: RATIOS[(int(m, &format!("{p}/ratio")).clamp(0, 11)) as usize],
            knee: real(m, &format!("{p}/knee")),
            mgain: real(m, &format!("{p}/mgain")),
            attack: real(m, &format!("{p}/attack")),
            hold: real(m, &format!("{p}/hold")),
            release: real(m, &format!("{p}/release")),
            mix: real(m, &format!("{p}/mix")) / 100.0,
            auto: on(m, &format!("{p}/auto")),
        };
        let key = key_src(int(m, &format!("{p}/keysrc")), self.inputs);
        out.push(Param::Dyn {
            strip: s,
            set,
            pre_eq: int(m, &format!("{p}/pos")) == 0,
            key,
            kf: key_filt(m, &p),
        });
    }

    fn eq(&self, m: &Mixer, s: Strip, out: &mut Vec<Param>) {
        let p = format!("{}/eq", path_of(s));
        out.push(Param::EqOn {
            strip: s,
            on: on(m, &format!("{p}/on")),
        });
        let bands = if matches!(s, Strip::Input(_)) { 4 } else { 6 };
        for b in 0..bands {
            let q = format!("{p}/{}", b + 1);
            let set = BandSet {
                kind: EqType::from_index(int(m, &format!("{q}/type"))),
                f: real(m, &format!("{q}/f")),
                g: real(m, &format!("{q}/g")),
                q: real(m, &format!("{q}/q")),
            };
            out.push(Param::EqBand {
                strip: s,
                band: b as u8,
                set,
            });
        }
    }

    fn preamp(&self, m: &Mixer, ch: u8, out: &mut Vec<Param>) {
        let p = strip_path(ch as usize);
        let trim = db_to_lin(real(m, &format!("{p}/preamp/trim")));
        let inv = on(m, &format!("{p}/preamp/invert"));
        out.push(Param::Trim {
            ch,
            gain: if inv { -trim } else { trim },
        });
        if ch < 32 {
            out.push(Param::Hpf {
                ch,
                on: on(m, &format!("{p}/preamp/hpon")),
                slope: HpSlope::from_index(int(m, &format!("{p}/preamp/hpslope"))),
                f: real(m, &format!("{p}/preamp/hpf")),
            });
        }
    }

    fn delay(&self, m: &Mixer, ch: u8, out: &mut Vec<Param>) {
        if ch < 32 {
            let p = strip_path(ch as usize);
            out.push(Param::Delay {
                ch,
                on: on(m, &format!("{p}/delay/on")),
                ms: real(m, &format!("{p}/delay/time")),
            });
        }
    }

    fn gate(&self, m: &Mixer, ch: u8, out: &mut Vec<Param>) {
        if ch >= 32 {
            return;
        }
        let p = format!("{}/gate", strip_path(ch as usize));
        let set = GateSet {
            on: on(m, &format!("{p}/on")),
            mode: GateMode::from_index(int(m, &format!("{p}/mode"))),
            thr: real(m, &format!("{p}/thr")),
            range: real(m, &format!("{p}/range")),
            attack: real(m, &format!("{p}/attack")),
            hold: real(m, &format!("{p}/hold")),
            release: real(m, &format!("{p}/release")),
        };
        let key = key_src(int(m, &format!("{p}/keysrc")), self.inputs);
        out.push(Param::Gate {
            ch,
            set,
            key,
            kf: key_filt(m, &p),
        });
    }

    /// Pan, LR, mono, and sends (input: 16 bus sends; bus and main: 6 matrix sends).
    fn mix(&self, m: &Mixer, s: Strip, out: &mut Vec<Param>) {
        let p = format!("{}/mix", path_of(s));
        let pan = |q: &str| real(m, q) / 100.0;
        if !matches!(s, Strip::Mtx(_) | Strip::MainM) {
            out.push(Param::Pan {
                strip: s,
                pan: pan(&format!("{p}/pan")),
            });
        }
        if matches!(s, Strip::Input(_) | Strip::Bus(_)) {
            out.push(Param::LrOn {
                strip: s,
                on: on(m, &format!("{p}/st")),
            });
            let ml = if on(m, &format!("{p}/mono")) {
                level(m.at(&format!("{p}/mlevel")))
            } else {
                0.0
            };
            out.push(Param::MonoLevel { strip: s, gain: ml });
        }
        match s {
            Strip::Input(ch) => {
                for pair in 0..BUSES / 2 {
                    let linked = on(
                        m,
                        &format!("/config/buslink/{}-{}", 2 * pair + 1, 2 * pair + 2),
                    );
                    let odd = format!("{p}/{:02}", 2 * pair + 1);
                    let tap = Tap::from_index(int(m, &format!("{odd}/type")));
                    for k in 0..2 {
                        let bus = 2 * pair + k;
                        let src = if linked {
                            odd.clone()
                        } else {
                            format!("{p}/{:02}", bus + 1)
                        };
                        let mut g = if on(m, &format!("{src}/on")) {
                            level(m.at(&format!("{src}/level")))
                        } else {
                            0.0
                        };
                        if linked {
                            let (l, r) = pan_constant_power(pan(&format!("{odd}/pan")));
                            g *= if k == 0 { l } else { r };
                        }
                        out.push(Param::Send {
                            ch,
                            bus: bus as u8,
                            gain: g,
                            tap,
                        });
                    }
                }
            }
            Strip::Bus(_) | Strip::MainSt => {
                for pair in 0..MATRICES / 2 {
                    let linked = on(
                        m,
                        &format!("/config/mtxlink/{}-{}", 2 * pair + 1, 2 * pair + 2),
                    );
                    let odd = format!("{p}/{:02}", 2 * pair + 1);
                    let tap = Tap::from_index(int(m, &format!("{odd}/type")));
                    let pn = pan(&format!("{odd}/pan"));
                    for k in 0..2 {
                        let mtx = 2 * pair + k;
                        let src = if linked {
                            odd.clone()
                        } else {
                            format!("{p}/{:02}", mtx + 1)
                        };
                        let g = if on(m, &format!("{src}/on")) {
                            level(m.at(&format!("{src}/level")))
                        } else {
                            0.0
                        };
                        let (l, r) = match (s, linked) {
                            // Mono source: one gain (the strip reads the same signal twice).
                            (Strip::Bus(_), false) => (g, 0.0),
                            (Strip::Bus(_), true) => {
                                let (a, b) = pan_constant_power(pn);
                                (g * if k == 0 { a } else { b }, 0.0)
                            }
                            // Main LR into a linked pair: L to odd, R to even, pan = balance.
                            (_, true) if k == 0 => (g * (1.0 - pn).min(1.0), 0.0),
                            (_, true) => (0.0, g * (1.0 + pn).min(1.0)),
                            (_, false) => {
                                let (a, b) = pan_constant_power(pn);
                                (g * a, g * b)
                            }
                        };
                        out.push(Param::MtxSend {
                            src: s,
                            mtx: mtx as u8,
                            l,
                            r,
                            tap,
                        });
                    }
                }
            }
            Strip::MainM => {
                for mtx in 0..MATRICES {
                    let src = format!("{p}/{:02}", mtx + 1);
                    let g = if on(m, &format!("{src}/on")) {
                        level(m.at(&format!("{src}/level")))
                    } else {
                        0.0
                    };
                    let tap = Tap::from_index(int(m, &format!("{p}/{:02}/type", mtx / 2 * 2 + 1)));
                    out.push(Param::MtxSend {
                        src: s,
                        mtx: mtx as u8,
                        l: g,
                        r: 0.0,
                        tap,
                    });
                }
            }
            Strip::Mtx(_) => {}
        }
    }

    fn solos(&self, m: &Mixer, out: &mut Vec<Param>) {
        let afl = |q: &str| int(m, q) == 1;
        let ch_afl = afl("/config/solo/chmode");
        let bus_afl = afl("/config/solo/busmode");
        let dca_afl = afl("/config/solo/dcamode");
        for s in self.strips() {
            let mut solo = on(m, &format!("/-stat/solosw/{:02}", solo_index(s)));
            let mut a = if matches!(s, Strip::Input(_)) {
                ch_afl
            } else {
                bus_afl
            };
            if let Strip::Input(_) = s {
                let dcas = int(m, &format!("{}/grp/dca", path_of(s)));
                for d in 0..8 {
                    if dcas & (1 << d) != 0 && on(m, &format!("/-stat/solosw/{:02}", 73 + d)) {
                        if !solo {
                            a = dca_afl;
                        }
                        solo = true;
                    }
                }
            }
            out.push(Param::Solo {
                strip: s,
                on: solo,
                afl: a,
            });
        }
    }

    fn monitor(&self, m: &Mixer, out: &mut Vec<Param>) {
        let mut g = level(m.at("/config/solo/level"));
        if on(m, "/config/solo/dim") {
            g *= db_to_lin(real(m, "/config/solo/dimatt"));
        }
        if on(m, "/config/solo/mute") {
            g = 0.0;
        }
        let source = match int(m, "/config/solo/source") {
            0 => MonSource::Off,
            2 => MonSource::LrC,
            5 => MonSource::Bus(4),
            6 => MonSource::Bus(6),
            _ => MonSource::Lr,
        };
        out.push(Param::Monitor { gain: g, source });
    }

    fn osc(&self, m: &Mixer, out: &mut Vec<Param>) {
        let f = if int(m, "/config/osc/fsel") == 1 {
            real(m, "/config/osc/f2")
        } else {
            real(m, "/config/osc/f1")
        };
        out.push(Param::Osc {
            on: on(m, "/-stat/osc/on"),
            kind: match int(m, "/config/osc/type") {
                1 => OscType::Pink,
                2 => OscType::White,
                _ => OscType::Sine,
            },
            f,
            gain: level(m.at("/config/osc/level")),
            dest: int(m, "/config/osc/dest").clamp(0, 25) as u8,
        });
    }

    /// Every parameter of one strip.
    fn strip(&self, m: &Mixer, s: Strip, out: &mut Vec<Param>) {
        if let Strip::Input(ch) = s {
            self.preamp(m, ch, out);
            self.delay(m, ch, out);
            self.gate(m, ch, out);
        }
        if !matches!(s, Strip::Input(32..)) {
            self.dynamics(m, s, out);
        }
        self.eq(m, s, out);
        self.level(m, s, out);
        self.mix(m, s, out);
    }

    /// All parameters (boot, scene load).
    pub fn full(&self, m: &Mixer, out: &mut Vec<Param>) {
        for s in self.strips() {
            self.strip(m, s, out);
        }
        self.solos(m, out);
        self.monitor(m, out);
        self.osc(m, out);
    }

    /// Parameters affected by a change of `id`. `m` holds the new state.
    pub fn on_change(&self, m: &Mixer, id: ParamId, out: &mut Vec<Param>) {
        let path = &m.tree().def(id).path;
        if let Some((s, rest)) = strip_of(path) {
            if let Strip::Input(i) = s {
                if i as usize >= self.inputs {
                    return;
                }
            }
            let sec = rest.split('/').next().unwrap_or("");
            match (s, sec) {
                (Strip::Input(ch), "preamp") => self.preamp(m, ch, out),
                (Strip::Input(ch), "delay") => self.delay(m, ch, out),
                (Strip::Input(ch), "gate") => self.gate(m, ch, out),
                (_, "dyn") => self.dynamics(m, s, out),
                (_, "eq") => self.eq(m, s, out),
                (_, "mix") if rest == "mix/fader" || rest == "mix/on" => self.level(m, s, out),
                (_, "mix") => self.mix(m, s, out),
                (_, "grp") => {
                    self.level(m, s, out);
                    if let Strip::Input(_) = s {
                        self.solos(m, out);
                    }
                }
                _ => {}
            }
        } else if path.starts_with("/dca/") || path.starts_with("/config/mute/") {
            for s in self
                .strips()
                .filter(|s| matches!(s, Strip::Input(_) | Strip::Bus(_)))
            {
                self.level(m, s, out);
            }
        } else if path.starts_with("/config/buslink") {
            for ch in 0..self.inputs as u8 {
                self.mix(m, Strip::Input(ch), out);
            }
        } else if path.starts_with("/config/mtxlink") {
            for s in (0..BUSES as u8)
                .map(Strip::Bus)
                .chain([Strip::MainSt, Strip::MainM])
            {
                self.mix(m, s, out);
            }
        } else if path.starts_with("/-stat/solosw/") || path.starts_with("/config/solo/") {
            self.solos(m, out);
            self.monitor(m, out);
        } else if path.starts_with("/config/osc/") || path == "/-stat/osc/on" {
            self.osc(m, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::Origin;

    fn find(out: &[Param], f: impl Fn(&Param) -> bool) -> Param {
        *out.iter().find(|p| f(p)).expect("param")
    }

    fn change(m: &mut Mixer, line: &str) -> Vec<Param> {
        let path = line.split_whitespace().next().unwrap();
        let v = line.split_whitespace().nth(1).unwrap();
        let id = m.tree().param(path).unwrap();
        let kind = m.tree().def(id).kind;
        m.set(id, kind.parse(v).unwrap(), Origin::Web);
        let mut out = Vec::new();
        Binder::new(40).on_change(m, id, &mut out);
        out
    }

    #[test]
    fn fader_change_gives_linear_gain() {
        let mut m = Mixer::new();
        let out = change(&mut m, "/ch/03/mix/fader +0.0");
        match find(&out, |p| {
            matches!(
                p,
                Param::Fader {
                    strip: Strip::Input(2),
                    ..
                }
            )
        }) {
            Param::Fader { gain, .. } => assert!((gain - 1.0).abs() < 0.01, "{gain}"),
            _ => unreachable!(),
        }
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn dca_and_mute_group_fold_in() {
        let mut m = Mixer::new();
        m.apply_line("/ch/01/mix ON +0.0 ON +0 OFF -oo", Origin::Web);
        m.apply_line("/ch/01/grp %00000010 %000001", Origin::Web);
        m.apply_line("/dca/2 ON -6.0", Origin::Web);
        let b = Binder::new(32);
        let mut out = Vec::new();
        b.full(&m, &mut out);
        match find(&out, |p| {
            matches!(
                p,
                Param::Fader {
                    strip: Strip::Input(0),
                    ..
                }
            )
        }) {
            Param::Fader { gain, .. } => assert!((gain - 0.501).abs() < 0.01, "{gain}"),
            _ => unreachable!(),
        }
        let out = change(&mut m, "/config/mute/1 ON");
        assert_eq!(
            find(&out, |p| matches!(
                p,
                Param::Mute {
                    strip: Strip::Input(0),
                    ..
                }
            )),
            Param::Mute {
                strip: Strip::Input(0),
                on: true
            }
        );
        assert_eq!(
            find(&out, |p| matches!(
                p,
                Param::Mute {
                    strip: Strip::Input(1),
                    ..
                }
            )),
            Param::Mute {
                strip: Strip::Input(1),
                on: false
            }
        );
    }

    #[test]
    fn auxin_maps_after_channels_and_solo() {
        let mut m = Mixer::new();
        let out = change(&mut m, "/auxin/02/mix/pan -100");
        assert_eq!(
            find(&out, |p| matches!(p, Param::Pan { .. })),
            Param::Pan {
                strip: Strip::Input(33),
                pan: -1.0
            }
        );
        let out = change(&mut m, "/-stat/solosw/34 ON");
        assert_eq!(
            find(&out, |p| matches!(
                p,
                Param::Solo {
                    strip: Strip::Input(33),
                    ..
                }
            )),
            Param::Solo {
                strip: Strip::Input(33),
                on: true,
                afl: false
            }
        );
    }

    #[test]
    fn strip_sections() {
        let mut m = Mixer::new();
        let out = change(&mut m, "/ch/05/preamp/hpf 200");
        match find(&out, |p| matches!(p, Param::Hpf { .. })) {
            Param::Hpf { ch: 4, f, .. } => assert!((f - 200.0).abs() < 5.0, "{f}"),
            p => panic!("{p:?}"),
        }
        let out = change(&mut m, "/ch/05/preamp/invert ON");
        assert!(
            matches!(find(&out, |p| matches!(p, Param::Trim { .. })), Param::Trim { ch: 4, gain } if gain == -1.0)
        );
        let out = change(&mut m, "/ch/05/dyn/ratio 10");
        match find(&out, |p| matches!(p, Param::Dyn { .. })) {
            Param::Dyn { set, .. } => assert_eq!(set.ratio, 10.0),
            _ => unreachable!(),
        }
        let out = change(&mut m, "/ch/05/eq/2/g -6.0");
        match out[2] {
            Param::EqBand { band: 1, set, .. } => assert!((set.g + 6.0).abs() < 0.01),
            p => panic!("{p:?}"),
        }
        let out = change(&mut m, "/bus/03/eq/6/type HCut");
        assert_eq!(out.len(), 7);
        let out = change(&mut m, "/ch/01/gate/keysrc 2");
        assert!(matches!(out[0], Param::Gate { key: 2, .. }));
    }

    #[test]
    fn linked_bus_sends_pan() {
        let mut m = Mixer::new();
        m.apply_line("/ch/01/mix/01 ON +0.0 +100 POST OFF", Origin::Web);
        let out = change(&mut m, "/config/buslink/1-2 ON");
        let s: Vec<_> = out
            .iter()
            .filter(|p| matches!(p, Param::Send { ch: 0, .. }))
            .collect();
        assert!(matches!(s[0], Param::Send { bus: 0, gain, .. } if gain.abs() < 1e-6));
        assert!(matches!(s[1], Param::Send { bus: 1, gain, .. } if (gain - 1.0).abs() < 1e-3));
    }

    #[test]
    fn dca_solo_and_monitor_source() {
        let mut m = Mixer::new();
        m.apply_line("/ch/07/grp %00000001 %000000", Origin::Web);
        let out = change(&mut m, "/-stat/solosw/73 ON");
        assert_eq!(
            find(&out, |p| matches!(
                p,
                Param::Solo {
                    strip: Strip::Input(6),
                    ..
                }
            )),
            Param::Solo {
                strip: Strip::Input(6),
                on: true,
                afl: true
            }
        );
        let out = change(&mut m, "/config/solo/source AUX56");
        assert!(matches!(
            find(&out, |p| matches!(p, Param::Monitor { .. })),
            Param::Monitor {
                source: MonSource::Bus(4),
                ..
            }
        ));
    }
}
