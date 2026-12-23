//! A hash of 128 bits in one pass.
//!
//! A state is hashed for every step that leads to it, which is many more times than it is
//! kept, so this is where an exploration spends its own time. The standard hasher gives 64
//! bits, and two passes of it would walk the state twice.

use std::hash::{Hash, Hasher};

// Odd, with their bits spread evenly: digits of the golden ratio and of the square root of 3.
const KEY_A: u64 = 0x9e37_79b9_7f4a_7c15;
const KEY_B: u64 = 0xbb67_ae85_84ca_a73b;

/// Two halves of 64 bits, each multiplied to 128 and folded into the other. An odd factor
/// loses nothing in the low half of a product, and its high half carries every bit of one
/// word down into both halves of the state.
struct Fingerprinter {
    a: u64,
    b: u64,
    /// The first word of a pair, until the second comes.
    pending: u64,
    is_pending: bool,
    words: u64,
}

impl Fingerprinter {
    fn new() -> Self {
        Self {
            a: 0x243f_6a88_85a3_08d3,
            b: 0x1319_8a2e_0370_7344,
            pending: 0,
            is_pending: false,
            words: 0,
        }
    }

    #[inline(always)]
    fn mix(&mut self, x: u64, y: u64) {
        let m = u128::from(self.a ^ x) * u128::from(KEY_A);
        let n = u128::from(self.b ^ y) * u128::from(KEY_B);
        self.a = m as u64 ^ (n >> 64) as u64;
        self.b = n as u64 ^ (m >> 64) as u64;
    }

    #[inline(always)]
    fn word(&mut self, word: u64) {
        self.words += 1;
        if self.is_pending {
            self.mix(self.pending, word);
        } else {
            self.pending = word;
        }
        self.is_pending = !self.is_pending;
    }

    fn finish128(mut self) -> u128 {
        if self.is_pending {
            self.mix(self.pending, 0);
        }
        // How much was written, and two rounds more, so that the last word reaches every bit.
        self.mix(self.words, KEY_A);
        self.mix(KEY_B, self.words);
        self.mix(0, 0);
        u128::from(self.a) << 64 | u128::from(self.b)
    }
}

impl Hasher for Fingerprinter {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        // A string is written without its length, and the last word is padded.
        self.word(bytes.len() as u64);
        let (mut chunks, rest) = bytes.as_chunks::<8>();
        if self.is_pending {
            if let Some((first, more)) = chunks.split_first() {
                self.word(u64::from_le_bytes(*first));
                chunks = more;
            }
        }
        // Nothing is pending here, so words go in by pairs: the same as one by one.
        let (pairs, last) = chunks.as_chunks::<2>();
        for [one, two] in pairs {
            self.mix(u64::from_le_bytes(*one), u64::from_le_bytes(*two));
        }
        self.words += 2 * pairs.len() as u64;
        for chunk in last {
            self.word(u64::from_le_bytes(*chunk));
        }
        if !rest.is_empty() {
            let mut last = [0; 8];
            last[..rest.len()].copy_from_slice(rest);
            self.word(u64::from_le_bytes(last));
        }
    }
    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.word(u64::from(n));
    }
    #[inline]
    fn write_u16(&mut self, n: u16) {
        self.word(u64::from(n));
    }
    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.word(u64::from(n));
    }
    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.word(n);
    }
    #[inline]
    fn write_u128(&mut self, n: u128) {
        self.word(n as u64);
        self.word((n >> 64) as u64);
    }
    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.word(n as u64);
    }
    fn finish(&self) -> u64 {
        Self { ..*self }.finish128() as u64
    }
}

/// The fingerprint of a value: equal for equal values, and as good as never for others.
pub(super) fn fingerprint(value: &(impl Hash + ?Sized)) -> u128 {
    let mut hasher = Fingerprinter::new();
    value.hash(&mut hasher);
    hasher.finish128()
}

/// A map from fingerprints, which are spread evenly already.
pub(super) type FingerprintMap<T> =
    std::collections::HashMap<u128, T, std::hash::BuildHasherDefault<Low>>;

/// A map from the numbers a checker gives its states.
pub(super) type NumberMap<T> =
    std::collections::HashMap<i64, T, std::hash::BuildHasherDefault<Low>>;

/// Takes the low half of a fingerprint for its hash.
#[derive(Default)]
pub(super) struct Low(u64);

impl Hasher for Low {
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(*byte);
        }
    }
    #[inline]
    fn write_u128(&mut self, n: u128) {
        self.0 = n as u64;
    }
    /// The number a checker gives a state: its place, or a hash.
    #[inline]
    fn write_i64(&mut self, n: i64) {
        self.0 = (n as u64).wrapping_mul(KEY_A);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn small_differences_make_different_fingerprints_in_both_halves() {
        // Every pair of words with at most two bits set in all, in either order: the inputs
        // a weak mixer confuses first.
        let mut words = vec![0u64];
        words.extend((0..64).map(|i| 1 << i));
        for i in 0..64 {
            words.extend((0..i).map(|j| 1 << i | 1 << j));
        }
        let mut inputs: Vec<[u64; 3]> = Vec::new();
        for w in &words {
            inputs.extend([[*w, 0, 0], [0, *w, 0], [0, 0, *w]]);
        }
        for i in 0..64 {
            for j in 0..64 {
                inputs.extend([
                    [1 << i, 1 << j, 0],
                    [1 << i, 0, 1 << j],
                    [0, 1 << i, 1 << j],
                ]);
            }
        }
        let inputs: HashSet<[u64; 3]> = inputs.into_iter().collect();
        let prints: Vec<u128> = inputs.iter().map(fingerprint).collect();
        let distinct =
            |half: fn(&u128) -> u64| prints.iter().map(half).collect::<HashSet<_>>().len();
        assert_eq!(distinct(|p| *p as u64), inputs.len());
        assert_eq!(distinct(|p| (*p >> 64) as u64), inputs.len());
    }

    #[test]
    fn one_bit_changes_half_of_the_fingerprint() {
        // In every place of an input, the last word among them.
        for place in 0..9 {
            let (mut least, mut sum, mut count) = (128, 0, 0);
            for bit in 0..64 {
                let base = [0x0123_4567_89ab_cdefu64; 9];
                let mut other = base;
                other[place] ^= 1 << bit;
                let changed = (fingerprint(&base) ^ fingerprint(&other)).count_ones();
                least = least.min(changed);
                sum += changed;
                count += 1;
            }
            assert!(least > 32, "word {place}: {least}");
            assert!(
                (58..=70).contains(&(sum / count)),
                "word {place}: {}",
                sum / count
            );
        }
    }

    #[test]
    fn counting_states_do_not_collide() {
        let mut seen = HashSet::new();
        for a in 0..64u8 {
            for b in 0..64u32 {
                for c in 0..64u64 {
                    assert!(seen.insert(fingerprint(&(a, b, Some(c), vec![a; (b % 5) as usize]))));
                }
            }
        }
    }

    #[test]
    fn bytes_are_the_words_they_hold() {
        // Of every length, from a place where a word is pending and from one where none is.
        for before in 0..2 {
            for words in 0..9u64 {
                let mut bytes = Vec::new();
                let (mut one, mut two) = (Fingerprinter::new(), Fingerprinter::new());
                for _ in 0..before {
                    one.write_u64(7);
                    two.write_u64(7);
                }
                two.write_u64(8 * words);
                for word in 0..words {
                    bytes.extend((word.wrapping_mul(KEY_A)).to_le_bytes());
                    two.write_u64(word.wrapping_mul(KEY_A));
                }
                one.write(&bytes);
                assert_eq!(one.finish128(), two.finish128(), "{before} {words}");
            }
        }
    }

    #[test]
    fn what_was_written_is_told_apart_from_its_padding() {
        let texts = [
            "",
            "a",
            "a\0",
            "aaaaaaa",
            "aaaaaaa\x07",
            "aaaaaaaa",
            "aaaaaaaa\0",
        ];
        let prints: HashSet<u128> = texts.iter().map(|t| fingerprint(*t)).collect();
        assert_eq!(prints.len(), texts.len());
        assert_ne!(fingerprint(&[0u64; 1]), fingerprint(&[0u64; 2]));
        assert_ne!(fingerprint(&()), fingerprint(&0u8));
        assert_eq!(fingerprint(&String::from("abc")), fingerprint("abc"));
    }
}
