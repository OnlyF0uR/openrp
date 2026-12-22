//! A quick hash for the tables looked up thousands of times a frame: glyphs,
//! kerning pairs and laid-out labels. The standard library's withstands keys
//! chosen by an attacker to collide, at several times the cost; a glyph's
//! number needs none of that, and a slow table is the worst a story's text
//! could do with it.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// A map hashed with [`Quick`].
pub type QuickMap<K, V> = HashMap<K, V, BuildHasherDefault<Quick>>;

/// Multiply-and-rotate hashing, a word at a time.
#[derive(Clone, Copy, Debug, Default)]
pub struct Quick(u64);

impl Quick {
    fn mix(&mut self, word: u64) {
        // An odd constant with well-spread bits (π's fraction).
        self.0 = (self.0.rotate_left(26) ^ word).wrapping_mul(0x243F_6A88_85A3_08D3);
    }
}

impl Hasher for Quick {
    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words {
            self.mix(u64::from_le_bytes(*word));
        }
        if !rest.is_empty() {
            let mut last = [0; 8];
            last[..rest.len()].copy_from_slice(rest);
            self.mix(u64::from_le_bytes(last) ^ (rest.len() as u64) << 56);
        }
    }

    fn write_u8(&mut self, n: u8) {
        self.mix(n.into());
    }

    fn write_u16(&mut self, n: u16) {
        self.mix(n.into());
    }

    fn write_u32(&mut self, n: u32) {
        self.mix(n.into());
    }

    fn write_u64(&mut self, n: u64) {
        self.mix(n);
    }

    fn write_usize(&mut self, n: usize) {
        self.mix(n as u64);
    }

    fn finish(&self) -> u64 {
        // The multiplication leaves the low bits, which pick the bucket, weakest.
        self.0 ^ self.0 >> 32
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::hash::Hash;

    use super::*;

    #[test]
    fn near_keys_land_apart() {
        let of = |key: &dyn Fn(&mut Quick)| {
            let mut hasher = Quick::default();
            key(&mut hasher);
            hasher.finish()
        };
        // Every glyph of three faces at two sizes: no two alike, and the low
        // bits, which pick the bucket, spread.
        let mut all = HashSet::new();
        let mut low = HashSet::new();
        for (face, glyph, px) in (0..3u8).flat_map(|f| (0..2000u16).flat_map(move |g| [(f, g, 14f32), (f, g, 16.5)])) {
            let hash = of(&|h| (face, glyph, px.to_bits()).hash(h));
            all.insert(hash);
            low.insert(hash & 0xFFF);
        }
        assert_eq!(all.len(), 12_000);
        assert!(low.len() > 3_500, "{} of 4096 buckets used", low.len());
        assert_ne!(of(&|h| "Wren".hash(h)), of(&|h| "Wren\0".hash(h)));
    }
}
