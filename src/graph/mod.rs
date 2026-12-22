//! Exhaustive equality of an implementation and a specification (Approach 4).
//!
//! The other approaches follow single traces. Here the implementation is explored
//! completely: from its initial states, every step it can take, until no new state is
//! found. The result is compared with the whole state graph of the specification, in both
//! directions. The implementation then takes every step the specification allows, and none
//! that it forbids, from every reachable state.
//!
//! This needs a specification with finitely many states, and few enough to list. In
//! return it leaves nothing to chance.
//!
//! 1. A checker writes the state graph of the specification: `write_spec_graph` runs
//!    `nixie-tla` (or TLC) for it.
//! 2. [`read_spec_graph`] reads it, and [`explore`] explores the implementation.
//! 3. [`Exploration::compare`] holds one to the other.
//! 4. [`Agreement::write_digest`] keeps a digest of the graph, and
//!    [`Exploration::check_digest`] holds later versions of the implementation to it, with
//!    no checker installed. A digest can be kept only of a graph that was compared.
//!
//! # Writing a driver
//!
//! - **A refusal is a step.** An implementation that refuses a call stays in its state. If
//!   the driver leaves the call out, a wrong refusal is never compared. Return it as a
//!   step under the name of the call, and make the answer a part of the view.
//! - **Leave nothing out of the hash.** States with equal hashes are taken for one state.
//!   `#[derive(Hash)]` on the whole state is right.
//! - **Reset what only grows.** A counter or a log the specification does not have makes
//!   every state a new one. Set it back in [`GraphDriver::steps`].
//!
//! # Example
//!
//! ```
//! use tla_connect::graph::{explore, parse_spec_graph, ExploreConfig, GraphDriver, SpecState, Steps};
//! use tla_connect::DriverError;
//!
//! /// A counter that wraps at 2.
//! struct Counter;
//!
//! impl GraphDriver for Counter {
//!     type World = u8;
//!     type View = i64;
//!
//!     fn init(&self) -> Vec<u8> {
//!         vec![0]
//!     }
//!     fn steps(&self, n: &u8, steps: &mut Steps<'_, u8>) {
//!         if *n == 1 {
//!             steps.push("Wrap", 0);
//!         } else {
//!             steps.push("Increment", n + 1);
//!         }
//!     }
//!     fn view(&self, n: &u8) -> i64 {
//!         i64::from(*n)
//!     }
//!     fn spec_view(&self, state: &SpecState<'_>) -> Result<i64, DriverError> {
//!         state
//!             .get("n")
//!             .and_then(|n| n.as_int())
//!             .ok_or_else(|| DriverError::StateExtraction("no number n".into()))
//!     }
//! }
//!
//! // What `nixie-tla check --engine=explicit --dump=Counter.dot Counter.tla` writes.
//! let dump = r#"strict digraph DiskGraph {
//! 0 [label="/\\ n = 0",style = filled]
//! 1 [label="/\\ n = 1"]
//! 0 -> 1 [label="Increment"];
//! 1 -> 0 [label="Wrap"];
//! }"#;
//! let spec = parse_spec_graph(&Counter, dump)?;
//! let code = explore(&Counter, &ExploreConfig::new(100))?;
//! let agreement = code.compare(&Counter, &spec)?;
//! assert_eq!(agreement.digest().states, 2);
//! # Ok::<(), tla_connect::graph::GraphError>(())
//! ```

mod checker;
mod digest;
mod dot;
mod explore;
mod fingerprint;
mod parallel;
mod quotient;
mod value;

pub use checker::{write_spec_graph, Checker, SpecGraphConfig, SpecGraphConfigBuilder};
pub use digest::Digest;
pub use dot::{parse_spec_graph, read_spec_graph};
pub use explore::{explore, Agreement, Exploration, ExploreConfig, Steps};
pub use value::{SpecState, SpecValue};

use crate::error::DriverError;
use std::fmt::Debug;
use std::hash::Hash;
use std::path::PathBuf;
use thiserror::Error;

/// The name of a step the specification knows nothing of, such as the flush of a cache.
///
/// It may not change the view: where it does, it is reported as a step the specification
/// does not take. The steps of a world count for every world that reaches it by such
/// steps.
pub const INTERNAL: &str = "";

/// An implementation whose every step can be listed.
///
/// The driver holds what does not change while exploring, such as the constants of the
/// configuration. The state that does change is [`GraphDriver::World`].
///
/// Several threads call the driver at once, each about another world.
pub trait GraphDriver: Sync {
    /// A state of the implementation. Two states are one if their hashes are equal, so the
    /// hash must cover everything that decides what the implementation does next.
    type World: Hash + Send;
    /// That state as the specification sees it. Several worlds may have one view.
    type View: Ord + Hash + Debug + Send + Sync;

    /// The states the implementation starts in.
    fn init(&self) -> Vec<Self::World>;

    /// Pushes every step from `world`, under the name of the specification's action, or
    /// [`INTERNAL`]. It must depend on `world` alone.
    fn steps(&self, world: &Self::World, steps: &mut Steps<'_, Self::World>);

    /// The implementation read as the specification.
    fn view(&self, world: &Self::World) -> Self::View;

    /// A state of the specification, as the same type.
    fn spec_view(&self, state: &SpecState<'_>) -> Result<Self::View, DriverError>;

    /// Shown every world once: the place to assert what the specification cannot say.
    fn inspect(&self, _world: &Self::World) {}

    /// Whether every world that is `from` must be able to take this step. Where it says no,
    /// it is enough that some world takes it: a step that waits for a clock, for one.
    fn owed(&self, _from: &Self::View, _action: &str, _to: &Self::View) -> bool {
        true
    }

    /// The text of a view, in digests and in reports. Different views need different texts,
    /// and a change of the text changes every digest.
    fn show(&self, view: &Self::View) -> String {
        format!("{view:?}")
    }
}

/// Why a graph could not be made, or is not the one it is held to.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GraphError {
    /// The exploration found more states than it was allowed. Nothing was compared.
    #[error(
        "the implementation has more than {max} states: raise the limit, or reset what only grows"
    )]
    StateLimit { max: usize },

    /// The graph has more states than can be numbered.
    #[error("the graph has more than 2^32 states")]
    TooLarge,

    /// The driver has no initial state.
    #[error("the driver has no initial state")]
    NoInitialState,

    /// Two worlds have one view, and only one of them can take a step.
    #[error("a world that is {view}\ndoes not take steps that another world with that view takes: {missing}\nit is reached by: {path}")]
    NotUniform {
        view: String,
        missing: String,
        path: String,
    },

    /// The view drops variables of the specification that decide a step it keeps.
    #[error("the view reads states {state} and {other} of the specification as one, and only {other} takes {action}: it leaves out what decides that, among {variables:?}")]
    ViewHidesGuard {
        state: i64,
        other: i64,
        action: String,
        variables: Vec<String>,
    },

    /// The implementation is not the specification.
    #[error("the implementation and the specification differ:\n{0}")]
    Differ(String),

    /// The implementation is not the one whose digest was kept.
    #[error("the graph changed: it is `{found}`, and {path} keeps `{kept}`. Compare it with its specification again")]
    DigestChanged {
        path: PathBuf,
        kept: Digest,
        found: Digest,
    },

    /// A file that keeps no digest.
    #[error("`{0}` is no digest")]
    BadDigest(String),

    /// A dump that cannot be read.
    #[error("the dump of the state graph cannot be read: {0}")]
    BadDump(String),

    /// A state of the specification that the driver cannot read.
    #[error(transparent)]
    Driver(#[from] DriverError),

    /// The model checker failed.
    #[error("{program}: {reason}")]
    Checker { program: String, reason: String },

    /// A file could not be read.
    #[error("{path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },

    /// A file could not be written.
    #[error("{path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// A step `(from, action, to)`, by numbers.
type Step = (u32, u32, u32);

/// A state graph: views, and the steps between them under the names of their actions.
///
/// Two graphs of the same views and steps are equal, whatever order they were found in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateGraph<V> {
    /// Sorted, each once.
    states: Vec<V>,
    /// Sorted, each once.
    actions: Vec<String>,
    /// Places in `states`, sorted.
    init: Vec<u32>,
    /// `(from, action, to)`, as places in `states` and `actions`; sorted, each once.
    steps: Vec<Step>,
}

impl<V: Ord> StateGraph<V> {
    /// Puts a graph in its one order. The views and the actions must each be distinct. An
    /// action that takes no step is no part of the graph.
    fn new(states: Vec<V>, actions: Vec<String>, mut init: Vec<u32>, mut steps: Vec<Step>) -> Self {
        let (states, state) = sorted(states);
        let mut used = vec![false; actions.len()];
        for (_, action, _) in &steps {
            used[*action as usize] = true;
        }
        let (mut actions, mut action) = sorted(actions);
        let mut dropped = 0;
        let mut old = vec![0; action.len()];
        for (at, new) in action.iter().enumerate() {
            old[*new as usize] = at;
        }
        for at in old {
            if used[at] {
                action[at] -= dropped;
            } else {
                actions.remove((action[at] - dropped) as usize);
                dropped += 1;
            }
        }
        for at in &mut init {
            *at = state[*at as usize];
        }
        for (from, name, to) in &mut steps {
            *from = state[*from as usize];
            *name = action[*name as usize];
            *to = state[*to as usize];
        }
        init.sort_unstable();
        init.dedup();
        sort_steps(&mut steps);
        Self {
            states,
            actions,
            init,
            steps,
        }
    }

    /// Every state, sorted.
    pub fn states(&self) -> &[V] {
        &self.states
    }

    /// The initial states, sorted.
    pub fn initial_states(&self) -> impl Iterator<Item = &V> {
        self.init.iter().map(|at| &self.states[*at as usize])
    }

    /// Every step, sorted by the state it leaves. A step that changes nothing the view
    /// shows leads from a state to itself.
    pub fn steps(&self) -> impl ExactSizeIterator<Item = (&V, &str, &V)> {
        self.steps.iter().map(|(from, action, to)| {
            (
                &self.states[*from as usize],
                self.actions[*action as usize].as_str(),
                &self.states[*to as usize],
            )
        })
    }

    fn digest(&self, threads: usize, show: impl Fn(&V) -> String + Sync) -> Digest
    where
        V: Sync,
    {
        let chunks = self.states.chunks(256).collect();
        let hashed = parallel::in_parallel(threads, chunks, |views: &[V]| {
            views
                .iter()
                .map(|view| digest::hash_state(&show(view)))
                .collect::<Vec<_>>()
        });
        let states: Vec<u64> = hashed.into_iter().flatten().collect();
        Digest {
            states: self.states.len(),
            steps: self.steps.len(),
            hash: digest::hash_graph(&states, &self.actions, &self.init, &self.steps),
        }
    }
}

/// Sorts steps, each kept once. Most often they are sorted already, which costs one look.
fn sort_steps(steps: &mut Vec<Step>) {
    let key = |(from, action, to): &(u32, u32, u32)| {
        u128::from(*from) << 64 | u128::from(*action) << 32 | u128::from(*to)
    };
    if !steps.is_sorted_by(|a, b| key(a) < key(b)) {
        steps.sort_unstable_by_key(key);
        steps.dedup();
    }
}

/// `items` sorted, and the new place of each old one.
fn sorted<T: Ord>(items: Vec<T>) -> (Vec<T>, Vec<u32>) {
    let mut numbered: Vec<(T, u32)> = items.into_iter().zip(0..).collect();
    numbered.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut place = vec![0; numbered.len()];
    for ((_, old), new) in numbered.iter().zip(0..) {
        place[*old as usize] = new;
    }
    (numbered.into_iter().map(|(item, _)| item).collect(), place)
}
