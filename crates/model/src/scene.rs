//! X32 scene files (`.scn`): a header line and one node text line per node.
//!
//! ```text
//! #2.7# "Sunday AM" "note" %000000000 1
//! /config/chlink OFF OFF ...
//! /ch/01/config "Kick" 1 YE 1
//! ```

use std::path::{Path, PathBuf};

use x32osc::Value;

use crate::persist::atomic_write;
use crate::{Mixer, Origin};

pub const SCENES: usize = 100;

/// Nodes that a scene holds: everything except status, prefs and show data (`/-...`).
pub fn is_scene_node(path: &str) -> bool {
    !path.starts_with("/-")
}

fn clean(s: &str, max: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control() && *c != '"' && *c != '\\')
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Scene text of the current state.
pub fn write_scene(m: &Mixer, name: &str, note: &str) -> String {
    let t = m.tree();
    let mut s = format!(
        "#2.7# \"{}\" \"{}\" %000000000 1\n",
        clean(name, 32),
        clean(note, 32)
    );
    for (nid, n) in t.nodes.iter().enumerate() {
        if is_scene_node(&n.path) && !n.params.is_empty() {
            s.push_str(&m.node_text(nid as u32));
            s.push('\n');
        }
    }
    s
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneFile {
    pub name: String,
    pub note: String,
    pub lines: Vec<String>,
}

/// Parses scene text. Comment lines and blank lines are dropped.
pub fn parse_scene(text: &str) -> SceneFile {
    let mut f = SceneFile::default();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            if i == 0 {
                let q = x32osc::scale::tokenize(line);
                f.name = q.get(1).cloned().unwrap_or_default();
                f.note = q.get(2).cloned().unwrap_or_default();
            }
            continue;
        }
        if line.starts_with('/') {
            f.lines.push(line.to_string());
        }
    }
    f
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApplyStats {
    pub lines: usize,
    pub changed: usize,
    pub bad_tokens: usize,
    pub unknown_nodes: usize,
    pub skipped: usize,
}

/// Applies scene lines. `skip(path)` excludes nodes (for example input routing on the remote).
/// Only scene nodes are applied: a file can never set `/-stat` or `/-action` paths.
pub fn apply_scene(
    m: &mut Mixer,
    f: &SceneFile,
    origin: Origin,
    skip: impl Fn(&str) -> bool,
) -> ApplyStats {
    let mut st = ApplyStats::default();
    for line in &f.lines {
        st.lines += 1;
        let path = line.split_whitespace().next().unwrap_or("");
        if !is_scene_node(path) || skip(path) {
            st.skipped += 1;
            continue;
        }
        match m.apply_line(line, origin) {
            Some((c, b)) => {
                st.changed += c;
                st.bad_tokens += b;
            }
            None => st.unknown_nodes += 1,
        }
    }
    st
}

/// Scene files are Latin-1 on the X32.
pub fn decode_latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

pub fn encode_latin1(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| if (c as u32) < 256 { c as u8 } else { b'?' })
        .collect()
}

/// Scene slots 000..099 as files in one folder. Keeps `/-show/showfile/scene/NNN/*` current.
pub struct Library {
    dir: PathBuf,
}

impl Library {
    pub fn new(dir: impl Into<PathBuf>) -> anyhow::Result<Self> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path(&self, n: usize) -> PathBuf {
        self.dir.join(format!("{n:03}.scn"))
    }

    fn show_set(m: &mut Mixer, n: usize, leaf: &str, v: Value) {
        m.set_path(
            &format!("/-show/showfile/scene/{n:03}/{leaf}"),
            v,
            Origin::Local,
        );
    }

    /// Reads the folder and updates the scene names in the show nodes.
    pub fn refresh(&self, m: &mut Mixer) {
        for n in 0..SCENES {
            match std::fs::read(self.path(n)) {
                Ok(b) => {
                    let f = parse_scene(&decode_latin1(&b));
                    Self::show_set(m, n, "name", Value::S(f.name));
                    Self::show_set(m, n, "notes", Value::S(f.note));
                    Self::show_set(m, n, "hasdata", Value::I(1));
                }
                Err(_) => {
                    Self::show_set(m, n, "name", Value::S(String::new()));
                    Self::show_set(m, n, "notes", Value::S(String::new()));
                    Self::show_set(m, n, "hasdata", Value::I(0));
                }
            }
        }
    }

    pub fn save(&self, n: usize, m: &mut Mixer, name: &str, note: &str) -> anyhow::Result<()> {
        anyhow::ensure!(n < SCENES, "scene {n} out of range");
        let text = write_scene(m, name, note);
        atomic_write(&self.path(n), &encode_latin1(&text))?;
        Self::show_set(m, n, "name", Value::S(clean(name, 32)));
        Self::show_set(m, n, "notes", Value::S(clean(note, 32)));
        Self::show_set(m, n, "hasdata", Value::I(1));
        Ok(())
    }

    pub fn load(&self, n: usize, m: &mut Mixer, origin: Origin) -> anyhow::Result<ApplyStats> {
        anyhow::ensure!(n < SCENES, "scene {n} out of range");
        let b = std::fs::read(self.path(n))?;
        let st = apply_scene(m, &parse_scene(&decode_latin1(&b)), origin, |_| false);
        m.set_path("/-show/prepos/current", Value::I(n as i32), Origin::Local);
        Ok(st)
    }

    pub fn delete(&self, n: usize, m: &mut Mixer) -> anyhow::Result<()> {
        anyhow::ensure!(n < SCENES, "scene {n} out of range");
        match std::fs::remove_file(self.path(n)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Self::show_set(m, n, "name", Value::S(String::new()));
        Self::show_set(m, n, "hasdata", Value::I(0));
        Ok(())
    }

    /// Stores uploaded scene bytes in slot `n` (after a parse check).
    pub fn import(&self, n: usize, bytes: &[u8], m: &mut Mixer) -> anyhow::Result<SceneFile> {
        anyhow::ensure!(n < SCENES, "scene {n} out of range");
        let f = parse_scene(&decode_latin1(bytes));
        anyhow::ensure!(!f.lines.is_empty(), "no scene lines in the file");
        atomic_write(&self.path(n), bytes)?;
        Self::show_set(m, n, "name", Value::S(clean(&f.name, 32)));
        Self::show_set(m, n, "hasdata", Value::I(1));
        Ok(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_parse_apply_roundtrip() {
        let mut a = Mixer::new();
        a.apply_line("/ch/07/config \"Lead Vox\" 40 RD 7", Origin::Web);
        a.apply_line("/ch/07/mix ON -5.5 ON -30 OFF -oo", Origin::Web);
        a.apply_line("/bus/03/eq/2 PEQ 2k49 +4.00 1.4", Origin::Web);
        a.apply_line("/dca/2 OFF -12.0", Origin::Web);
        let text = write_scene(&a, "Sunday \"AM\"", "test");
        assert!(text.starts_with("#2.7# \"Sunday AM\" \"test\""));
        assert!(!text.contains("/-stat"));

        let f = parse_scene(&text);
        assert_eq!(f.name, "Sunday AM");
        let mut b = Mixer::new();
        let st = apply_scene(&mut b, &f, Origin::Scene, |_| false);
        assert_eq!(st.bad_tokens, 0);
        assert_eq!(st.unknown_nodes, 0);
        // Every scene param equals the source.
        for (id, p) in b.tree().params.iter().enumerate() {
            if is_scene_node(&p.path) {
                assert_eq!(b.get(id as u32), a.get(id as u32), "{}", p.path);
            }
        }
    }

    #[test]
    fn scene_cannot_touch_status_or_skipped_nodes() {
        let mut m = Mixer::new();
        let f = parse_scene("#2.7# \"x\"\n/-stat/solosw/01 ON\n/ch/01/mix OFF -oo ON +0 OFF -oo\n/headamp/000 +20.0 ON\n");
        let st = apply_scene(&mut m, &f, Origin::Scene, |p| p.starts_with("/headamp"));
        assert_eq!(st.skipped, 2);
        assert_eq!(m.at("/-stat/solosw/01"), &Value::I(0));
        assert_eq!(m.at("/ch/01/mix/on"), &Value::I(0));
        assert_eq!(m.at("/headamp/000/phantom"), &Value::I(0));
    }

    #[test]
    fn library_save_load_delete() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path()).unwrap();
        let mut m = Mixer::new();
        m.apply_line("/ch/01/mix ON +0.0 ON +0 OFF -oo", Origin::Web);
        lib.save(5, &mut m, "Walk In", "").unwrap();
        assert_eq!(
            m.at("/-show/showfile/scene/005/name"),
            &Value::S("Walk In".into())
        );
        m.apply_line("/ch/01/mix OFF -oo ON +0 OFF -oo", Origin::Web);
        let st = lib.load(5, &mut m, Origin::Scene).unwrap();
        assert!(st.changed >= 2);
        assert_eq!(m.at("/ch/01/mix/on"), &Value::I(1));
        assert_eq!(m.at("/-show/prepos/current"), &Value::I(5));

        let mut fresh = Mixer::new();
        lib.refresh(&mut fresh);
        assert_eq!(fresh.at("/-show/showfile/scene/005/hasdata"), &Value::I(1));
        lib.delete(5, &mut fresh).unwrap();
        assert_eq!(fresh.at("/-show/showfile/scene/005/hasdata"), &Value::I(0));
        assert!(lib.load(5, &mut m, Origin::Scene).is_err());
    }

    #[test]
    fn latin1() {
        assert_eq!(decode_latin1(&encode_latin1("Café")), "Café");
    }
}
