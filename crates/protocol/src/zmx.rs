//! zmx facts shared by dend and the CLI: where session sockets live and
//! the framing of zmx's session-socket IPC.
//!
//! Every message is an 8-byte header (tag, protocol version, u16
//! reserved, u32 little-endian payload length) followed by the payload.

use std::path::PathBuf;

pub const HEADER_LEN: usize = 8;
pub const PROTOCOL_VERSION: u8 = 1;
/// Terminal output (as the session's clients see it).
pub const TAG_OUTPUT: u8 = 1;
/// Session info; the reply starts with the u64 client count, not
/// counting the asking connection.
pub const TAG_INFO: u8 = 6;
/// Subscribe to output without being counted as an attached client view.
pub const TAG_TAIL: u8 = 23;

/// A request header with an empty payload.
pub fn header(tag: u8) -> [u8; HEADER_LEN] {
    [tag, PROTOCOL_VERSION, 0, 0, 0, 0, 0, 0]
}

/// The payload length a header announces.
pub fn payload_len(header: &[u8; HEADER_LEN]) -> usize {
    u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize
}

/// zmx's socket directory: $ZMX_DIR, else $XDG_RUNTIME_DIR/zmx. `None`
/// when neither is set (zmx itself would not know where to look either).
pub fn socket_dir() -> Option<PathBuf> {
    std::env::var_os("ZMX_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("zmx")))
}

/// The IPC socket of `session`.
pub fn session_socket(session: &str) -> Option<PathBuf> {
    // A name is one path component: never a way out of the socket directory.
    if session.is_empty() || session == "." || session == ".." || session.contains(['/', '\0']) {
        return None;
    }
    socket_dir().map(|dir| dir.join(session))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_names_cannot_leave_the_socket_dir() {
        for bad in ["", ".", "..", "../x", "a/b", "/etc/passwd", "a\0b"] {
            assert_eq!(session_socket(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn header_round_trip() {
        let mut h = header(TAG_TAIL);
        assert_eq!(h, [23, 1, 0, 0, 0, 0, 0, 0]);
        h[4..].copy_from_slice(&300u32.to_le_bytes());
        assert_eq!(payload_len(&h), 300);
    }
}
