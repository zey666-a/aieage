//! Identifiers and content hashes.

use sha2::{Digest, Sha256};

/// A new opaque identifier, e.g. `task_9f2c…`. Sortability is not required —
/// ordering always comes from explicit timestamp columns.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", uuid::Uuid::new_v4().simple())
}

/// Lower-case hex SHA-256.
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Short stable key derived from arbitrary input (first 16 hex chars of
/// SHA-256). Used for normalised clue/offer keys and fingerprints.
pub fn short_key(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update(b"\x1f");
    }
    hex::encode(h.finalize())[..16].to_string()
}

/// Extracts the stable hex/uuid-like suffix of an id, for display.
pub fn short_id(id: &str) -> &str {
    match id.rfind('_') {
        Some(i) if i + 1 < id.len() => &id[i + 1..],
        _ => id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_stable_and_prefixed() {
        assert_eq!(short_key(&["a", "b"]), short_key(&["a", "b"]));
        assert_ne!(short_key(&["a", "b"]), short_key(&["ab"]));
        assert_eq!(short_key(&["a", "b"]).len(), 16);
        assert!(new_id("task").starts_with("task_"));
        assert_eq!(short_id("task_abc123"), "abc123");
        assert_eq!(short_id("SRC-001"), "SRC-001");
    }
}
