//! Remote role: syncs a real X32 (OSC client on the LAN) with the site engine (control link).
//!
//! Two copies of the state:
//! - `mirror`: the agreed mix state (the engine's, as last received or sent);
//! - `x32`: what the real X32 holds (read at connect, then kept current).
//!
//! Rules:
//! - Echo suppression: a value is forwarded only if it changes the mirror; each side's changes
//!   carry an origin, so nothing goes back to the side it came from.
//! - Exclude list: paths that never sync in either direction (routing, sources, headamps, ...).
//! - Conflict policy: remote (re)connect -> the engine wins (site snapshot pushed to the X32).
//!   Scene recall on the X32 -> the X32 wins (its state goes to the engine). Otherwise the
//!   last change wins.

pub mod exclude;
pub mod sync;

pub use exclude::Exclude;
pub use sync::{run, BridgeConfig, BridgeStats};
