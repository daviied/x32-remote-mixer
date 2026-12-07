//! X32 OSC protocol support, from P.-G. Maillot, "Unofficial X32/M32 OSC Remote Protocol".
//!
//! - [`osc`]: OSC 1.0 message codec (int, float, string, blob).
//! - [`scale`]: value kinds, float <-> real scaling, quantization, node text format.
//! - [`tree`]: the X32 parameter tree (every leaf with its kind and default).

pub mod osc;
pub mod scale;
pub mod tree;

pub use osc::{Arg, Message};
pub use scale::{Kind, Value};
pub use tree::{NodeId, ParamId, Tree};
