//! The exploration of an implementation, and what it is held to.

use super::fingerprint::{fingerprint, FingerprintMap};
use super::parallel::available_threads;
use super::pipeline::in_order;
use super::quotient::Edges;
use super::walk::{Label, Walk};
use super::{Digest, GraphDriver, GraphError, StateGraph, Step, INTERNAL};
use std::collections::hash_map::Entry;
use std::fmt::Write as _;
use std::hash::Hash;
use std::path::Path;
use std::sync::{PoisonError, RwLock};

/// How many differences of each kind a report shows.
const SHOWN: usize = 3;

/// The bounds of an exploration.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ExploreConfig {
    /// How many worlds may be found, answers apart. One more is an error, never a partial
    /// result.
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
pub struct Exploration<V, A> {
    graph: StateGraph<V, A>,
    walk: Walk,
    hidden: usize,
    threads: usize,
}

/// Explores the implementation completely, breadth first.
///
/// A world is expanded once, however many answers lead to it: what it does next does not
/// depend on them. The graph has a state for each view and answer that are reached together.
///
/// States with one view and one answer must take the same steps, at once or after steps the
/// view does not show ([`GraphError::NotUniform`]): otherwise some world would lack a step,
/// and the graph of views would hide it.
///
/// A world is kept as a hash of 128 bits. Among a hundred million worlds, the chance that
/// any two are mistaken for one is about 10⁻²³.
pub fn explore<D: GraphDriver>(
    driver: &D,
    config: &ExploreConfig,
) -> Result<Exploration<D::View, D::Answer>, GraphError> {
    let threads = config.threads.max(1);
    let limit = config.max_states.min(u32::MAX as usize);
    let found = RwLock::new(FingerprintMap::default());
    let mut read = Read::<D>::default();
    let mut init = Vec::new();
    let mut worlds = Vec::new();
    for (world, answer) in driver.init() {
        let mut found = found.write().unwrap_or_else(PoisonError::into_inner);
        let world = number(&mut found, limit, fingerprint(&world), world, &mut worlds)?;
        init.push((world, read.labels.answer(answer)));
    }
    if init.is_empty() {
        return Err(GraphError::NoInitialState);
    }
    // Worlds are expanded by all threads, and what they found is numbered in the order of
    // the queue. So every world has the number a search on one thread gives it.
    let read = in_order(
        threads,
        worlds,
        read,
        |chunk| expand(driver, &found, chunk),
        |read, expanded| read.take(&found, limit, expanded),
    )?;
    drop(found);
    let Read {
        labels,
        views,
        mut class,
        edges,
        ..
    } = read;

    // From here on views, answers and actions are numbered in their order, as the graph
    // has them.
    let (views, place) = super::sorted(views);
    for at in &mut class {
        *at = place[*at as usize];
    }
    let (answers, answer_place) = super::sorted(labels.answers);
    let (names, name_place) = super::sorted(labels.names);
    let labels = labels
        .labels
        .into_iter()
        .map(|label| Label {
            action: name_place[label.action as usize],
            answer: label.answer.map(|at| answer_place[at as usize]),
        })
        .collect();
    for (_, answer) in &mut init {
        *answer = answer_place[*answer as usize];
    }
    let walk = Walk {
        init,
        class,
        edges,
        labels,
        names,
    };
    let owed = |from: (u32, u32), action: u32, to: (u32, u32)| {
        let state = |(view, answer): (u32, u32)| (&views[view as usize], &answers[answer as usize]);
        driver.owed(state(from), walk.names[action as usize], state(to))
    };
    let quotient = walk.quotient(views.len(), owed)?.map_err(|gap| {
        let show = |(view, answer): (u32, u32)| {
            driver.show(&views[view as usize], &answers[answer as usize])
        };
        GraphError::NotUniform {
            view: show(gap.state),
            missing: gap
                .missing
                .iter()
                .take(SHOWN)
                .map(|(action, to)| {
                    format!("\n  {} to {}", walk.names[*action as usize], show(*to))
                })
                .collect(),
            path: walk.path_to(|world, answer| (world, answer) == gap.world),
        }
    })?;
    let actions = walk.names.iter().map(|name| (*name).to_owned()).collect();
    Ok(Exploration {
        graph: StateGraph::new(
            views,
            answers,
            quotient.states,
            actions,
            quotient.init,
            quotient.steps,
        ),
        walk,
        hidden: quotient.hidden,
        threads,
    })
}

/// The number of a world, which is a new one where it was not found before. Then the world
/// is added to `new`.
fn number<W>(
    found: &mut FingerprintMap<u32>,
    limit: usize,
    print: u128,
    world: W,
    new: &mut Vec<W>,
) -> Result<u32, GraphError> {
    let fresh = found.len();
    match found.entry(print) {
        Entry::Occupied(known) => Ok(*known.get()),
        Entry::Vacant(_) if fresh >= limit => Err(GraphError::StateLimit { max: limit }),
        Entry::Vacant(place) => {
            place.insert(fresh as u32);
            new.push(world);
            Ok(fresh as u32)
        }
    }
}

/// What the worlds expanded so far are and do, in the order of their numbers.
struct Read<D: GraphDriver> {
    labels: Labels<D::Answer>,
    views: Vec<D::View>,
    view_ids: FingerprintMap<u32>,
    class: Vec<u32>,
    edges: Edges,
}

impl<D: GraphDriver> Default for Read<D> {
    fn default() -> Self {
        Self {
            labels: Labels::default(),
            views: Vec::new(),
            view_ids: FingerprintMap::default(),
            class: Vec::new(),
            edges: Edges::default(),
        }
    }
}

impl<D: GraphDriver> Read<D> {
    /// Adds the next worlds, and gives those they found.
    fn take(
        &mut self,
        found: &RwLock<FingerprintMap<u32>>,
        limit: usize,
        expanded: Expanded<D>,
    ) -> Result<Vec<D::World>, GraphError> {
        let label: Vec<u32> = expanded
            .labels
            .into_iter()
            .map(|(action, answer)| self.labels.label(action, answer))
            .collect();
        let mut worlds = Vec::new();
        let mut new = Vec::with_capacity(expanded.new.len());
        if !expanded.new.is_empty() {
            let mut found = found.write().unwrap_or_else(PoisonError::into_inner);
            for (print, world) in expanded.new {
                new.push(number(&mut found, limit, print, world, &mut worlds)?);
            }
        }
        let mut steps = expanded.steps.into_iter();
        let mut start = 0;
        for (view, print, end) in expanded.worlds {
            let from = self.class.len() as u32;
            let next = self.views.len() as u32;
            let at = *self.view_ids.entry(print).or_insert(next);
            if at == next {
                self.views.push(view);
            }
            self.class.push(at);
            for (name, reached) in steps.by_ref().take(end - start) {
                let to = match reached {
                    Reached::Same => from,
                    Reached::Known(at) => at,
                    Reached::New(at) => new[at as usize],
                };
                self.edges.push(label[name as usize], to);
            }
            self.edges.end_state();
            start = end;
        }
        Ok(worlds)
    }
}

/// Every action and answer of the steps so far, each kept once.
struct Labels<A> {
    names: Vec<&'static str>,
    answers: Vec<A>,
    answer_ids: FingerprintMap<u32>,
    labels: Vec<Label>,
    label_ids: std::collections::HashMap<Label, u32>,
}

impl<A> Default for Labels<A> {
    fn default() -> Self {
        Self {
            names: Vec::new(),
            answers: Vec::new(),
            answer_ids: FingerprintMap::default(),
            labels: Vec::new(),
            label_ids: std::collections::HashMap::new(),
        }
    }
}

impl<A: Hash> Labels<A> {
    fn answer(&mut self, answer: A) -> u32 {
        let fresh = self.answers.len() as u32;
        let at = *self.answer_ids.entry(fingerprint(&answer)).or_insert(fresh);
        if at == fresh {
            self.answers.push(answer);
        }
        at
    }

    fn label(&mut self, action: &'static str, answer: Option<A>) -> u32 {
        // There are few actions, so they are looked through.
        let known = self.names.iter().position(|name| *name == action);
        let action = known.unwrap_or_else(|| {
            self.names.push(action);
            self.names.len() - 1
        }) as u32;
        let label = Label {
            action,
            answer: answer.map(|answer| self.answer(answer)),
        };
        let fresh = self.labels.len() as u32;
        let at = *self.label_ids.entry(label).or_insert(fresh);
        if at == fresh {
            self.labels.push(label);
        }
        at
    }
}

/// Takes the steps of a world from [`GraphDriver::steps`].
///
/// A step is hashed as it comes, and its world is dropped at once where it is known. Most
/// are, so a driver should push each step when it has made it, and keep none.
#[derive(Debug)]
pub struct Steps<'a, W, A> {
    found: &'a RwLock<FingerprintMap<u32>>,
    labels: Vec<(&'static str, Option<A>)>,
    label_ids: FingerprintMap<u32>,
    taken: Vec<(u32, Reached)>,
    /// The worlds that may be new, each once.
    new: Vec<(u128, W)>,
    new_ids: FingerprintMap<u32>,
}

#[derive(Debug, Clone, Copy)]
enum Reached {
    /// The world the step leaves.
    Same,
    /// A world that had its number already.
    Known(u32),
    /// A place in [`Steps::new`].
    New(u32),
}

impl<W: Hash, A: Hash> Steps<'_, W, A> {
    /// Adds a step: the name of its action, what it was answered and the world it leads to.
    pub fn push(&mut self, action: &'static str, answer: A, world: W) {
        let reached = self.reach(world);
        self.add(action, Some(answer), reached);
    }

    /// Adds a step that leaves the world as it was, as a refusal does. It is
    /// [`push`](Self::push) with an equal world, at no cost: the driver must be sure that
    /// nothing changed.
    pub fn stay(&mut self, action: &'static str, answer: A) {
        self.add(action, Some(answer), Reached::Same);
    }

    /// Adds a step that is not answered: the last answer stands.
    pub fn push_unanswered(&mut self, action: &'static str, world: W) {
        let reached = self.reach(world);
        self.add(action, None, reached);
    }

    /// Adds a step the specification knows nothing of, such as the flush of a cache.
    ///
    /// It may not change the view: where it does, it is reported as a step the
    /// specification does not take. The steps of a world count for every world that reaches
    /// it by such steps.
    pub fn internal(&mut self, world: W) {
        self.push_unanswered(INTERNAL, world);
    }

    fn reach(&mut self, world: W) -> Reached {
        let print = fingerprint(&world);
        let found = self.found.read().unwrap_or_else(PoisonError::into_inner);
        let known = found.get(&print).copied();
        drop(found);
        if let Some(at) = known {
            return Reached::Known(at);
        }
        let fresh = self.new.len() as u32;
        let at = *self.new_ids.entry(print).or_insert(fresh);
        if at == fresh {
            self.new.push((print, world));
        }
        Reached::New(at)
    }

    fn add(&mut self, action: &'static str, answer: Option<A>, reached: Reached) {
        let fresh = self.labels.len() as u32;
        let print = fingerprint(&(action, &answer));
        let label = *self.label_ids.entry(print).or_insert(fresh);
        if label == fresh {
            self.labels.push((action, answer));
        }
        self.taken.push((label, reached));
    }
}

/// What the driver says of some worlds.
struct Expanded<D: GraphDriver> {
    /// For each world its view, the fingerprint of the view, and where its steps end.
    worlds: Vec<(D::View, u128, usize)>,
    labels: Vec<(&'static str, Option<D::Answer>)>,
    /// Places in `labels`, and where each step leads.
    steps: Vec<(u32, Reached)>,
    new: Vec<(u128, D::World)>,
}

/// All that is asked of the driver about some worlds. Each world comes here once.
fn expand<D: GraphDriver>(
    driver: &D,
    found: &RwLock<FingerprintMap<u32>>,
    worlds: Vec<D::World>,
) -> Expanded<D> {
    let mut steps = Steps {
        found,
        labels: Vec::new(),
        label_ids: FingerprintMap::default(),
        taken: Vec::new(),
        new: Vec::new(),
        new_ids: FingerprintMap::default(),
    };
    let expand = |world: D::World| {
        driver.inspect(&world);
        let view = driver.view(&world);
        driver.steps(&world, &mut steps);
        let print = fingerprint(&view);
        (view, print, steps.taken.len())
    };
    let worlds = worlds.into_iter().map(expand).collect();
    Expanded {
        worlds,
        labels: steps.labels,
        steps: steps.taken,
        new: steps.new,
    }
}

impl<V: Ord + Sync, A: Ord + Sync> Exploration<V, A> {
    /// The graph of the implementation's views and answers.
    pub fn graph(&self) -> &StateGraph<V, A> {
        &self.graph
    }

    /// How many worlds the implementation has, whatever answers lead to them.
    pub fn worlds(&self) -> usize {
        self.walk.class.len()
    }

    /// How many pairs of a world and an answer that leads to it have a step the view does
    /// not show.
    pub fn worlds_with_hidden_steps(&self) -> usize {
        self.hidden
    }

    /// The digest of the graph.
    pub fn digest<D: GraphDriver<View = V, Answer = A>>(&self, driver: &D) -> Digest {
        self.graph
            .digest(self.threads, |view, answer| driver.show(view, answer))
    }

    /// Holds the implementation to its specification: the same initial states, the same
    /// states and the same steps. A difference is reported with the shortest way to it.
    pub fn compare<D: GraphDriver<View = V, Answer = A>>(
        &self,
        driver: &D,
        spec: &StateGraph<V, A>,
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
    pub fn check_digest<D: GraphDriver<View = V, Answer = A>>(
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

    fn differences<D: GraphDriver<View = V, Answer = A>>(
        &self,
        driver: &D,
        spec: &StateGraph<V, A>,
    ) -> String {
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
        let spec_state = code.states_in(spec);
        let code_state = spec.states_in(code);
        let spec_action = places(&code.actions, &spec.actions);
        let code_action = places(&spec.actions, &code.actions);

        let text = |graph: &StateGraph<V, A>, at: u32| {
            let (view, answer) = graph.state(at);
            driver.show(view, answer)
        };
        let reached = |state: u32| {
            let (view, answer) = code.states[state as usize];
            self.walk
                .path_to(|world, last| (self.walk.class[world as usize], last) == (view, answer))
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
                .map(|at| format!("{}\n    reached by: {}", text(code, *at), reached(*at)))
                .collect(),
        );
        let missing: Vec<u32> = (0..spec.states.len() as u32)
            .filter(|at| code_state[*at as usize].is_none())
            .collect();
        section(
            "the specification reaches states the implementation does not",
            missing.len(),
            missing
                .iter()
                .take(SHOWN)
                .map(|at| text(spec, *at))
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
                only.iter().take(SHOWN).map(|at| text(one, **at)).collect(),
            );
        }

        let only = |one: &StateGraph<V, A>,
                    two: &StateGraph<V, A>,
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
        let show = |graph: &StateGraph<V, A>, (from, name, to): (u32, u32, u32)| {
            format!(
                "{} from {}\n    to {}",
                graph.actions[name as usize],
                text(graph, from),
                text(graph, to)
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
        let (from, to) = (
            self.graph.states[from as usize],
            self.graph.states[to as usize],
        );
        let walk = &self.walk;
        walk.path_to(|world, answer| {
            (walk.class[world as usize], answer) == from
                && walk.edges.of(world as usize).iter().any(|(label, next)| {
                    let label = walk.labels[*label as usize];
                    walk.names[label.action as usize] == name
                        && (walk.class[*next as usize], label.answer.unwrap_or(answer)) == to
                })
        })
    }
}

/// The place in `other` of each of `items`. Both are sorted.
pub(super) fn places<T: Ord>(items: &[T], other: &[T]) -> Vec<Option<u32>> {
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
