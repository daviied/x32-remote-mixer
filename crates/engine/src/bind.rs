//! Maps mixer state (X32 model) to audio-thread parameters.
//!
//! Runs on a control thread. For each change it sends only the graph parameters that change.
//! DCAs and mute groups are folded into each strip's gain and mute here.

use model::Mixer;
use x32osc::scale::fader_to_db;
use x32osc::{ParamId, Value};

use crate::graph::Param;
use crate::BUSES;

/// Strip address ("/ch/07" or "/auxin/03") of engine input `i` (0-based).
pub fn strip_path(i: usize) -> String {
    if i < 32 {
        format!("/ch/{:02}", i + 1)
    } else {
        format!("/auxin/{:02}", i - 31)
    }
}

/// Engine input index of a strip address prefix, if it is an input strip.
fn strip_of(path: &str) -> Option<usize> {
    let (kind, rest) = match path.strip_prefix("/ch/") {
        Some(r) => (0, r),
        None => (32, path.strip_prefix("/auxin/")?),
    };
    let n: usize = rest.get(..2)?.parse().ok()?;
    (n >= 1).then_some(kind + n - 1)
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

pub struct Binder {
    inputs: usize,
}

impl Binder {
    pub fn new(inputs: usize) -> Self {
        Self { inputs }
    }

    /// Strip gain (fader + DCAs, linear) and mute state.
    fn strip_gain(&self, m: &Mixer, p: &str) -> (f32, bool) {
        let mut db = fader_to_db(m.at(&format!("{p}/mix/fader")).as_f32());
        let mut muted = m.at(&format!("{p}/mix/on")).as_i32() == 0;
        let dcas = m.at(&format!("{p}/grp/dca")).as_i32();
        for d in 0..8 {
            if dcas & (1 << d) != 0 {
                db += fader_to_db(m.at(&format!("/dca/{}/fader", d + 1)).as_f32());
                muted |= m.at(&format!("/dca/{}/on", d + 1)).as_i32() == 0;
            }
        }
        let mg = m.at(&format!("{p}/grp/mute")).as_i32();
        for g in 0..6 {
            if mg & (1 << g) != 0 && m.at(&format!("/config/mute/{}", g + 1)).as_i32() != 0 {
                muted = true;
            }
        }
        (db_to_lin(db.min(10.0 + 10.0 * 8.0)), muted)
    }

    fn strip(&self, m: &Mixer, i: usize, out: &mut Vec<Param>) {
        let p = strip_path(i);
        let ch = i as u8;
        let (gain, muted) = self.strip_gain(m, &p);
        out.push(Param::Fader { ch, gain });
        out.push(Param::Mute { ch, on: muted });
        let pan = m.at(&format!("{p}/mix/pan")).as_f32() * 2.0 - 1.0;
        out.push(Param::Pan { ch, pan });
        out.push(Param::LrOn {
            ch,
            on: m.at(&format!("{p}/mix/st")).as_i32() != 0,
        });
        let mono = m.at(&format!("{p}/mix/mono")).as_i32() != 0;
        let ml = if mono {
            level(m.at(&format!("{p}/mix/mlevel")))
        } else {
            0.0
        };
        out.push(Param::MonoLevel { ch, gain: ml });
        for b in 0..BUSES {
            let s = format!("{p}/mix/{:02}", b + 1);
            let on = m.at(&format!("{s}/on")).as_i32() != 0;
            let g = if on {
                level(m.at(&format!("{s}/level")))
            } else {
                0.0
            };
            out.push(Param::Send {
                ch,
                bus: b as u8,
                gain: g,
            });
        }
        let sw = m.at(&format!("/-stat/solosw/{:02}", i + 1)).as_i32() != 0;
        out.push(Param::Solo { ch, on: sw });
    }

    fn monitor(&self, m: &Mixer, out: &mut Vec<Param>) {
        let mut g = level(m.at("/config/solo/level"));
        if m.at("/config/solo/dim").as_i32() != 0 {
            let k = m
                .tree()
                .def(m.tree().param("/config/solo/dimatt").unwrap())
                .kind;
            g *= db_to_lin(k.to_real(m.at("/config/solo/dimatt").as_f32()));
        }
        if m.at("/config/solo/mute").as_i32() != 0 {
            g = 0.0;
        }
        out.push(Param::MonitorLevel { gain: g });
    }

    /// All parameters (boot, scene load).
    pub fn full(&self, m: &Mixer, out: &mut Vec<Param>) {
        for i in 0..self.inputs {
            self.strip(m, i, out);
        }
        self.monitor(m, out);
    }

    /// Parameters affected by a change of `id`. `m` holds the new state.
    pub fn on_change(&self, m: &Mixer, id: ParamId, out: &mut Vec<Param>) {
        let path = &m.tree().def(id).path;
        if let Some(i) = strip_of(path) {
            if i < self.inputs {
                self.strip(m, i, out);
            }
        } else if path.starts_with("/dca/") || path.starts_with("/config/mute/") {
            for i in 0..self.inputs {
                self.strip(m, i, out);
            }
        } else if let Some(n) = path.strip_prefix("/-stat/solosw/") {
            if let Ok(n) = n.parse::<usize>() {
                if (1..=self.inputs).contains(&n) {
                    out.push(Param::Solo {
                        ch: (n - 1) as u8,
                        on: m.get(id).as_i32() != 0,
                    });
                }
            }
        } else if path.starts_with("/config/solo/") {
            self.monitor(m, out);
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

    #[test]
    fn fader_change_gives_linear_gain() {
        let mut m = Mixer::new();
        let id = m.tree().param("/ch/03/mix/fader").unwrap();
        m.set(id, Value::F(0.75), Origin::Osc(1));
        let mut out = Vec::new();
        Binder::new(40).on_change(&m, id, &mut out);
        match find(&out, |p| matches!(p, Param::Fader { ch: 2, .. })) {
            Param::Fader { gain, .. } => assert!((gain - 1.0).abs() < 0.01, "{gain}"),
            _ => unreachable!(),
        }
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
        match find(&out, |p| matches!(p, Param::Fader { ch: 0, .. })) {
            Param::Fader { gain, .. } => assert!((gain - 0.501).abs() < 0.01, "{gain}"),
            _ => unreachable!(),
        }
        assert_eq!(
            find(&out, |p| matches!(p, Param::Mute { ch: 0, .. })),
            Param::Mute { ch: 0, on: false }
        );
        let id = m.tree().param("/config/mute/1").unwrap();
        m.set(id, Value::I(1), Origin::Web);
        out.clear();
        b.on_change(&m, id, &mut out);
        assert_eq!(
            find(&out, |p| matches!(p, Param::Mute { ch: 0, .. })),
            Param::Mute { ch: 0, on: true }
        );
        assert_eq!(
            find(&out, |p| matches!(p, Param::Mute { ch: 1, .. })),
            Param::Mute { ch: 1, on: false }
        );
    }

    #[test]
    fn auxin_maps_after_channels_and_solo() {
        let mut m = Mixer::new();
        let id = m.tree().param("/auxin/02/mix/pan").unwrap();
        m.set(id, Value::F(0.0), Origin::Web);
        let mut out = Vec::new();
        Binder::new(40).on_change(&m, id, &mut out);
        assert_eq!(
            find(&out, |p| matches!(p, Param::Pan { .. })),
            Param::Pan { ch: 33, pan: -1.0 }
        );
        // With 32 inputs, aux strips map to nothing.
        out.clear();
        Binder::new(32).on_change(&m, id, &mut out);
        assert!(out.is_empty());
        let s = m.tree().param("/-stat/solosw/34").unwrap();
        m.set(s, Value::I(1), Origin::Web);
        out.clear();
        Binder::new(40).on_change(&m, s, &mut out);
        assert_eq!(out, vec![Param::Solo { ch: 33, on: true }]);
    }
}
