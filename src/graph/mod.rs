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
//!    With the `nixie` feature, `spec_graph` does this and the next in one, with no file.
//! 2. [`read_spec_graph`] reads it, and [`explore`] explores the implementation.
//! 3. [`Exploration::compare`] holds one to the other.
//! 4. [`Agreement::write_digest`] keeps a digest of the graph, and
//!    [`Exploration::check_digest`] holds later versions of the implementation to it, with
//!    no checker installed. A digest can be kept only of a graph that was compared.
//!
//! # Writing a driver
//!
//! - **A refusal is a step.** An implementation that refuses a call stays in its state. If
//!   the driver leaves the call out, a wrong refusal is never compared. Push it as a step
//!   under the name of the call, with its answer: [`Steps::stay`].
//! - **Keep the last answer out of the world.** It decides nothing that comes next, and a
//!   world that has it is explored once for each answer. [`GraphDriver::Answer`] puts it in
//!   the graph and costs next to nothing.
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
//!     // The specification keeps no answer.
//!     type Answer = ();
//!     type View = i64;
//!
//!     fn init(&self) -> Vec<(u8, ())> {
//!         vec![(0, ())]
//!     }
//!     fn steps(&self, n: &u8, steps: &mut Steps<'_, u8, ()>) {
//!         if *n == 1 {
//!             steps.push("Wrap", (), 0);
//!         } else {
//!             steps.push("Increment", (), n + 1);
//!         }
//!     }
//!     fn view(&self, n: &u8) -> i64 {
//!         i64::from(*n)
//!     }
//!     fn spec_view(&self, state: &SpecState<'_>) -> Result<(i64, ()), DriverError> {
//!         state
//!             .get("n")
//!             .and_then(|n| n.as_int())
//!             .map(|n| (n, ()))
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
#[cfg(feature = "nixie")]
mod nixie;
mod parallel;
mod pipeline;
mod quotient;
mod spec_graph;
mod value;
mod walk;

pub use checker::{write_spec_graph, Checker, SpecGraphConfig, SpecGraphConfigBuilder};
pub use digest::Digest;
pub use dot::{parse_spec_graph, read_spec_graph};
pub use explore::{explore, Agreement, Exploration, ExploreConfig, Steps};
#[cfg(feature = "nixie")]
pub use nixie::{spec_graph, SpecModel};
pub use spec_graph::SpecGraphBuilder;
pub use value::{SpecState, SpecValue};

use crate::error::DriverError;
use std::fmt::Debug;
use std::hash::Hash;
use std::path::PathBuf;
use thiserror::Error;

/// The name of a step the specification knows nothing of ([`Steps::internal`]).
pub const INTERNAL: &str = "";

/// An implementation whose every step can be listed.
///
/// The driver holds what does not change while exploring, such as the constants of the
/// configuration. The state that does change is [`GraphDriver::World`].
///
/// Several threads call the driver at once, each about another world.
pub trait GraphDriver: Sync {
    /// A state of the implementation, without the answer to the last call. Two states are
    /// one if their hashes are equal, so the hash must cover everything that decides what
    /// the implementation does next.
    type World: Hash + Send;
    /// What a step is answered, where the specification keeps the last answer in its state;
    /// `()` where it keeps none. What the implementation does next may not depend on it: an
    /// answer it remembers belongs in the world.
    type Answer: Ord + Hash + Debug + Send + Sync;
    /// The world as the specification sees it, without the answer. Several worlds may have
    /// one view.
    type View: Ord + Hash + Debug + Send + Sync;

    /// The states the implementation starts in, each with the answer the specification
    /// starts with.
    fn init(&self) -> Vec<(Self::World, Self::Answer)>;

    /// Pushes every step from `world`, under the name of the specification's action. It must
    /// depend on `world` alone.
    fn steps(&self, world: &Self::World, steps: &mut Steps<'_, Self::World, Self::Answer>);

    /// The implementation read as the specification.
    fn view(&self, world: &Self::World) -> Self::View;

    /// A state of the specification, as the same types.
    fn spec_view(&self, state: &SpecState<'_>) -> Result<(Self::View, Self::Answer), DriverError>;

    /// Shown every world once: the place to assert what the specification cannot say.
    fn inspect(&self, _world: &Self::World) {}

    /// Whether every world that is `from` must be able to take this step. Where it says no,
    /// it is enough that some world takes it: a step that waits for a clock, for one.
    fn owed(
        &self,
        _from: (&Self::View, &Self::Answer),
        _action: &str,
        _to: (&Self::View, &Self::Answer),
    ) -> bool {
        true
    }

    /// The text of a state, in digests and in reports. Different states need different
    /// texts, and a change of the text changes every digest.
    fn show(&self, view: &Self::View, answer: &Self::Answer) -> String {
        format!("{view:?} {answer:?}")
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

/// A state graph: views, each with the last answer, and the steps between them under the
/// names of their actions.
///
/// Two graphs of the same states and steps are equal, whatever order they were found in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateGraph<V, A> {
    /// Sorted, each once. Every one is in a state.
    views: Vec<V>,
    /// Sorted, each once. Every one is in a state.
    answers: Vec<A>,
    /// Places in `views` and `answers`; sorted, each once.
    states: Vec<(u32, u32)>,
    /// Sorted, each once.
    actions: Vec<String>,
    /// Places in `states`, sorted.
    init: Vec<u32>,
    /// `(from, action, to)`, as places in `states` and `actions`; sorted, each once.
    steps: Vec<Step>,
}

impl<V: Ord, A: Ord> StateGraph<V, A> {
    /// Puts a graph in its one order. `views`, `answers` and `states` are in it already, and
    /// the actions must each be distinct. An answer in no state, and an action that takes no
    /// step, are no part of the graph.
    fn new(
        views: Vec<V>,
        mut answers: Vec<A>,
        mut states: Vec<(u32, u32)>,
        actions: Vec<String>,
        mut init: Vec<u32>,
        mut steps: Vec<Step>,
    ) -> Self {
        let mut used = vec![false; answers.len()];
        for (_, answer) in &states {
            used[*answer as usize] = true;
        }
        let place = retain(&mut answers, &used);
        for (_, answer) in &mut states {
            *answer = place[*answer as usize];
        }

        let (mut actions, action) = sorted(actions);
        for (_, name, _) in &mut steps {
            *name = action[*name as usize];
        }
        let mut used = vec![false; actions.len()];
        for (_, name, _) in &steps {
            used[*name as usize] = true;
        }
        let place = retain(&mut actions, &used);
        for (_, name, _) in &mut steps {
            *name = place[*name as usize];
        }
        init.sort_unstable();
        init.dedup();
        sort_steps(&mut steps);
        Self {
            views,
            answers,
            states,
            actions,
            init,
            steps,
        }
    }

    fn state(&self, at: u32) -> (&V, &A) {
        let (view, answer) = self.states[at as usize];
        (&self.views[view as usize], &self.answers[answer as usize])
    }

    /// The place in `other` of each state.
    fn states_in(&self, other: &Self) -> Vec<Option<u32>> {
        let view = explore::places(&self.views, &other.views);
        let answer = explore::places(&self.answers, &other.answers);
        self.states
            .iter()
            .map(|(v, a)| {
                let state = (view[*v as usize]?, answer[*a as usize]?);
                other.states.binary_search(&state).ok().map(|at| at as u32)
            })
            .collect()
    }

    /// Every state, sorted: a view and the last answer.
    pub fn states(&self) -> impl ExactSizeIterator<Item = (&V, &A)> {
        (0..self.states.len() as u32).map(|at| self.state(at))
    }

    /// The initial states, sorted.
    pub fn initial_states(&self) -> impl ExactSizeIterator<Item = (&V, &A)> {
        self.init.iter().map(|at| self.state(*at))
    }

    /// Every action that takes a step, sorted.
    pub fn actions(&self) -> &[String] {
        &self.actions
    }

    /// Every step, sorted by the state it leaves, as places in [`states`](Self::states) and
    /// [`actions`](Self::actions): from, action, to. A step that changes nothing the view
    /// shows leads from a state to itself.
    pub fn steps(&self) -> &[(u32, u32, u32)] {
        &self.steps
    }

    fn digest(&self, threads: usize, show: impl Fn(&V, &A) -> String + Sync) -> Digest
    where
        V: Sync,
        A: Sync,
    {
        let chunks = self.states.chunks(256).collect();
        let hashed = parallel::in_parallel(threads, chunks, |states: &[(u32, u32)]| {
            states
                .iter()
                .map(|(view, answer)| {
                    digest::hash_state(&show(
                        &self.views[*view as usize],
                        &self.answers[*answer as usize],
                    ))
                })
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

/// Keeps the items that are used, and gives the new place of each old one.
fn retain<T>(items: &mut Vec<T>, used: &[bool]) -> Vec<u32> {
    let mut place = Vec::with_capacity(items.len());
    let mut kept = 0;
    for used in used {
        place.push(kept);
        kept += u32::from(*used);
    }
    let mut used = used.iter();
    items.retain(|_| used.next().is_some_and(|used| *used));
    place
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
