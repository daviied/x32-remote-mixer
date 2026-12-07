//! The X32 parameter tree.
//!
//! A *node* is a group of leaves that one `/node` request returns and one scene line holds,
//! for example `/ch/01/mix` = `on fader st pan mono mlevel`. A *param* is one leaf with an OSC
//! address, for example `/ch/01/mix/fader`.
//!
//! Ranges, steps and enum names follow the protocol document (firmware 4.x). Items marked
//! "verify" in comments must be checked against a real X32 / X32-Edit in Phase 3.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::scale::{tokenize, Fmt, Kind, Value};

pub type ParamId = u32;
pub type NodeId = u32;

#[derive(Clone, Debug)]
pub struct ParamDef {
    /// Full OSC address, for example "/ch/01/mix/fader".
    pub path: String,
    pub kind: Kind,
    pub default: Value,
    pub node: NodeId,
}

#[derive(Clone, Debug)]
pub struct NodeDef {
    /// Full address, for example "/ch/01/mix".
    pub path: String,
    pub params: Vec<ParamId>,
}

#[derive(Debug)]
pub struct Tree {
    pub params: Vec<ParamDef>,
    pub nodes: Vec<NodeDef>,
    by_path: HashMap<String, ParamId>,
    node_by_path: HashMap<String, NodeId>,
}

// ---- kinds -------------------------------------------------------------------------------

pub const FADER: Kind = Kind::Fader { steps: 1024 };
pub const LEVEL: Kind = Kind::Fader { steps: 161 };
pub const ON: Kind = Kind::Bool;
pub const PAN: Kind = Kind::Lin {
    min: -100.0,
    max: 100.0,
    steps: 101,
    fmt: Fmt::Signed(0),
};
pub const FREQ: Kind = Kind::Log {
    min: 20.0,
    max: 20000.0,
    steps: 201,
    fmt: Fmt::Freq,
};
pub const HPF: Kind = Kind::Log {
    min: 20.0,
    max: 400.0,
    steps: 101,
    fmt: Fmt::Dec(0),
};
pub const EQ_GAIN: Kind = Kind::Lin {
    min: -15.0,
    max: 15.0,
    steps: 121,
    fmt: Fmt::Signed(2),
};
pub const EQ_Q: Kind = Kind::Log {
    min: 10.0,
    max: 0.3,
    steps: 72,
    fmt: Fmt::Dec(1),
};
pub const TRIM: Kind = Kind::Lin {
    min: -18.0,
    max: 18.0,
    steps: 145,
    fmt: Fmt::Signed(1),
};
pub const DELAY_MS: Kind = Kind::Lin {
    min: 0.3,
    max: 500.0,
    steps: 4998,
    fmt: Fmt::Dec(1),
};
pub const GATE_THR: Kind = Kind::Lin {
    min: -80.0,
    max: 0.0,
    steps: 161,
    fmt: Fmt::Dec(1),
};
pub const GATE_RANGE: Kind = Kind::Lin {
    min: 3.0,
    max: 60.0,
    steps: 58,
    fmt: Fmt::Dec(1),
};
pub const ATTACK: Kind = Kind::Lin {
    min: 0.0,
    max: 120.0,
    steps: 121,
    fmt: Fmt::Dec(0),
};
pub const HOLD: Kind = Kind::Log {
    min: 0.02,
    max: 2000.0,
    steps: 101,
    fmt: Fmt::Sig,
};
pub const RELEASE: Kind = Kind::Log {
    min: 5.0,
    max: 4000.0,
    steps: 101,
    fmt: Fmt::Sig,
};
pub const DYN_THR: Kind = Kind::Lin {
    min: -60.0,
    max: 0.0,
    steps: 121,
    fmt: Fmt::Dec(1),
};
pub const KNEE: Kind = Kind::Lin {
    min: 0.0,
    max: 5.0,
    steps: 6,
    fmt: Fmt::Dec(0),
};
pub const MGAIN: Kind = Kind::Lin {
    min: 0.0,
    max: 24.0,
    steps: 49,
    fmt: Fmt::Dec(1),
};
pub const DYN_MIX: Kind = Kind::Lin {
    min: 0.0,
    max: 100.0,
    steps: 21,
    fmt: Fmt::Dec(0),
};
pub const HEADAMP: Kind = Kind::Lin {
    min: -12.0,
    max: 60.0,
    steps: 145,
    fmt: Fmt::Signed(1),
};
pub const WEIGHT: Kind = Kind::Lin {
    min: -12.0,
    max: 12.0,
    steps: 49,
    fmt: Fmt::Signed(1),
};
pub const DIM_ATT: Kind = Kind::Lin {
    min: -40.0,
    max: 0.0,
    steps: 41,
    fmt: Fmt::Dec(0),
};
pub const SRC_TRIM: Kind = Kind::Lin {
    min: -18.0,
    max: 18.0,
    steps: 73,
    fmt: Fmt::Signed(1),
};
/// FX parameters: raw 0..1 until the per-FX tables exist (Phase 9).
pub const FX_PAR: Kind = Kind::Lin {
    min: 0.0,
    max: 1.0,
    steps: 0,
    fmt: Fmt::Dec(4),
};

pub const COLORS: &[&str] = &[
    "OFF", "RD", "GN", "YE", "BL", "MG", "CY", "WH", "OFFi", "RDi", "GNi", "YEi", "BLi", "MGi",
    "CYi", "WHi",
];
pub const HP_SLOPE: &[&str] = &["12", "18", "24"];
pub const GATE_MODE: &[&str] = &["EXP2", "EXP3", "EXP4", "GATE", "DUCK"];
pub const FILTER_TYPE: &[&str] = &[
    "LC6", "LC12", "HC6", "HC12", "1.0", "2.0", "3.0", "5.0", "10.0",
];
pub const DYN_MODE: &[&str] = &["COMP", "EXP"];
pub const DYN_DET: &[&str] = &["PEAK", "RMS"];
pub const DYN_ENV: &[&str] = &["LIN", "LOG"];
pub const RATIO: &[&str] = &[
    "1.1", "1.3", "1.5", "2.0", "2.5", "3.0", "4.0", "5.0", "7.0", "10", "20", "100",
];
pub const PRE_POST: &[&str] = &["PRE", "POST"];
pub const INSERT_SEL: &[&str] = &[
    "OFF", "FX1L", "FX1R", "FX2L", "FX2R", "FX3L", "FX3R", "FX4L", "FX4R", "FX5L", "FX5R", "FX6L",
    "FX6R", "FX7L", "FX7R", "FX8L", "FX8R", "AUX1", "AUX2", "AUX3", "AUX4", "AUX5", "AUX6",
];
pub const EQ_TYPE: &[&str] = &["LCut", "LShv", "PEQ", "VEQ", "HShv", "HCut"];
pub const SEND_TYPE: &[&str] = &["IN/LC", "<-EQ", "EQ->", "PRE", "POST", "GRP"];
pub const MTX_SEND_TYPE: &[&str] = &["IN/LC", "<-EQ", "EQ->", "PRE", "POST"];
pub const AUTOMIX_GROUP: &[&str] = &["OFF", "X", "Y"];
pub const OUT_POS: &[&str] = &[
    "IN/LC", "IN/LC+M", "<-EQ", "<-EQ+M", "EQ->", "EQ->+M", "PRE", "PRE+M", "POST",
];
pub const MONO_MODE: &[&str] = &["LR+M", "LCR"];
pub const SOLO_SOURCE: &[&str] = &["OFF", "LR", "LR+C", "LRPFL", "LRAFL", "AUX56", "AUX78"];
pub const SOLO_MODE: &[&str] = &["PFL", "AFL"];
pub const OSC_TYPE: &[&str] = &["SINE", "PINK", "WHITE"];
pub const OSC_FSEL: &[&str] = &["F1", "F2"];
pub const TALK_SRC: &[&str] = &["INT", "EXT"];
pub const FX_SOURCE: &[&str] = &[
    "INS", "MIX1", "MIX2", "MIX3", "MIX4", "MIX5", "MIX6", "MIX7", "MIX8", "MIX9", "MIX10",
    "MIX11", "MIX12", "MIX13", "MIX14", "MIX15", "MIX16", "M/C",
];
// verify: order of the FX type list against X32-Edit.
pub const FX_TYPE: &[&str] = &[
    "HALL", "AMBI", "RPLT", "ROOM", "CHAM", "PLAT", "VREV", "VRM", "GATE", "RVRS", "DLY", "3TAP",
    "4TAP", "CRS", "FLNG", "PHAS", "DIMC", "FILT", "ROTA", "PAN", "SUB", "D/RV", "CR/R", "FL/R",
    "D/CR", "D/FL", "MODD", "GEQ2", "GEQ", "TEQ2", "TEQ", "DES2", "DES", "P1A", "P1A2", "PQ5",
    "PQ5S", "WAVD", "LIM", "CMB", "CMB2", "FAC", "FAC1M", "FAC2", "LEC", "LEC2", "ULC", "ULC2",
    "ENH2", "ENH", "EXC2", "EXC", "IMG", "EDI", "SON", "AMP2", "AMP", "DRV2", "DRV", "PIT2", "PIT",
];

/// Solo switch index (1-based, /-stat/solosw/NN) of each strip.
pub mod solo {
    pub const CH: u32 = 1; // 01..32
    pub const AUX: u32 = 33; // 33..40
    pub const FXRTN: u32 = 41; // 41..48
    pub const BUS: u32 = 49; // 49..64
    pub const MTX: u32 = 65; // 65..70
    pub const MAIN_ST: u32 = 71;
    pub const MAIN_M: u32 = 72;
    pub const DCA: u32 = 73; // 73..80
}

// ---- builder -----------------------------------------------------------------------------

struct B {
    t: Tree,
}

type Leaf = (&'static str, Kind, Value);

fn f(kind: Kind, real: f32) -> Value {
    Value::F(kind.from_real(real))
}
fn i(v: i32) -> Value {
    Value::I(v)
}
fn s() -> Value {
    Value::S(String::new())
}
fn idx(list: &[&str], name: &str) -> Value {
    Value::I(
        list.iter()
            .position(|n| *n == name)
            .expect("default enum name") as i32,
    )
}

impl B {
    fn node(&mut self, path: String, leaves: &[Leaf]) {
        let nid = self.t.nodes.len() as NodeId;
        let mut params = Vec::with_capacity(leaves.len());
        for (name, kind, default) in leaves {
            let p = if name.is_empty() {
                path.clone()
            } else {
                format!("{path}/{name}")
            };
            let id = self.t.params.len() as ParamId;
            assert!(
                self.t.by_path.insert(p.clone(), id).is_none(),
                "duplicate {p}"
            );
            self.t.params.push(ParamDef {
                path: p,
                kind: *kind,
                default: kind.normalize(default.clone()),
                node: nid,
            });
            params.push(id);
        }
        self.t.node_by_path.insert(path.clone(), nid);
        self.t.nodes.push(NodeDef { path, params });
    }

    fn config(&mut self, p: &str, color: &str, source: Option<i32>) {
        let mut l: Vec<Leaf> = vec![
            ("name", Kind::Str { max: 12 }, s()),
            ("icon", Kind::Int { min: 1, max: 74 }, i(1)),
        ];
        l.push(("color", Kind::Enum(COLORS), idx(COLORS, color)));
        if let Some(src) = source {
            l.push(("source", Kind::Int { min: 0, max: 64 }, i(src)));
        }
        self.node(format!("{p}/config"), &l);
    }

    fn filter(&mut self, p: &str) {
        self.node(
            format!("{p}/filter"),
            &[
                ("on", ON, i(0)),
                ("type", Kind::Enum(FILTER_TYPE), idx(FILTER_TYPE, "3.0")),
                ("f", FREQ, f(FREQ, 1000.0)),
            ],
        );
    }

    fn gate(&mut self, p: &str) {
        let g = format!("{p}/gate");
        self.node(
            g.clone(),
            &[
                ("on", ON, i(0)),
                ("mode", Kind::Enum(GATE_MODE), idx(GATE_MODE, "GATE")),
                ("thr", GATE_THR, f(GATE_THR, -80.0)),
                ("range", GATE_RANGE, f(GATE_RANGE, 60.0)),
                ("attack", ATTACK, f(ATTACK, 0.0)),
                ("hold", HOLD, f(HOLD, 50.0)),
                ("release", RELEASE, f(RELEASE, 200.0)),
                ("keysrc", Kind::Int { min: 0, max: 64 }, i(0)),
            ],
        );
        self.filter(&g);
    }

    fn dyn_(&mut self, p: &str) {
        let d = format!("{p}/dyn");
        self.node(
            d.clone(),
            &[
                ("on", ON, i(0)),
                ("mode", Kind::Enum(DYN_MODE), i(0)),
                ("det", Kind::Enum(DYN_DET), i(0)),
                ("env", Kind::Enum(DYN_ENV), i(1)),
                ("thr", DYN_THR, f(DYN_THR, 0.0)),
                ("ratio", Kind::Enum(RATIO), idx(RATIO, "4.0")),
                ("knee", KNEE, f(KNEE, 2.0)),
                ("mgain", MGAIN, f(MGAIN, 0.0)),
                ("attack", ATTACK, f(ATTACK, 10.0)),
                ("hold", HOLD, f(HOLD, 10.0)),
                ("release", RELEASE, f(RELEASE, 151.0)),
                ("pos", Kind::Enum(PRE_POST), i(1)),
                ("keysrc", Kind::Int { min: 0, max: 64 }, i(0)),
                ("mix", DYN_MIX, f(DYN_MIX, 100.0)),
                ("auto", ON, i(0)),
            ],
        );
        self.filter(&d);
    }

    fn insert(&mut self, p: &str) {
        self.node(
            format!("{p}/insert"),
            &[
                ("on", ON, i(0)),
                ("pos", Kind::Enum(PRE_POST), i(1)),
                ("sel", Kind::Enum(INSERT_SEL), i(0)),
            ],
        );
    }

    fn eq(&mut self, p: &str, bands: usize) {
        self.node(format!("{p}/eq"), &[("on", ON, i(1))]);
        let freqs: &[f32] = if bands == 4 {
            &[124.7, 496.6, 1970.0, 10020.0]
        } else {
            &[124.7, 496.6, 1000.0, 1970.0, 5020.0, 10020.0]
        };
        for (b, &fr) in freqs.iter().enumerate() {
            let t = if b == 0 {
                "LShv"
            } else if b == bands - 1 {
                "HShv"
            } else {
                "PEQ"
            };
            self.node(
                format!("{p}/eq/{}", b + 1),
                &[
                    ("type", Kind::Enum(EQ_TYPE), idx(EQ_TYPE, t)),
                    ("f", FREQ, f(FREQ, fr)),
                    ("g", EQ_GAIN, f(EQ_GAIN, 0.0)),
                    ("q", EQ_Q, f(EQ_Q, 2.0)),
                ],
            );
        }
    }

    /// Input-strip mix: on, fader, st, pan, mono, mlevel + 16 bus sends.
    fn in_mix(&mut self, p: &str) {
        let m = format!("{p}/mix");
        self.node(
            m.clone(),
            &[
                ("on", ON, i(1)),
                ("fader", FADER, Value::F(0.0)),
                ("st", ON, i(1)),
                ("pan", PAN, f(PAN, 0.0)),
                ("mono", ON, i(0)),
                ("mlevel", LEVEL, Value::F(0.0)),
            ],
        );
        for s_ in 1..=16 {
            let mut l: Vec<Leaf> = vec![("on", ON, i(1)), ("level", LEVEL, Value::F(0.0))];
            if s_ % 2 == 1 {
                l.push(("pan", PAN, f(PAN, 0.0)));
                l.push(("type", Kind::Enum(SEND_TYPE), idx(SEND_TYPE, "POST")));
                l.push(("panFollow", ON, i(0)));
            }
            self.node(format!("{m}/{s_:02}"), &l);
        }
    }

    /// Matrix sends of a bus or main: 6 sends.
    fn mtx_sends(&mut self, m: &str) {
        for s_ in 1..=6 {
            let mut l: Vec<Leaf> = vec![("on", ON, i(1)), ("level", LEVEL, Value::F(0.0))];
            if s_ % 2 == 1 {
                l.push(("pan", PAN, f(PAN, 0.0)));
                l.push((
                    "type",
                    Kind::Enum(MTX_SEND_TYPE),
                    idx(MTX_SEND_TYPE, "POST"),
                ));
            }
            self.node(format!("{m}/{s_:02}"), &l);
        }
    }

    fn grp(&mut self, p: &str) {
        self.node(
            format!("{p}/grp"),
            &[
                ("dca", Kind::Bits { n: 8 }, i(0)),
                ("mute", Kind::Bits { n: 6 }, i(0)),
            ],
        );
    }

    fn out(&mut self, p: String, src: i32, delay: bool) {
        self.node(
            p.clone(),
            &[
                ("src", Kind::Int { min: 0, max: 76 }, i(src)),
                ("pos", Kind::Enum(OUT_POS), idx(OUT_POS, "POST")),
                ("invert", ON, i(0)),
            ],
        );
        if delay {
            self.node(
                format!("{p}/delay"),
                &[("on", ON, i(0)), ("time", DELAY_MS, f(DELAY_MS, 0.3))],
            );
        }
    }
}

fn build() -> Tree {
    let mut b = B {
        t: Tree {
            params: Vec::new(),
            nodes: Vec::new(),
            by_path: HashMap::new(),
            node_by_path: HashMap::new(),
        },
    };

    // /config
    let links = |n: usize| -> Vec<String> {
        (0..n)
            .map(|k| format!("{}-{}", 2 * k + 1, 2 * k + 2))
            .collect()
    };
    for (name, n) in [
        ("chlink", 16),
        ("auxlink", 4),
        ("fxlink", 4),
        ("buslink", 8),
        ("mtxlink", 3),
    ] {
        let names = links(n);
        let leaves: Vec<Leaf> = names
            .iter()
            .map(|s| (&*Box::leak(s.clone().into_boxed_str()), ON, i(0)))
            .collect();
        b.node(format!("/config/{name}"), &leaves);
    }
    let mutes: Vec<Leaf> = (1..=6)
        .map(|k| (&*Box::leak(k.to_string().into_boxed_str()), ON, i(0)))
        .collect();
    b.node("/config/mute".into(), &mutes);
    b.node(
        "/config/linkcfg".into(),
        &[
            ("hadly", ON, i(0)),
            ("eq", ON, i(0)),
            ("dyn", ON, i(0)),
            ("fdrmute", ON, i(0)),
        ],
    );
    b.node(
        "/config/mono".into(),
        &[("mode", Kind::Enum(MONO_MODE), i(0)), ("link", ON, i(0))],
    );
    b.node(
        "/config/solo".into(),
        &[
            ("level", LEVEL, f(LEVEL, 0.0)),
            ("source", Kind::Enum(SOLO_SOURCE), idx(SOLO_SOURCE, "LR")),
            ("sourcetrim", SRC_TRIM, f(SRC_TRIM, 0.0)),
            ("chmode", Kind::Enum(SOLO_MODE), i(0)),
            ("busmode", Kind::Enum(SOLO_MODE), i(1)),
            ("dcamode", Kind::Enum(SOLO_MODE), i(1)),
            ("exclusive", ON, i(0)),
            ("followsel", ON, i(0)),
            ("followsolo", ON, i(0)),
            ("dimatt", DIM_ATT, f(DIM_ATT, -20.0)),
            ("dim", ON, i(0)),
            ("mono", ON, i(0)),
            ("delay", ON, i(0)),
            ("delaytime", DELAY_MS, f(DELAY_MS, 0.3)),
            ("masterctrl", ON, i(0)),
            ("mute", ON, i(0)),
            ("dimpfl", ON, i(0)),
        ],
    );
    b.node(
        "/config/talk".into(),
        &[("enable", ON, i(0)), ("source", Kind::Enum(TALK_SRC), i(0))],
    );
    for t in ["A", "B"] {
        b.node(
            format!("/config/talk/{t}"),
            &[
                ("level", LEVEL, Value::F(0.0)),
                ("dim", ON, i(1)),
                ("latch", ON, i(0)),
                ("destmap", Kind::Bits { n: 18 }, i(0)),
            ],
        );
    }
    b.node(
        "/config/osc".into(),
        &[
            ("level", LEVEL, f(LEVEL, -20.0)),
            ("f1", FREQ, f(FREQ, 1000.0)),
            ("f2", FREQ, f(FREQ, 100.0)),
            ("fsel", Kind::Enum(OSC_FSEL), i(0)),
            ("type", Kind::Enum(OSC_TYPE), i(0)),
            ("dest", Kind::Int { min: 0, max: 25 }, i(0)),
        ],
    );

    // Input channels, aux inputs, FX returns
    for c in 1..=32 {
        let p = format!("/ch/{c:02}");
        b.config(&p, "YE", Some(c));
        b.node(
            format!("{p}/delay"),
            &[("on", ON, i(0)), ("time", DELAY_MS, f(DELAY_MS, 0.3))],
        );
        b.node(
            format!("{p}/preamp"),
            &[
                ("trim", TRIM, f(TRIM, 0.0)),
                ("invert", ON, i(0)),
                ("hpon", ON, i(0)),
                ("hpslope", Kind::Enum(HP_SLOPE), i(0)),
                ("hpf", HPF, f(HPF, 100.0)),
            ],
        );
        b.gate(&p);
        b.dyn_(&p);
        b.insert(&p);
        b.eq(&p, 4);
        b.in_mix(&p);
        b.grp(&p);
        b.node(
            format!("{p}/automix"),
            &[
                ("group", Kind::Enum(AUTOMIX_GROUP), i(0)),
                ("weight", WEIGHT, f(WEIGHT, 0.0)),
            ],
        );
    }
    for c in 1..=8 {
        let p = format!("/auxin/{c:02}");
        b.config(&p, "GN", Some(32 + c));
        b.node(
            format!("{p}/preamp"),
            &[("trim", TRIM, f(TRIM, 0.0)), ("invert", ON, i(0))],
        );
        b.eq(&p, 4);
        b.in_mix(&p);
        b.grp(&p);
    }
    for c in 1..=8 {
        let p = format!("/fxrtn/{c:02}");
        b.config(&p, "MG", None);
        b.eq(&p, 4);
        b.in_mix(&p);
        b.grp(&p);
    }

    // Buses, matrices, main
    for c in 1..=16 {
        let p = format!("/bus/{c:02}");
        b.config(&p, "CY", None);
        b.dyn_(&p);
        b.insert(&p);
        b.eq(&p, 6);
        let m = format!("{p}/mix");
        b.node(
            m.clone(),
            &[
                ("on", ON, i(1)),
                ("fader", FADER, Value::F(0.0)),
                ("st", ON, i(0)),
                ("pan", PAN, f(PAN, 0.0)),
                ("mono", ON, i(0)),
                ("mlevel", LEVEL, Value::F(0.0)),
            ],
        );
        b.mtx_sends(&m);
        b.grp(&p);
    }
    for c in 1..=6 {
        let p = format!("/mtx/{c:02}");
        b.config(&p, "WH", None);
        b.node(format!("{p}/preamp"), &[("invert", ON, i(0))]);
        b.dyn_(&p);
        b.insert(&p);
        b.eq(&p, 6);
        b.node(
            format!("{p}/mix"),
            &[("on", ON, i(1)), ("fader", FADER, Value::F(0.0))],
        );
    }
    for (p, color) in [("/main/st", "WH"), ("/main/m", "WH")] {
        b.config(p, color, None);
        b.dyn_(p);
        b.insert(p);
        b.eq(p, 6);
        let m = format!("{p}/mix");
        if p == "/main/st" {
            b.node(
                m.clone(),
                &[
                    ("on", ON, i(1)),
                    ("fader", FADER, Value::F(0.0)),
                    ("pan", PAN, f(PAN, 0.0)),
                ],
            );
        } else {
            b.node(
                m.clone(),
                &[("on", ON, i(1)), ("fader", FADER, Value::F(0.0))],
            );
        }
        b.mtx_sends(&m);
    }

    // DCAs
    for d in 1..=8 {
        let p = format!("/dca/{d}");
        b.node(
            p.clone(),
            &[("on", ON, i(1)), ("fader", FADER, f(FADER, 0.0))],
        );
        b.config(&p, "OFF", None);
    }

    // FX
    for x in 1..=8 {
        let p = format!("/fx/{x}");
        b.node(
            p.clone(),
            &[(
                "type",
                Kind::Enum(FX_TYPE),
                i(if x <= 4 {
                    0
                } else {
                    idx(FX_TYPE, "GEQ2").as_i32()
                }),
            )],
        );
        if x <= 4 {
            b.node(
                format!("{p}/source"),
                &[
                    ("l", Kind::Enum(FX_SOURCE), i(x * 2 - 1)),
                    ("r", Kind::Enum(FX_SOURCE), i(x * 2)),
                ],
            );
        }
        let names: Vec<&'static str> = (1..=64)
            .map(|k| &*Box::leak(format!("{k:02}").into_boxed_str()))
            .collect();
        let leaves: Vec<Leaf> = names.iter().map(|n| (*n, FX_PAR, Value::F(0.5))).collect();
        b.node(format!("{p}/par"), &leaves);
    }

    // Outputs
    for o in 1..=16 {
        b.out(format!("/outputs/main/{o:02}"), o + 3, true);
    }
    for o in 1..=6 {
        b.out(format!("/outputs/aux/{o:02}"), o + 3, false);
    }
    for o in 1..=16 {
        b.out(format!("/outputs/p16/{o:02}"), o + 25, false);
    }
    for o in 1..=2 {
        b.out(format!("/outputs/aes/{o:02}"), o, false);
        b.out(format!("/outputs/rec/{o:02}"), o, false);
    }

    // Head amps (local 000..031, AES50 A/B 032..127)
    for h in 0..128 {
        b.node(
            format!("/headamp/{h:03}"),
            &[("gain", HEADAMP, f(HEADAMP, 0.0)), ("phantom", ON, i(0))],
        );
    }

    // Status nodes used by X32-Edit and the solo logic.
    let solosw: Vec<Leaf> = (1..=80)
        .map(|k| (&*Box::leak(format!("{k:02}").into_boxed_str()), ON, i(0)))
        .collect();
    b.node("/-stat/solosw".into(), &solosw);
    b.node(
        "/-stat".into(),
        &[
            ("selidx", Kind::Int { min: 0, max: 79 }, i(0)),
            ("chfaderbank", Kind::Int { min: 0, max: 3 }, i(0)),
            ("grpfaderbank", Kind::Int { min: 0, max: 3 }, i(0)),
            ("sendsonfader", ON, i(0)),
            ("bussendbank", Kind::Int { min: 0, max: 3 }, i(0)),
            ("keysolo", ON, i(0)),
            ("solo", ON, i(0)),
            ("userbank", Kind::Int { min: 0, max: 2 }, i(0)),
            ("autosave", ON, i(0)),
            ("lock", ON, i(0)),
            ("usbmounted", ON, i(0)),
            ("remote", ON, i(0)),
            ("rtasource", Kind::Int { min: 0, max: 76 }, i(0)),
        ],
    );
    b.node(
        "/-stat/screen".into(),
        &[
            ("screen", Kind::Int { min: 0, max: 8 }, i(0)),
            ("mutegrp", ON, i(0)),
            ("utils", ON, i(0)),
        ],
    );
    b.node("/-stat/talk".into(), &[("A", ON, i(0)), ("B", ON, i(0))]);
    b.node("/-stat/osc".into(), &[("on", ON, i(0))]);

    // Show / scene library.
    b.node(
        "/-show/prepos".into(),
        &[("current", Kind::Int { min: -1, max: 99 }, i(-1))],
    );
    b.node(
        "/-show/showfile/show".into(),
        &[("name", Kind::Str { max: 24 }, s())],
    );
    for sc in 0..100 {
        b.node(
            format!("/-show/showfile/scene/{sc:03}"),
            &[
                ("name", Kind::Str { max: 32 }, s()),
                ("notes", Kind::Str { max: 32 }, s()),
                ("safes", Kind::Bits { n: 9 }, i(0)),
                ("hasdata", ON, i(0)),
            ],
        );
        b.node(
            format!("/-show/showfile/snippet/{sc:03}"),
            &[("name", Kind::Str { max: 32 }, s()), ("hasdata", ON, i(0))],
        );
    }
    b.t
}

impl Tree {
    /// The shared X32 tree.
    pub fn x32() -> &'static Tree {
        static T: OnceLock<Tree> = OnceLock::new();
        T.get_or_init(build)
    }

    pub fn len(&self) -> usize {
        self.params.len()
    }

    pub fn is_empty(&self) -> bool {
        self.params.is_empty()
    }

    pub fn param(&self, path: &str) -> Option<ParamId> {
        self.by_path.get(path).copied()
    }

    pub fn node(&self, path: &str) -> Option<NodeId> {
        self.node_by_path.get(path).copied()
    }

    pub fn def(&self, id: ParamId) -> &ParamDef {
        &self.params[id as usize]
    }

    pub fn node_def(&self, id: NodeId) -> &NodeDef {
        &self.nodes[id as usize]
    }

    pub fn defaults(&self) -> Vec<Value> {
        self.params.iter().map(|p| p.default.clone()).collect()
    }

    /// One node as text, for `/node` replies and scene files: "/ch/01/mix ON -oo ON +0 OFF -oo".
    pub fn format_node(&self, id: NodeId, value: impl Fn(ParamId) -> Value) -> String {
        let n = self.node_def(id);
        let mut s = n.path.clone();
        for &p in &n.params {
            s.push(' ');
            s.push_str(&self.def(p).kind.format(&value(p)));
        }
        s
    }

    /// Parses one node text line. Returns the values that parsed; a bad token leaves its
    /// parameter out (and is counted in the second value).
    pub fn parse_node_line(&self, line: &str) -> Option<(Vec<(ParamId, Value)>, usize)> {
        let toks = tokenize(line);
        let (path, rest) = toks.split_first()?;
        let nid = self.node(path).or_else(|| {
            // A single leaf as a line: "/ch/01/mix/fader -10.0".
            self.param(path).map(|p| self.def(p).node)
        })?;
        let params: Vec<ParamId> = match self.param(path) {
            Some(p) if self.node(path).is_none() => vec![p],
            _ => self.node_def(nid).params.clone(),
        };
        let mut out = Vec::with_capacity(params.len());
        let mut bad = 0;
        for (p, t) in params.iter().zip(rest) {
            match self.def(*p).kind.parse(t) {
                Some(v) => out.push((*p, v)),
                None => bad += 1,
            }
        }
        Some((out, bad))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_has_all_strips() {
        let t = Tree::x32();
        for p in [
            "/ch/01/mix/fader",
            "/ch/32/mix/16/level",
            "/ch/32/mix/15/type",
            "/ch/05/preamp/hpf",
            "/ch/05/gate/filter/f",
            "/ch/05/dyn/ratio",
            "/ch/05/eq/4/q",
            "/ch/05/grp/dca",
            "/auxin/08/mix/16/on",
            "/fxrtn/08/eq/4/g",
            "/bus/16/eq/6/f",
            "/bus/16/mix/06/level",
            "/mtx/06/mix/fader",
            "/main/st/mix/pan",
            "/main/m/mix/fader",
            "/dca/8/fader",
            "/dca/8/config/name",
            "/fx/8/par/64",
            "/fx/4/source/r",
            "/outputs/main/16/delay/time",
            "/headamp/127/phantom",
            "/-stat/solosw/80",
            "/-stat/selidx",
            "/-show/showfile/scene/099/name",
            "/config/solo/level",
            "/config/chlink/31-32",
            "/config/mute/6",
        ] {
            assert!(t.param(p).is_some(), "{p}");
        }
        assert!(t.param("/ch/33/mix/fader").is_none());
        assert!(
            t.param("/ch/01/mix/02/pan").is_none(),
            "even sends have no pan"
        );
        assert!(t.len() > 8500, "{}", t.len());
    }

    #[test]
    fn node_text_roundtrip() {
        let t = Tree::x32();
        let n = t.node("/ch/01/mix").unwrap();
        let defaults = t.defaults();
        let line = t.format_node(n, |p| defaults[p as usize].clone());
        assert_eq!(line, "/ch/01/mix ON -oo ON +0 OFF -oo");
        let (vals, bad) = t
            .parse_node_line("/ch/01/mix OFF  -10.0 ON -50 ON +5.0")
            .unwrap();
        assert_eq!(bad, 0);
        let fader = t.param("/ch/01/mix/fader").unwrap();
        let v = vals.iter().find(|(p, _)| *p == fader).unwrap().1.clone();
        assert!((crate::scale::fader_to_db(v.as_f32()) + 10.0).abs() < 0.05);
        let pan = t.param("/ch/01/mix/pan").unwrap();
        assert_eq!(
            vals.iter().find(|(p, _)| *p == pan).unwrap().1,
            Value::F(0.25)
        );
    }

    #[test]
    fn config_and_eq_lines() {
        let t = Tree::x32();
        let (vals, bad) = t
            .parse_node_line("/ch/02/config \"Snare Top\" 12 RD 2")
            .unwrap();
        assert_eq!(bad, 0);
        assert_eq!(vals[0].1, Value::S("Snare Top".into()));
        assert_eq!(vals[2].1, Value::I(1));
        let (vals, bad) = t.parse_node_line("/ch/02/eq/2 PEQ 1k97 -3.50 2.0").unwrap();
        assert_eq!(bad, 0);
        assert_eq!(vals[0].1, Value::I(2));
        let g = t.def(vals[2].0).kind;
        assert_eq!(g.format(&vals[2].1), "-3.50");
        // A single leaf line.
        let (vals, _) = t.parse_node_line("/ch/02/mix/fader +0.0").unwrap();
        assert_eq!(vals.len(), 1);
    }

    #[test]
    fn bad_tokens_are_counted_not_fatal() {
        let t = Tree::x32();
        let (vals, bad) = t
            .parse_node_line("/ch/01/preamp +0.0 MAYBE ON 24 101")
            .unwrap();
        assert_eq!(bad, 1);
        assert_eq!(vals.len(), 4);
        assert!(t.parse_node_line("/nope/1 2 3").is_none());
    }

    #[test]
    fn defaults_are_normalized() {
        let t = Tree::x32();
        for p in &t.params {
            assert_eq!(p.kind.normalize(p.default.clone()), p.default, "{}", p.path);
        }
    }
}
