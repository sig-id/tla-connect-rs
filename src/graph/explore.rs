//! The exploration of an implementation, and what it is held to.

use super::fingerprint::{fingerprint, FingerprintMap};
use super::parallel::{available_threads, in_parallel};
use super::quotient::{quotient, Edges};
use super::{Digest, GraphDriver, GraphError, StateGraph, Step, INTERNAL};
use std::collections::hash_map::Entry;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::hash::Hash;
use std::path::Path;

/// How many differences of each kind a report shows.
const SHOWN: usize = 3;

/// How many worlds a thread takes at a time.
const CHUNK: usize = 32;
/// How many chunks for each thread are expanded before what they found is numbered. More
/// of them keep the threads busier, and hold more worlds at once.
const CHUNKS_PER_THREAD: usize = 8;

/// The bounds of an exploration.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ExploreConfig {
    /// How many worlds may be found. One more is an error, never a partial result.
    pub max_states: usize,
    /// How many threads call the driver. The result is the same for any number.
    pub threads: usize,
}

impl ExploreConfig {
    /// On one thread for each core this process may use.
    #[must_use]
    pub fn new(max_states: usize) -> Self {
        Self {
            max_states,
            threads: available_threads(),
        }
    }

    #[must_use]
    pub fn threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }
}

/// Everything an implementation can do, read through its view.
#[derive(Debug)]
pub struct Exploration<V> {
    graph: StateGraph<V>,
    hidden: usize,
    /// The place in `graph.states` of the view of each world.
    class: Vec<u32>,
    /// The steps of each world. Actions are places in `names`.
    edges: Edges,
    names: Vec<&'static str>,
    /// The world and the action each world was first reached by; `None` for an initial one.
    parent: Vec<Option<(u32, u32)>>,
    threads: usize,
}

/// Explores the implementation completely, breadth first.
///
/// Worlds with one view must take the same steps, at once or after steps the view does not
/// show ([`GraphError::NotUniform`]): otherwise some world would lack a step, and the graph
/// of views would hide it.
///
/// A world is kept as a hash of 128 bits. Among a hundred million worlds, the chance that
/// any two are mistaken for one is about 10⁻²³.
pub fn explore<D: GraphDriver>(
    driver: &D,
    config: &ExploreConfig,
) -> Result<Exploration<D::View>, GraphError> {
    let threads = config.threads.max(1);
    let mut search = Search {
        limit: config.max_states.min(u32::MAX as usize),
        found: FingerprintMap::default(),
        parent: Vec::new(),
        queue: VecDeque::new(),
    };
    let mut init = Vec::new();
    for world in driver.init() {
        init.push(search.number(fingerprint(&world), None, world)?);
    }
    if init.is_empty() {
        return Err(GraphError::NoInitialState);
    }

    let mut views: Vec<D::View> = Vec::new();
    let mut view_ids: FingerprintMap<u32> = FingerprintMap::default();
    let mut class: Vec<u32> = Vec::new();
    let mut names = Names::default();
    let mut edges = Edges::default();
    // Worlds are expanded a batch at a time, by all threads, and what they found is
    // numbered by this one, in the order of the queue. So every world has the number a
    // search on one thread gives it.
    while !search.queue.is_empty() {
        let batch = search.queue.len().min(threads * CHUNKS_PER_THREAD * CHUNK);
        let mut chunks = Vec::with_capacity(batch.div_ceil(CHUNK));
        let mut rest = search.queue.drain(..batch);
        loop {
            let chunk: Vec<D::World> = rest.by_ref().take(CHUNK).collect();
            if chunk.is_empty() {
                break;
            }
            chunks.push(chunk);
        }
        drop(rest);
        let found = &search.found;
        let expanded = in_parallel(threads, chunks, |chunk| expand(driver, found, chunk));
        for expanded in expanded {
            let mut steps = expanded.steps.into_iter();
            let mut new = expanded.new.into_iter();
            let mut start = 0;
            for (view, print, end) in expanded.worlds {
                let from = class.len() as u32;
                let next = views.len() as u32;
                let at = *view_ids.entry(print).or_insert(next);
                if at == next {
                    views.push(view);
                }
                class.push(at);
                for (name, reached) in steps.by_ref().take(end - start) {
                    let action = names.id(name);
                    let to = match reached {
                        Reached::Known(at) => at,
                        // `Steps::push` keeps a world for each of these.
                        Reached::New(print) => match new.next() {
                            Some(world) => search.number(print, Some((from, action)), world)?,
                            None => unreachable!("a step without its world"),
                        },
                    };
                    edges.push(action, to);
                }
                edges.end_state();
                start = end;
            }
        }
    }
    let Search { parent, found, .. } = search;
    drop((found, view_ids));
    // From here on views and actions are numbered in their order, as the graph has them.
    let (views, view_place) = super::sorted(views);
    for at in &mut class {
        *at = view_place[*at as usize];
    }
    let (names, name_place) = super::sorted(names.0);
    edges.rename(&name_place);
    let parent: Vec<Option<(u32, u32)>> = parent
        .into_iter()
        .map(|from| from.map(|(world, action)| (world, name_place[action as usize])))
        .collect();

    let owed = |from: u32, action: u32, to: u32| {
        driver.owed(
            &views[from as usize],
            names[action as usize],
            &views[to as usize],
        )
    };
    let (mut steps, hidden) =
        quotient(&class, views.len(), &edges, owed).map_err(|gap| GraphError::NotUniform {
            view: driver.show(&views[class[gap.state] as usize]),
            missing: gap
                .missing
                .iter()
                .take(SHOWN)
                .map(|(action, to)| {
                    format!(
                        "\n  {} to {}",
                        names[*action as usize],
                        driver.show(&views[*to as usize])
                    )
                })
                .collect(),
            path: path(&parent, &names, gap.state),
        })?;
    steps.retain(|(from, action, to)| from != to || names[*action as usize] != INTERNAL);
    let init = init
        .into_iter()
        .map(|world| class[world as usize])
        .collect();
    let actions = names.iter().map(|name| (*name).to_owned()).collect();
    Ok(Exploration {
        graph: StateGraph::new(views, actions, init, steps),
        hidden,
        class,
        edges,
        names,
        parent,
        threads,
    })
}

/// The worlds found so far, and those of them not yet expanded.
struct Search<W> {
    limit: usize,
    found: FingerprintMap<u32>,
    parent: Vec<Option<(u32, u32)>>,
    queue: VecDeque<W>,
}

impl<W> Search<W> {
    /// The number of a world, which is a new one where it was not found before.
    fn number(
        &mut self,
        print: u128,
        from: Option<(u32, u32)>,
        world: W,
    ) -> Result<u32, GraphError> {
        let fresh = self.found.len();
        match self.found.entry(print) {
            Entry::Occupied(known) => Ok(*known.get()),
            Entry::Vacant(_) if fresh >= self.limit => {
                Err(GraphError::StateLimit { max: self.limit })
            }
            Entry::Vacant(place) => {
                place.insert(fresh as u32);
                self.parent.push(from);
                self.queue.push_back(world);
                Ok(fresh as u32)
            }
        }
    }
}

/// Every name of an action, by its number. There are few, so they are looked through.
#[derive(Default)]
struct Names(Vec<&'static str>);

impl Names {
    fn id(&mut self, name: &'static str) -> u32 {
        // Most often it is the same constant, which needs no look at the letters.
        let found = self
            .0
            .iter()
            .position(|known| std::ptr::eq(*known, name))
            .or_else(|| self.0.iter().position(|known| *known == name));
        found.unwrap_or_else(|| {
            self.0.push(name);
            self.0.len() - 1
        }) as u32
    }
}

/// Takes the steps of a world from [`GraphDriver::steps`].
///
/// A step is hashed as it comes, and its world is dropped at once where it is known. Most
/// are, so a driver should push each step when it has made it, and keep none.
#[derive(Debug)]
pub struct Steps<'a, W> {
    found: &'a FingerprintMap<u32>,
    taken: Vec<(&'static str, Reached)>,
    /// The worlds that may be new, in the order of their steps.
    new: Vec<W>,
}

#[derive(Debug, Clone, Copy)]
enum Reached {
    /// A world that had its number before this batch.
    Known(u32),
    /// The fingerprint of the next world of [`Steps::new`].
    New(u128),
}

impl<W: Hash> Steps<'_, W> {
    /// Adds a step: the name of its action, or [`INTERNAL`], and the world it leads to.
    pub fn push(&mut self, action: &'static str, world: W) {
        let print = fingerprint(&world);
        let reached = match self.found.get(&print) {
            Some(at) => Reached::Known(*at),
            None => {
                self.new.push(world);
                Reached::New(print)
            }
        };
        self.taken.push((action, reached));
    }
}

/// What the driver says of some worlds.
struct Expanded<D: GraphDriver> {
    /// For each world its view, the fingerprint of the view, and where its steps end.
    worlds: Vec<(D::View, u128, usize)>,
    steps: Vec<(&'static str, Reached)>,
    new: Vec<D::World>,
}

/// All that is asked of the driver about some worlds. Each world comes here once.
fn expand<D: GraphDriver>(
    driver: &D,
    found: &FingerprintMap<u32>,
    worlds: Vec<D::World>,
) -> Expanded<D> {
    let mut steps = Steps {
        found,
        taken: Vec::new(),
        new: Vec::new(),
    };
    let expand = |world: D::World| {
        driver.inspect(&world);
        let view = driver.view(&world);
        driver.steps(&world, &mut steps);
        (fingerprint(&view), view, steps.taken.len())
    };
    let worlds = worlds
        .into_iter()
        .map(expand)
        .map(|(print, view, end)| (view, print, end))
        .collect();
    Expanded {
        worlds,
        steps: steps.taken,
        new: steps.new,
    }
}

/// The actions that lead to a world from an initial one: a shortest way, since the search
/// is breadth first.
fn path(parent: &[Option<(u32, u32)>], names: &[&'static str], world: usize) -> String {
    let mut way = Vec::new();
    let mut at = world;
    // A parent is always an earlier world, so this ends.
    while let Some((from, action)) = parent[at] {
        way.push(match names[action as usize] {
            INTERNAL => "(internal)",
            name => name,
        });
        at = from as usize;
    }
    way.reverse();
    if way.is_empty() {
        "no step (it is initial)".to_owned()
    } else {
        way.join(", ")
    }
}

impl<V: Ord + Sync> Exploration<V> {
    /// The graph of the implementation's views.
    pub fn graph(&self) -> &StateGraph<V> {
        &self.graph
    }

    /// How many states the implementation has, which is at least as many as its views.
    pub fn worlds(&self) -> usize {
        self.class.len()
    }

    /// How many of its states have a step the view does not show.
    pub fn worlds_with_hidden_steps(&self) -> usize {
        self.hidden
    }

    /// The digest of the graph.
    pub fn digest<D: GraphDriver<View = V>>(&self, driver: &D) -> Digest {
        self.graph.digest(self.threads, |view| driver.show(view))
    }

    /// Holds the implementation to its specification: the same initial states, the same
    /// states and the same steps. A difference is reported with the shortest way to it.
    pub fn compare<D: GraphDriver<View = V>>(
        &self,
        driver: &D,
        spec: &StateGraph<V>,
    ) -> Result<Agreement, GraphError> {
        if self.graph == *spec {
            Ok(Agreement {
                digest: self.digest(driver),
            })
        } else {
            Err(GraphError::Differ(self.differences(driver, spec)))
        }
    }

    /// Holds the graph to the digest in the file at `path`, which
    /// [`Agreement::write_digest`] wrote.
    pub fn check_digest<D: GraphDriver<View = V>>(
        &self,
        driver: &D,
        path: &Path,
    ) -> Result<(), GraphError> {
        let text = std::fs::read_to_string(path).map_err(|source| GraphError::Read {
            path: path.to_owned(),
            source,
        })?;
        let kept: Digest = text.parse()?;
        let found = self.digest(driver);
        if found == kept {
            Ok(())
        } else {
            Err(GraphError::DigestChanged {
                path: path.to_owned(),
                kept,
                found,
            })
        }
    }

    fn differences<D: GraphDriver<View = V>>(&self, driver: &D, spec: &StateGraph<V>) -> String {
        let code = &self.graph;
        let mut report = String::new();
        let mut section = |title: &str, count: usize, examples: Vec<String>| {
            if count > 0 {
                let _ = writeln!(report, "{title} ({count}):");
                for example in examples {
                    let _ = writeln!(report, "  {example}");
                }
            }
        };

        // The place of each state and action of the one graph in the other.
        let spec_state = places(&code.states, &spec.states);
        let code_state = places(&spec.states, &code.states);
        let spec_action = places(&code.actions, &spec.actions);
        let code_action = places(&spec.actions, &code.actions);

        let reached = |view: u32| {
            let world = self.class.iter().position(|class| *class == view);
            world.map_or_else(String::new, |world| path(&self.parent, &self.names, world))
        };
        let extra: Vec<u32> = (0..)
            .zip(&spec_state)
            .filter(|(_, at)| at.is_none())
            .map(|(at, _)| at)
            .collect();
        section(
            "the implementation reaches states the specification does not",
            extra.len(),
            extra
                .iter()
                .take(SHOWN)
                .map(|at| {
                    format!(
                        "{}\n    reached by: {}",
                        driver.show(&code.states[*at as usize]),
                        reached(*at)
                    )
                })
                .collect(),
        );
        let missing: Vec<usize> = (0..spec.states.len())
            .filter(|at| code_state[*at].is_none())
            .collect();
        section(
            "the specification reaches states the implementation does not",
            missing.len(),
            missing
                .iter()
                .take(SHOWN)
                .map(|at| driver.show(&spec.states[*at]))
                .collect(),
        );

        for (title, one, two, place) in [
            (
                "the implementation starts in states the specification does not",
                code,
                spec,
                &spec_state,
            ),
            (
                "the specification starts in states the implementation does not",
                spec,
                code,
                &code_state,
            ),
        ] {
            let only: Vec<&u32> = one
                .init
                .iter()
                .filter(|at| {
                    !place[**at as usize].is_some_and(|at| two.init.binary_search(&at).is_ok())
                })
                .collect();
            section(
                title,
                only.len(),
                only.iter()
                    .take(SHOWN)
                    .map(|at| driver.show(&one.states[**at as usize]))
                    .collect(),
            );
        }

        let only = |one: &StateGraph<V>,
                    two: &StateGraph<V>,
                    state: &[Option<u32>],
                    action: &[Option<u32>]| {
            let shared = |(from, name, to): &(u32, u32, u32)| {
                let step = (
                    state[*from as usize]?,
                    action[*name as usize]?,
                    state[*to as usize]?,
                );
                two.steps.binary_search(&step).ok()
            };
            one.steps
                .iter()
                .filter(|step| shared(step).is_none())
                .copied()
                .collect::<Vec<_>>()
        };
        let show = |graph: &StateGraph<V>, (from, name, to): (u32, u32, u32)| {
            format!(
                "{} from {}\n    to {}",
                graph.actions[name as usize],
                driver.show(&graph.states[from as usize]),
                driver.show(&graph.states[to as usize])
            )
        };
        let extra = only(code, spec, &spec_state, &spec_action);
        section(
            "the implementation takes steps the specification does not",
            extra.len(),
            extra
                .iter()
                .take(SHOWN)
                .map(|step| {
                    format!(
                        "{}\n    reached by: {}",
                        show(code, *step),
                        self.way_to(*step)
                    )
                })
                .collect(),
        );
        let missing = only(spec, code, &code_state, &code_action);
        section(
            "the specification takes steps the implementation does not",
            missing.len(),
            missing
                .iter()
                .take(SHOWN)
                .map(|step| show(spec, *step))
                .collect(),
        );
        report
    }

    /// The shortest way to a world that takes a step of the graph.
    fn way_to(&self, (from, action, to): Step) -> String {
        let name = self.graph.actions[action as usize].as_str();
        let takes = |world: usize| {
            self.class[world] == from
                && self.edges.of(world).iter().any(|(action, next)| {
                    self.names[*action as usize] == name && self.class[*next as usize] == to
                })
        };
        (0..self.class.len())
            .find(|world| takes(*world))
            .map_or_else(String::new, |world| path(&self.parent, &self.names, world))
    }
}

/// The place in `other` of each of `items`. Both are sorted.
fn places<T: Ord>(items: &[T], other: &[T]) -> Vec<Option<u32>> {
    items
        .iter()
        .map(|item| other.binary_search(item).ok().map(|at| at as u32))
        .collect()
}

/// An implementation and its specification have the same graph. Only
/// [`Exploration::compare`] makes one, so a digest is only ever kept of a graph that was
/// compared.
#[derive(Debug)]
pub struct Agreement {
    digest: Digest,
}

impl Agreement {
    pub fn digest(&self) -> Digest {
        self.digest
    }

    /// Keeps the digest in a file, for [`Exploration::check_digest`].
    pub fn write_digest(&self, path: &Path) -> Result<(), GraphError> {
        std::fs::write(path, format!("{}\n", self.digest)).map_err(|source| GraphError::Write {
            path: path.to_owned(),
            source,
        })
    }
}
