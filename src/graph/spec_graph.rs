//! The graph of a specification, made as its states and steps come in.

use super::fingerprint::{fingerprint, FingerprintMap};
use super::quotient::{quotient, Edges};
use super::{sorted, GraphDriver, GraphError, SpecState, StateGraph, Step};
use std::hash::Hash;

/// The name both checkers give a step no named action took: `UNCHANGED vars` in `Next`.
const NO_ACTION: &str = "Next";

/// Makes the graph of a specification from states and steps in any order.
///
/// A state is read through [`GraphDriver::spec_view`] as it comes and is not kept, so the
/// memory needed is that of the views, and not of the specification's states.
///
/// A view may leave variables of the specification out. That is sound only where they
/// decide no step the view keeps, so it is checked: states with one view must take the
/// same steps, at once or after steps the view does not show
/// ([`GraphError::ViewHidesGuard`]).
///
/// A step under the name `Next` that leaves its state as it was is dropped: it is the
/// specification saying that it may do nothing.
#[derive(Debug)]
pub struct SpecGraphBuilder<'d, D: GraphDriver> {
    driver: &'d D,
    views: Kept<D::View>,
    answers: Kept<D::Answer>,
    /// The view and the answer of each state.
    states: Vec<(u32, u32)>,
    init: Vec<u32>,
    /// The names of the variables, and a hash of each in every state: enough to say in what
    /// two states differ.
    variables: Vec<String>,
    values: Vec<u32>,
    actions: Vec<String>,
    /// The steps, and where those of the state that comes last begin.
    steps: Vec<Step>,
    last: usize,
}

/// Things that are each kept once, and numbered as they come.
#[derive(Debug)]
struct Kept<T> {
    items: Vec<T>,
    ids: FingerprintMap<u32>,
}

impl<T> Kept<T> {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            ids: FingerprintMap::default(),
        }
    }

    fn number(&mut self, print: u128, item: T) -> u32 {
        // There are no more of them than states, whose count is checked.
        let fresh = self.items.len() as u32;
        let at = *self.ids.entry(print).or_insert(fresh);
        if at == fresh {
            self.items.push(item);
        }
        at
    }
}

/// A state of the specification as the driver reads it.
pub(super) struct Read<D: GraphDriver> {
    view: (u128, D::View),
    answer: (u128, D::Answer),
    /// Each variable, with a hash of its value.
    variables: Vec<String>,
    values: Vec<u32>,
}

impl<D: GraphDriver> Read<D> {
    pub(super) fn of(driver: &D, state: &SpecState<'_>) -> Result<Self, GraphError> {
        let (view, answer) = driver.spec_view(state)?;
        let vars = state.vars();
        Ok(Self {
            view: (fingerprint(&view), view),
            answer: (fingerprint(&answer), answer),
            variables: vars.iter().map(|(name, _)| name.to_string()).collect(),
            values: vars.iter().map(|(_, value)| short(value)).collect(),
        })
    }
}

fn short(value: &impl Hash) -> u32 {
    (fingerprint(value) >> 96) as u32
}

impl<'d, D: GraphDriver> SpecGraphBuilder<'d, D> {
    #[must_use]
    pub fn new(driver: &'d D) -> Self {
        Self {
            driver,
            views: Kept::new(),
            answers: Kept::new(),
            states: Vec::new(),
            init: Vec::new(),
            variables: Vec::new(),
            values: Vec::new(),
            actions: Vec::new(),
            steps: Vec::new(),
            last: 0,
        }
    }

    /// Adds a state, and gives its number: the first is 0, the next is 1. Each state of the
    /// specification is to be added once.
    pub fn state(&mut self, initial: bool, state: &SpecState<'_>) -> Result<u32, GraphError> {
        self.add(initial, Read::of(self.driver, state)?)
    }

    pub(super) fn add(&mut self, initial: bool, state: Read<D>) -> Result<u32, GraphError> {
        let number = u32::try_from(self.states.len()).map_err(|_| GraphError::TooLarge)?;
        if number == 0 {
            self.variables = state.variables;
        } else if self.variables != state.variables {
            return Err(GraphError::BadDump(format!(
                "the first state has the variables {:?}, and another has {:?}",
                self.variables, state.variables
            )));
        }
        self.values.extend(state.values);
        let view = self.views.number(state.view.0, state.view.1);
        let answer = self.answers.number(state.answer.0, state.answer.1);
        self.states.push((view, answer));
        if initial {
            self.init.push(number);
        }
        Ok(number)
    }

    /// Adds a step between two states, by their numbers. A state may be added after a step
    /// to it, and a step may be added more than once.
    pub fn step(&mut self, from: u32, action: &str, to: u32) {
        if from == to && action == NO_ACTION {
            return;
        }
        // There are few actions, so they are looked through.
        let known = self.actions.iter().position(|known| known == action);
        let action = known.unwrap_or_else(|| {
            self.actions.push(action.to_owned());
            self.actions.len() - 1
        });
        // Checkers tell the steps of a state one after another, and many of them twice.
        if self.steps.last().is_some_and(|(last, _, _)| *last != from) {
            self.once();
        }
        self.steps.push((from, action as u32, to));
    }

    /// Keeps each step of the state that came last once.
    fn once(&mut self) {
        self.steps[self.last..].sort_unstable();
        let mut kept = self.last;
        for at in self.last..self.steps.len() {
            if kept == self.last || self.steps[at] != self.steps[kept - 1] {
                self.steps[kept] = self.steps[at];
                kept += 1;
            }
        }
        self.steps.truncate(kept);
        self.last = kept;
    }

    /// The graph, once every state and every step is added.
    pub fn finish(self) -> Result<StateGraph<D::View, D::Answer>, GraphError> {
        self.finish_as(|state| state as i64)
    }

    /// As [`finish`](Self::finish), with a state called by `name` in an error.
    pub(super) fn finish_as(
        mut self,
        name: impl Fn(usize) -> i64,
    ) -> Result<StateGraph<D::View, D::Answer>, GraphError> {
        self.once();
        let Self {
            views,
            answers,
            states: mut pairs,
            init,
            variables,
            values,
            actions,
            mut steps,
            ..
        } = self;
        if init.is_empty() {
            return Err(GraphError::BadDump("no state is initial".to_owned()));
        }
        let count = pairs.len();
        let unknown = steps
            .iter()
            .flat_map(|(from, _, to)| [*from, *to])
            .find(|state| *state as usize >= count);
        if let Some(state) = unknown {
            return Err(GraphError::BadDump(format!(
                "there is a step from or to state {state}, which was not added"
            )));
        }
        // Views and answers are numbered in their order, so that states sort as they do.
        drop(views.ids);
        let (views, view_place) = sorted(views.items);
        let (answers, answer_place) = sorted(answers.items);
        for (view, answer) in &mut pairs {
            *view = view_place[*view as usize];
            *answer = answer_place[*answer as usize];
        }
        let mut states = pairs.clone();
        states.sort_unstable();
        states.dedup();
        let class: Vec<u32> = super::explore::places(&pairs, &states)
            .into_iter()
            .flatten()
            .collect();
        drop(pairs);

        steps.shrink_to_fit();
        let edges = Edges::new(count, steps);
        let steps = quotient(&class, states.len(), &edges).map_err(|gap| {
            let (action, to) = gap.missing[0];
            let other = (0..count)
                .find(|s| {
                    let takes = |(a, t): &(u32, u32)| *a == action && class[*t as usize] == to;
                    class[*s] == class[gap.state] && edges.of(*s).iter().any(takes)
                })
                .unwrap_or(gap.state);
            let values = |state: usize| &values[state * variables.len()..][..variables.len()];
            GraphError::ViewHidesGuard {
                state: name(gap.state),
                other: name(other),
                action: actions[action as usize].clone(),
                variables: variables
                    .iter()
                    .zip(values(gap.state).iter().zip(values(other)))
                    .filter(|(_, (one, two))| one != two)
                    .map(|(variable, _)| variable.clone())
                    .collect(),
            }
        })?;
        let init = init.iter().map(|state| class[*state as usize]).collect();
        Ok(StateGraph::new(
            views, answers, states, actions, init, steps,
        ))
    }
}
