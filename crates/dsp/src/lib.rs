//! DSP building blocks. No threads, no I/O, no allocation after construction.
//!
//! Phase 1 holds only what the scaffold graph needs. The X32 channel strip comes in Phase 4.

pub mod denormal;
pub mod gain;
pub mod smooth;

pub use smooth::Smoother;
