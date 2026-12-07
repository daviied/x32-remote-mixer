//! Mixer state. The site engine's copy is the source of truth.
//!
//! Every change carries its origin and a sequence number, so each side can skip echoes
//! of its own changes (OSC clients, web UI, remote X32 link).

pub mod persist;
pub mod scene;

use std::sync::{Arc, Mutex};

use tokio::sync::broadcast;
use x32osc::tree::NodeId;
use x32osc::{ParamId, Tree, Value};

/// Where a change came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    /// The engine itself (boot, defaults, internal logic).
    Local,
    /// An OSC app client (X32-Edit, Mixing Station), by client number.
    Osc(u32),
    Web,
    /// The remote role (real X32).
    Remote,
    /// Scene or state file load.
    Scene,
    /// SQ MixPad client.
    Sq(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub id: ParamId,
    pub value: Value,
    pub origin: Origin,
    pub seq: u64,
}

pub struct Mixer {
    tree: &'static Tree,
    values: Vec<Value>,
    seq: u64,
    tx: broadcast::Sender<Change>,
}

pub type Shared = Arc<Mutex<Mixer>>;

impl Default for Mixer {
    fn default() -> Self {
        Self::new()
    }
}

impl Mixer {
    pub fn new() -> Self {
        let tree = Tree::x32();
        let (tx, _) = broadcast::channel(16_384);
        Self {
            tree,
            values: tree.defaults(),
            seq: 0,
            tx,
        }
    }

    pub fn shared(self) -> Shared {
        Arc::new(Mutex::new(self))
    }

    pub fn tree(&self) -> &'static Tree {
        self.tree
    }

    pub fn get(&self, id: ParamId) -> &Value {
        &self.values[id as usize]
    }

    /// Value by OSC address. Panics on an unknown address (use for fixed internal paths).
    pub fn at(&self, path: &str) -> &Value {
        self.get(
            self.tree
                .param(path)
                .unwrap_or_else(|| panic!("unknown param {path}")),
        )
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Change> {
        self.tx.subscribe()
    }

    /// Sets a value (normalized to its kind). Returns the change, or `None` if nothing changed.
    pub fn set(&mut self, id: ParamId, v: Value, origin: Origin) -> Option<Change> {
        let v = self.tree.def(id).kind.normalize(v);
        if self.values[id as usize] == v {
            return None;
        }
        self.values[id as usize] = v.clone();
        self.seq += 1;
        let c = Change {
            id,
            value: v,
            origin,
            seq: self.seq,
        };
        let _ = self.tx.send(c.clone());
        Some(c)
    }

    pub fn set_path(&mut self, path: &str, v: Value, origin: Origin) -> Option<Change> {
        let id = self.tree.param(path)?;
        self.set(id, v, origin)
    }

    /// Node text ("/ch/01/mix ON -oo ...").
    pub fn node_text(&self, nid: NodeId) -> String {
        self.tree
            .format_node(nid, |p| self.values[p as usize].clone())
    }

    /// Applies one node text line. Returns (values changed, tokens rejected), or `None` for an
    /// unknown node.
    pub fn apply_line(&mut self, line: &str, origin: Origin) -> Option<(usize, usize)> {
        let (vals, bad) = self.tree.parse_node_line(line)?;
        let mut n = 0;
        for (id, v) in vals {
            n += self.set(id, v, origin).is_some() as usize;
        }
        Some((n, bad))
    }

    /// Resets every parameter to its default.
    pub fn reset(&mut self, origin: Origin) {
        for id in 0..self.values.len() as ParamId {
            let d = self.tree.def(id).default.clone();
            self.set(id, d, origin);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_normalizes() {
        let mut m = Mixer::new();
        let id = m.tree().param("/ch/01/mix/pan").unwrap();
        // 0.503 quantizes to the default 0.5: no change.
        assert!(m.set(id, Value::F(0.503), Origin::Web).is_none());
        let c = m.set(id, Value::F(0.252), Origin::Web).unwrap();
        assert_eq!(c.value, Value::F(0.25));
    }

    #[test]
    fn set_reports_changes_with_origin_and_seq() {
        let mut m = Mixer::new();
        let mut rx = m.subscribe();
        let id = m.tree().param("/ch/03/mix/fader").unwrap();
        let a = m.set(id, Value::F(0.75), Origin::Osc(7)).unwrap();
        assert!(m.set(id, Value::F(0.75), Origin::Osc(7)).is_none());
        let b = m.set(id, Value::F(0.5), Origin::Remote).unwrap();
        assert_eq!(b.seq, a.seq + 1);
        assert_eq!(rx.try_recv().unwrap().origin, Origin::Osc(7));
        assert_eq!(rx.try_recv().unwrap().origin, Origin::Remote);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn apply_line_and_node_text() {
        let mut m = Mixer::new();
        assert_eq!(
            m.apply_line("/ch/05/mix OFF +0.0 ON -20 OFF -oo", Origin::Scene),
            Some((3, 0))
        );
        let n = m.tree().node("/ch/05/mix").unwrap();
        assert_eq!(m.node_text(n), "/ch/05/mix OFF +0.0 ON -20 OFF -oo");
        assert_eq!(m.apply_line("/bogus 1", Origin::Scene), None);
    }
}
