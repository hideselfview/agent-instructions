//! The SHA-256 key of a list of labelled parts, which builds' caches name
//! their entries by. Each part goes in as its label, its length and its
//! bytes, so two different lists of parts never give the same bytes to hash.

use sha2::{Digest, Sha256};

/// A key that its owner adds parts to.
#[derive(Default)]
pub struct KeyHash(Sha256);

impl KeyHash {
    /// Adds the part <bytes> with the label <label>.
    pub fn part(&mut self, label: &str, bytes: &[u8]) {
        self.0.update(label.as_bytes());
        self.0.update((bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }

    /// The key of the parts added, as hex text.
    pub fn hex(self) -> String {
        crate::text::hex(self.0.finalize().as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_cannot_run_into_the_next() {
        let key = |parts: &[(&str, &str)]| {
            let mut hash = KeyHash::default();
            for (label, bytes) in parts {
                hash.part(label, bytes.as_bytes());
            }
            hash.hex()
        };
        assert_eq!(key(&[("a", "bc")]), key(&[("a", "bc")]));
        assert_ne!(key(&[("a", "bc")]), key(&[("a", "b"), ("", "c")]));
        assert_ne!(key(&[("a", "bc")]), key(&[("ab", "c")]));
    }
}
