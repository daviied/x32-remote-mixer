//! SQ MIDI parameter numbers <-> X32 model paths.
//!
//! Parameter numbers come from the reference tables of the published A&H "SQ MIDI
//! Protocol" document. Mapping (see `docs/sq-mapping.md`):
//! SQ input 1-32 -> /ch/01-32, input 33-40 -> /auxin/01-08; SQ aux 1-12 -> /bus/01-12;
//! SQ FX send 1-4 -> /bus/13-16; SQ matrix 1-3 -> /mtx/01-03; LR -> /main/st;
//! DCA 1-8 -> /dca/1-8; mute group 1-6 -> /config/mute/1-6. Anything else is not mapped.
//! Only paths that exist in the X32 tree are kept (send pan: odd sends only).

use std::collections::HashMap;

use x32osc::{ParamId, Tree, Value};

use crate::nrpn::param as p;

/// SQ value type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqKind {
    /// Level, "linear taper" NRPN fader law: 0 = -inf, 15196 = 0 dB, 118.7 steps per dB.
    Level,
    /// Mute (1 = muted). Maps to an X32 `on` (1 = not muted).
    Mute,
    /// Pan / balance 0..16383 (8192 = center).
    Pan,
    /// Assign or send on (1 = on).
    Bool,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub param: u16,
    pub path: String,
    pub id: ParamId,
    pub kind: SqKind,
}

pub struct Map {
    tree: &'static Tree,
    entries: Vec<Entry>,
    by_param: HashMap<u16, usize>,
    by_id: HashMap<ParamId, usize>,
}

const ZERO_DB: f32 = 15196.0;
const PER_DB: f32 = 118.7;

const N_IN: u16 = 40;
const N_AUX: u16 = 12;
const N_FXS: u16 = 4;
const N_MTX: u16 = 3;

fn input_path(i: u16) -> String {
    if i < 32 {
        format!("/ch/{:02}", i + 1)
    } else {
        format!("/auxin/{:02}", i - 31)
    }
}

/// (parameter, X32 path, kind) for every mapped SQ control.
fn table() -> Vec<(u16, String, SqKind)> {
    use SqKind::*;
    let mut t = Vec::new();
    for i in 0..N_IN {
        let b = input_path(i);
        t.push((p(0x40, 0) + i, format!("{b}/mix/fader"), Level));
        t.push((p(0, 0) + i, format!("{b}/mix/on"), Mute));
        t.push((p(0x50, 0) + i, format!("{b}/mix/pan"), Pan));
        t.push((p(0x60, 0) + i, format!("{b}/mix/st"), Bool));
        for a in 0..N_AUX {
            let s = format!("{b}/mix/{:02}", a + 1);
            t.push((p(0x40, 0x44) + i * 12 + a, format!("{s}/level"), Level));
            t.push((p(0x60, 0x44) + i * 12 + a, format!("{s}/on"), Bool));
            t.push((p(0x50, 0x44) + i * 12 + a, format!("{s}/pan"), Pan));
        }
        for x in 0..N_FXS {
            let s = format!("{b}/mix/{:02}", 13 + x);
            t.push((p(0x4C, 0x14) + i * 4 + x, format!("{s}/level"), Level));
            t.push((p(0x6C, 0x14) + i * 4 + x, format!("{s}/on"), Bool));
        }
    }
    for a in 0..N_AUX {
        let b = format!("/bus/{:02}", a + 1);
        t.push((p(0x4F, 0x01) + a, format!("{b}/mix/fader"), Level));
        t.push((p(0, 0x45) + a, format!("{b}/mix/on"), Mute));
        t.push((p(0x5F, 0x01) + a, format!("{b}/mix/pan"), Pan));
        for m in 0..N_MTX {
            let s = format!("{b}/mix/{:02}", m + 1);
            t.push((p(0x4E, 0x27) + a * 3 + m, format!("{s}/level"), Level));
            t.push((p(0x6E, 0x27) + a * 3 + m, format!("{s}/on"), Bool));
            t.push((p(0x5E, 0x27) + a * 3 + m, format!("{s}/pan"), Pan));
        }
    }
    for x in 0..N_FXS {
        let b = format!("/bus/{:02}", 13 + x);
        t.push((p(0x4F, 0x0D) + x, format!("{b}/mix/fader"), Level));
        t.push((p(0, 0x51) + x, format!("{b}/mix/on"), Mute));
    }
    for m in 0..N_MTX {
        let b = format!("/mtx/{:02}", m + 1);
        t.push((p(0x4F, 0x11) + m, format!("{b}/mix/fader"), Level));
        t.push((p(0, 0x55) + m, format!("{b}/mix/on"), Mute));
    }
    t.push((p(0x4F, 0), "/main/st/mix/fader".into(), Level));
    t.push((p(0, 0x44), "/main/st/mix/on".into(), Mute));
    t.push((p(0x5F, 0), "/main/st/mix/pan".into(), Pan));
    for m in 0..N_MTX {
        let s = format!("/main/st/mix/{:02}", m + 1);
        t.push((p(0x4E, 0x24) + m, format!("{s}/level"), Level));
        t.push((p(0x6E, 0x24) + m, format!("{s}/on"), Bool));
        t.push((p(0x5E, 0x24) + m, format!("{s}/pan"), Pan));
    }
    for d in 0..8 {
        t.push((p(0x4F, 0x20) + d, format!("/dca/{}/fader", d + 1), Level));
        t.push((p(2, 0) + d, format!("/dca/{}/on", d + 1), Mute));
    }
    for g in 0..6 {
        t.push((p(4, 0) + g, format!("/config/mute/{}", g + 1), Bool));
    }
    t
}

impl Default for Map {
    fn default() -> Self {
        Self::new()
    }
}

impl Map {
    pub fn new() -> Self {
        let tree = Tree::x32();
        let mut m = Self {
            tree,
            entries: Vec::new(),
            by_param: HashMap::new(),
            by_id: HashMap::new(),
        };
        for (param, path, kind) in table() {
            let Some(id) = tree.param(&path) else {
                continue;
            };
            let k = m.entries.len();
            m.by_param.insert(param, k);
            m.by_id.insert(id, k);
            m.entries.push(Entry {
                param,
                path,
                id,
                kind,
            });
        }
        m
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn by_param(&self, p: u16) -> Option<&Entry> {
        self.by_param.get(&p).map(|&k| &self.entries[k])
    }

    pub fn by_id(&self, id: ParamId) -> Option<&Entry> {
        self.by_id.get(&id).map(|&k| &self.entries[k])
    }

    /// SQ 14-bit value -> X32 value for the entry's path.
    pub fn to_x32(&self, e: &Entry, v: u16) -> Value {
        let kind = &self.tree.def(e.id).kind;
        match e.kind {
            SqKind::Level => {
                let db = if v == 0 {
                    -200.0
                } else {
                    (v as f32 - ZERO_DB) / PER_DB
                };
                Value::F(kind.from_real(db))
            }
            SqKind::Pan => Value::F(kind.from_real(-100.0 + 200.0 * v.min(16383) as f32 / 16383.0)),
            SqKind::Mute => Value::I(i32::from(v == 0)),
            SqKind::Bool => Value::I(i32::from(v != 0)),
        }
    }

    /// X32 value -> SQ 14-bit value.
    pub fn to_sq(&self, e: &Entry, v: &Value) -> u16 {
        let kind = &self.tree.def(e.id).kind;
        match e.kind {
            SqKind::Level => {
                let db = kind.to_real(v.as_f32());
                if !db.is_finite() || db <= -89.9 {
                    0
                } else {
                    (ZERO_DB + PER_DB * db).round().clamp(1.0, 16383.0) as u16
                }
            }
            SqKind::Pan => {
                let r = kind.to_real(v.as_f32());
                ((r + 100.0) / 200.0 * 16383.0).round().clamp(0.0, 16383.0) as u16
            }
            SqKind::Mute => u16::from(v.as_i32() == 0),
            SqKind::Bool => u16::from(v.as_i32() != 0),
        }
    }

    /// Increment / decrement: level 1 dB, pan 1/32 of the range, switches toggle.
    pub fn step(&self, e: &Entry, cur: &Value, up: bool) -> Value {
        let v = self.to_sq(e, cur) as i32;
        let n = match e.kind {
            SqKind::Level => {
                if v == 0 && up {
                    // From -inf, step to -80 dB.
                    (ZERO_DB - 80.0 * PER_DB) as i32
                } else {
                    v + if up { PER_DB as i32 } else { -(PER_DB as i32) }
                }
            }
            SqKind::Pan => v + if up { 512 } else { -512 },
            SqKind::Mute | SqKind::Bool => i32::from(v == 0),
        };
        self.to_x32(e, n.clamp(0, 16383) as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_mapping_and_tree_paths() {
        let m = Map::new();
        let e = m.by_param(p(0x40, 0)).unwrap();
        assert_eq!(e.path, "/ch/01/mix/fader");
        assert_eq!(
            m.by_param(p(0x40, 0) + 32).unwrap().path,
            "/auxin/01/mix/fader"
        );
        assert_eq!(m.by_param(p(0x4F, 0x0D)).unwrap().path, "/bus/13/mix/fader");
        assert_eq!(
            m.by_param(p(0x6C, 0x14) + 4 + 3).unwrap().path,
            "/ch/02/mix/16/on"
        );
        // Even send pans do not exist on the X32: not mapped.
        assert!(m.by_param(p(0x50, 0x44) + 1).is_none());
        assert!(m.by_param(p(0x50, 0x44)).is_some());
        // Every entry resolves both ways.
        for e in m.entries() {
            assert_eq!(m.by_id(e.id).unwrap().param, e.param);
        }
        assert!(m.entries().len() > 1000);
    }

    #[test]
    fn level_pan_mute_conversions() {
        let m = Map::new();
        let f = m.by_param(p(0x40, 0)).unwrap();
        let x = m.to_x32(f, 15196);
        assert!((x.as_f32() - 0.75).abs() < 1e-3, "{x:?}");
        // X32 faders have 1024 steps: a round trip may move by a few SQ steps.
        assert!((m.to_sq(f, &x) as i32 - 15196).abs() <= 6);
        assert_eq!(m.to_sq(f, &Value::F(0.0)), 0);
        assert_eq!(m.to_x32(f, 0).as_f32(), 0.0);
        // -10 dB both ways.
        let v = (15196.0 - 1187.0) as u16;
        assert!((m.to_sq(f, &m.to_x32(f, v)) as i32 - v as i32).abs() <= 6);
        let mute = m.by_param(p(0, 0)).unwrap();
        assert_eq!(m.to_x32(mute, 1), Value::I(0));
        assert_eq!(m.to_sq(mute, &Value::I(1)), 0);
        let pan = m.by_param(p(0x50, 0)).unwrap();
        assert_eq!(m.to_sq(pan, &m.to_x32(pan, 8192)), 8192);
        assert!(m.to_sq(pan, &m.to_x32(pan, 0)) <= 1);
        // Steps.
        let up = m.step(f, &x, true);
        assert!((m.to_sq(f, &up) as i32 - (15196 + 118)).abs() <= 8);
        assert_eq!(m.step(mute, &Value::I(1), true), Value::I(0));
    }
}
