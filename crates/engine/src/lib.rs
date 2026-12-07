//! Site role engine.
//!
//! X32 DSP graph (no FX yet): input strips, 16 buses, 6 matrices, main LR and mono, solo,
//! oscillator, output routing. Parameter binding from the X32 model, X32 OSC server, bench.

pub mod bench;
pub mod bind;
pub mod graph;
pub mod io;
pub mod link;
pub mod render;
pub mod strip;
pub mod x32server;

pub use graph::{Control, Graph, MeterFrame, MonSource, Param, Strip, Workers};
pub use io::{IoProfile, Source};

/// Mix buses.
pub const BUSES: usize = 16;
/// Upper limits for fixed-size meter frames.
pub const MAX_INPUTS: usize = 40;
pub const MAX_OUTPUTS: usize = 18;
