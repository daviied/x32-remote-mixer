//! Site-to-remote wire protocol.
//!
//! TCP control channel: length-prefixed binary frames, each authenticated with HMAC-SHA256
//! (pre-shared key) and a per-direction sequence number (no replay, no reorder).
//!
//! ```text
//! frame = len:u32 BE | type:u8 | seq:u64 BE | payload | mac[16]
//! mac   = HMAC-SHA256(key, type | seq | payload)[..16]
//! ```
//!
//! Handshake: both sides send `Hello` with a fresh random nonce, MAC'd with the hello key
//! (HMAC(psk, "x32rm-hello")). After that every frame uses the session key
//! HMAC(psk, "x32rm-session" | site nonce | remote nonce).

pub mod codec;
pub mod link;

pub use codec::{Codec, Msg};
pub use link::{Coalescer, LinkStats, Session};

/// Protocol version. Both sides must match.
pub const VERSION: u16 = 1;
/// Default TCP port of the control channel (site listens).
pub const DEFAULT_PORT: u16 = 7400;
