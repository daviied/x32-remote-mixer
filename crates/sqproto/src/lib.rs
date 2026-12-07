//! Allen & Heath SQ protocol emulation (Phase 10).
//!
//! - `nrpn`: SQ MIDI protocol framing (NRPN over TCP 51325). Source: the published A&H
//!   document "SQ MIDI Protocol" (Issue 5, firmware 1.5 or later).
//! - `map`: SQ MIDI parameter numbers <-> X32 model paths (see `docs/sq-mapping.md`).
//!
//! The MixPad protocol (TCP 51326) and the UDP meters are not published. They come later,
//! from the packet captures described in `docs/sq-capture.md`.

pub mod map;
pub mod nrpn;

pub use map::{Map, SqKind};
pub use nrpn::{encode_get, encode_set, Event, Parser};
