//! Site role engine.
//!
//! X32 DSP graph: input strips, FX rack (8 slots, 8 returns), 16 buses, 6 matrices, main LR and mono, solo,
//! oscillator, output routing. Parameter binding from the X32 model, X32 OSC server, bench.

pub mod bench;
pub mod bind;
pub mod graph;
pub mod io;
pub mod link;
pub mod render;
pub mod sqserver;
pub mod strip;
pub mod x32server;

pub use graph::{Control, Graph, MeterFrame, MonSource, Param, Strip, Workers};
pub use io::{IoProfile, Source};

/// Mix buses.
pub const BUSES: usize = 16;
/// Upper limits for fixed-size meter frames.
pub const MAX_INPUTS: usize = 40;
/// Engine input index of FX return 1 (`/fxrtn/01`). Returns 1..8 are FX1L, FX1R .. FX4R.
pub const FXRTN_BASE: usize = 40;
pub const FX_RETURNS: usize = 8;
pub const FX_SLOTS: usize = 8;
/// FX slots with a send-mode source (`/fx/N/source`); 5..8 are insert only.
pub const FX_SEND_SLOTS: usize = 4;
pub const MAX_OUTPUTS: usize = 18;
