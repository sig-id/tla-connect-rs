//! A digest of a state graph, small enough to keep beside a test.

use super::{GraphError, Step};
use std::fmt;
use std::str::FromStr;

/// The size of a graph and a hash of its steps.
///
/// The hash depends on the graph alone: not on the order it was explored in, nor on who
/// made it. It guards against change, not against an adversary. It is simple enough for
/// another tool to compute:
///
/// 1. The hash of a state is FNV-1a (64 bits) of its text, [`GraphDriver::show`], and is
///    written as 16 hexadecimal digits.
/// 2. Each step is a line `from =action=> to`, and each initial state a line `init state`,
///    where a state is its hash. Each line ends in a line feed.
/// 3. The hash of the graph is FNV-1a over the lines, sorted.
///
/// [`GraphDriver::show`]: super::GraphDriver::show
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Digest {
    pub states: usize,
    pub steps: usize,
    pub hash: u64,
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "states {} steps {} hash {:016x}",
            self.states, self.steps, self.hash
        )
    }
}

impl FromStr for Digest {
    type Err = GraphError;

    fn from_str(text: &str) -> Result<Self, GraphError> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let parsed = match words.as_slice() {
            ["states", states, "steps", steps, "hash", hash] => {
                match (states.parse(), steps.parse(), u64::from_str_radix(hash, 16)) {
                    (Ok(states), Ok(steps), Ok(hash)) => Some(Self {
                        states,
                        steps,
                        hash,
                    }),
                    _ => None,
                }
            }
            _ => None,
        };
        parsed.ok_or_else(|| GraphError::BadDigest(text.trim().to_owned()))
    }
}

/// FNV-1a, 64 bits.
#[derive(Clone, Copy)]
struct Fnv(u64);

impl Fnv {
    const START: Self = Self(0xcbf2_9ce4_8422_2325);

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn of(bytes: &[u8]) -> u64 {
        let mut hash = Self::START;
        hash.write(bytes);
        hash.0
    }
}

/// The hash of a state, from its text.
pub(super) fn hash_state(text: &str) -> u64 {
    Fnv::of(text.as_bytes())
}

/// The hash of a graph. `init` and `steps` are places in `states`, which holds the hash of
/// each state, and in `actions`. The steps out of each state are together.
pub(super) fn hash_graph(states: &[u64], actions: &[String], init: &[u32], steps: &[Step]) -> u64 {
    // Every state has 16 digits, so lines sort as their parts do: by state, by the name
    // with what follows it, by state. `init` sorts after every digit.
    let mut arrows: Vec<(String, usize)> = actions
        .iter()
        .map(|name| format!(" ={name}=> "))
        .zip(0..)
        .collect();
    arrows.sort_unstable();
    let mut rank = vec![0; arrows.len()];
    for (at, (_, action)) in (0u32..).zip(&arrows) {
        rank[*action] = at;
    }
    let state = |at: u32| states[at as usize];
    // The steps are sorted by the state they leave, so those of a state are together, and
    // the lines are made one state after another: a sorted copy of all would be large.
    let mut groups: Vec<(u64, &[Step])> = steps
        .chunk_by(|one, two| one.0 == two.0)
        .map(|group| (state(group[0].0), group))
        .collect();
    groups.sort_unstable_by_key(|(from, _)| *from);
    let mut init: Vec<u64> = init.iter().map(|at| state(*at)).collect();
    init.sort_unstable();

    let mut hash = Fnv::START;
    let mut lines: Vec<(u32, u64)> = Vec::new();
    // Different states have one hash only by accident, but then their lines mix.
    for same in groups.chunk_by(|one, two| one.0 == two.0) {
        let from = hex(same[0].0);
        lines.clear();
        lines.extend(
            same.iter()
                .flat_map(|(_, group)| *group)
                .map(|(_, action, to)| (rank[*action as usize], state(*to))),
        );
        lines.sort_unstable();
        for (action, to) in &lines {
            hash.write(&from);
            hash.write(arrows[*action as usize].0.as_bytes());
            hash.write(&hex(*to));
            hash.write(b"\n");
        }
    }
    for state in init {
        hash.write(b"init ");
        hash.write(&hex(state));
        hash.write(b"\n");
    }
    hash.0
}

fn hex(number: u64) -> [u8; 16] {
    std::array::from_fn(|at| b"0123456789abcdef"[(number >> (60 - 4 * at)) as usize & 15])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The definition, as it reads: every line built, and sorted.
    fn plain(states: &[&str], actions: &[String], init: &[u32], steps: &[(u32, u32, u32)]) -> u64 {
        let hash = |at: &u32| format!("{:016x}", Fnv::of(states[*at as usize].as_bytes()));
        let mut lines: Vec<String> = steps
            .iter()
            .map(|(a, name, b)| format!("{} ={}=> {}\n", hash(a), actions[*name as usize], hash(b)))
            .chain(init.iter().map(|at| format!("init {}\n", hash(at))))
            .collect();
        lines.sort();
        Fnv::of(lines.concat().as_bytes())
    }

    #[test]
    fn is_what_the_documentation_says() {
        let states = ["a", "", "b", "b2", "é"];
        // Names that begin with another, where what follows sorts on either side of `=`.
        let actions = ["Go", "Go2", "GoOn", "A"].map(str::to_owned);
        let mut steps = Vec::new();
        for a in 0..5 {
            for name in 0..4 {
                steps.extend((0..5).map(|b| (a, name, b)));
            }
        }
        let hashes = states.map(hash_state);
        for (init, steps) in [
            (&[4, 0][..], &steps[..]),
            (&[1][..], &steps[7..60]),
            (&[][..], &[][..]),
        ] {
            assert_eq!(
                hash_graph(&hashes, &actions, init, steps),
                plain(&states, &actions, init, steps)
            );
        }
    }

    #[test]
    fn states_of_one_hash_have_their_lines_mixed() {
        let actions = ["A", "B"].map(str::to_owned);
        let steps = [(0, 0, 2), (0, 1, 2), (1, 0, 2), (1, 1, 0)];
        let texts = ["a", "a", "b"];
        assert_eq!(
            hash_graph(&texts.map(hash_state), &actions, &[1], &steps),
            plain(&texts, &actions, &[1], &steps)
        );
    }

    #[test]
    fn is_pinned() {
        // FNV-1a as published, and one graph as an independent program hashes it: a change
        // here makes every kept digest wrong.
        assert_eq!(hash_state("a"), 0xaf63_dc4c_8601_ec8c);
        let hash = hash_graph(
            &["1", "2"].map(hash_state),
            &["Arrive".to_owned()],
            &[0],
            &[(0, 0, 1)],
        );
        assert_eq!(hash, 0xb770_3063_fba3_0c1e);
    }

    #[test]
    fn every_part_of_a_graph_counts() {
        let states = ["1", "2"].map(hash_state);
        let of = |name: &str, init: &[u32], step: (u32, u32, u32)| {
            hash_graph(&states, &[name.to_owned()], init, &[step])
        };
        let one = of("Go", &[0], (0, 0, 1));
        assert_ne!(one, of("Go", &[0], (1, 0, 0)));
        assert_ne!(one, of("Stop", &[0], (0, 0, 1)));
        assert_ne!(one, of("Go", &[1], (0, 0, 1)));
    }

    #[test]
    fn reads_what_it_writes() {
        let digest = Digest {
            states: 3,
            steps: 2,
            hash: 0xab,
        };
        assert_eq!(digest.to_string(), "states 3 steps 2 hash 00000000000000ab");
        assert_eq!(format!("{digest}\n").parse::<Digest>().unwrap(), digest);
        for bad in [
            "",
            "states 3 steps 2",
            "states x steps 2 hash ab",
            "states 3 steps 2 hash zz",
        ] {
            assert!(bad.parse::<Digest>().is_err(), "{bad}");
        }
        // Another definition of the hash has another word.
        assert!("states 3 steps 2 fnv 00000000000000ab"
            .parse::<Digest>()
            .is_err());
    }
}
