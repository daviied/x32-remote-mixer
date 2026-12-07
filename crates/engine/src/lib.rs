//! Site role engine.
//!
//! Phase 1 graph (placeholder for the Phase 4 X32 DSP): per input fader, mute, pan,
//! 16 post-fader bus sends, LR and mono, PFL solo bus, and an output routing map.

pub mod bench;
pub mod bind;
pub mod graph;
pub mod io;
pub mod x32server;

pub use graph::{Control, Graph, MeterFrame, Param};
pub use io::{IoProfile, Source};

/// Mix buses.
pub const BUSES: usize = 16;
/// Upper limits for fixed-size meter frames.
pub const MAX_INPUTS: usize = 40;
pub const MAX_OUTPUTS: usize = 18;
