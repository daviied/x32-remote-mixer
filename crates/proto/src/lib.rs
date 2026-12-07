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

use std::sync::atomic::AtomicU8;
use std::sync::Mutex;

/// Shared between the control link and the media streams of one side.
#[derive(Debug)]
pub struct MediaCtl {
    /// Media key of the current session (None = link down).
    pub key: Mutex<Option<[u8; 32]>>,
    /// Site: input channels (0-based) the remote asked to hear. Remote: soloed on the X32.
    pub solo: Mutex<Vec<u8>>,
    /// Bandwidth mode code (`media::mode::Mode::code`), `MODE_UNKNOWN` before the first.
    pub mode: AtomicU8,
    /// Site: selected mode (`media::mode::Selection::code`); the web UI can change it.
    pub selection: AtomicU8,
}

pub const MODE_UNKNOWN: u8 = 255;

impl Default for MediaCtl {
    fn default() -> Self {
        Self {
            key: Mutex::new(None),
            solo: Mutex::new(Vec::new()),
            mode: AtomicU8::new(MODE_UNKNOWN),
            selection: AtomicU8::new(3),
        }
    }
}

/// Protocol version. Both sides must match.
pub const VERSION: u16 = 1;
/// Default TCP port of the control channel (site listens).
pub const DEFAULT_PORT: u16 = 7400;
