//! What was explored, with the answers put back into the states.
//!
//! The exploration keeps each world once and has the answers on the steps (a Mealy
//! machine). A specification has the last answer in its state (a Moore machine). Here the
//! one is read as the other: a state is a world and an answer that leads to it.

use super::quotient::Edges;
use super::{GraphError, Step, INTERNAL};

const NONE: u32 = u32::MAX;

/// What a step is named and answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Label {
    pub(super) action: u32,
    /// `None` where the last answer stands.
    pub(super) answer: Option<u32>,
}

/// The worlds and the steps between them. Views, answers and actions are numbers.
#[derive(Debug)]
pub(super) struct Walk {
    /// The worlds it starts in, each with the answer it starts with.
    pub(super) init: Vec<(u32, u32)>,
    /// The view of each world.
    pub(super) class: Vec<u32>,
    /// The steps of each world: a place in `labels` and a world.
    pub(super) edges: Edges,
    pub(super) labels: Vec<Label>,
    pub(super) names: Vec<&'static str>,
}

/// Each world with each answer that leads to it, in the order of a search breadth first.
struct Pairs {
    world: Vec<u32>,
    answer: Vec<u32>,
    /// The first pair of each world, and for each pair another of its world.
    first: Vec<u32>,
    next: Vec<u32>,
}

impl Pairs {
    fn answers(&self, world: u32) -> impl Iterator<Item = u32> + '_ {
        let mut at = self.first[world as usize];
        std::iter::from_fn(move || {
            let pair = (at != NONE).then_some(at as usize)?;
            at = self.next[pair];
            Some(self.answer[pair])
        })
    }

    /// Whether the pair is new.
    fn add(&mut self, world: u32, answer: u32) -> Result<bool, GraphError> {
        // A world has few answers, so they are looked through.
        if self.answers(world).any(|known| known == answer) {
            return Ok(false);
        }
        let fresh = u32::try_from(self.world.len())
            .ok()
            .filter(|at| *at != NONE)
            .ok_or(GraphError::TooLarge)?;
        self.world.push(world);
        self.answer.push(answer);
        // The first of a world stays the first.
        let first = self.first[world as usize];
        if first == NONE {
            self.first[world as usize] = fresh;
            self.next.push(NONE);
        } else {
            self.next.push(self.next[first as usize]);
            self.next[first as usize] = fresh;
        }
        Ok(true)
    }
}

/// The graph of views and answers.
pub(super) struct Quotient {
    /// Each view with each answer it is reached with, sorted.
    pub(super) states: Vec<(u32, u32)>,
    /// Places in `states`.
    pub(super) init: Vec<u32>,
    pub(super) steps: Vec<Step>,
    /// How many pairs have a step to another world of their state.
    pub(super) hidden: usize,
}

/// A world that does not take what another with its view and answer takes.
pub(super) struct Gap {
    /// The world and the answer.
    pub(super) world: (u32, u32),
    /// The view and the answer.
    pub(super) state: (u32, u32),
    /// The action and the state it leads to.
    pub(super) missing: Vec<(u32, (u32, u32))>,
}

/// A step out of a view: the action, the answer or `NONE`, and the view it leads to.
type Move = (u32, u32, u32);

impl Walk {
    /// Calls `found` with each new pair, the pair it was reached from and the action, until
    /// `found` says that it is enough.
    fn search(
        &self,
        mut found: impl FnMut(u32, u32, Option<(u32, u32)>) -> bool,
    ) -> Result<Pairs, GraphError> {
        let mut pairs = Pairs {
            world: Vec::new(),
            answer: Vec::new(),
            first: vec![NONE; self.class.len()],
            next: Vec::new(),
        };
        for (world, answer) in &self.init {
            if pairs.add(*world, *answer)? && found(*world, *answer, None) {
                return Ok(pairs);
            }
        }
        let mut at = 0;
        while at < pairs.world.len() {
            let (world, last) = (pairs.world[at], pairs.answer[at]);
            // Where an answered step leads does not depend on the last answer, so the first
            // pair of a world has found it for all.
            let first = pairs.first[world as usize] == at as u32;
            for (label, to) in self.edges.of(world as usize) {
                let label = self.labels[*label as usize];
                let answer = match label.answer {
                    Some(answer) if first => answer,
                    Some(_) => continue,
                    None => last,
                };
                if pairs.add(*to, answer)? && found(*to, answer, Some((at as u32, label.action))) {
                    return Ok(pairs);
                }
            }
            at += 1;
        }
        Ok(pairs)
    }

    /// The actions that lead to the first world and answer that are `wanted`: a shortest
    /// way, since the search is breadth first.
    pub(super) fn path_to(&self, wanted: impl Fn(u32, u32) -> bool) -> String {
        let mut parent = Vec::new();
        let mut reached = false;
        let search = self.search(|world, answer, from| {
            parent.push(from);
            reached = wanted(world, answer);
            reached
        });
        if search.is_err() || !reached {
            return String::new();
        }
        let mut way = Vec::new();
        let mut at = parent.len() - 1;
        // A parent is always an earlier pair, so this ends.
        while let Some((from, action)) = parent[at] {
            way.push(match self.names[action as usize] {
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

    /// The steps of a world as its view shows them, sorted, each once.
    fn moves(&self, world: u32, moves: &mut Vec<Move>) {
        moves.clear();
        moves.extend(self.edges.of(world as usize).iter().map(|(label, to)| {
            let label = self.labels[*label as usize];
            (
                label.action,
                label.answer.unwrap_or(NONE),
                self.class[*to as usize],
            )
        }));
        moves.sort_unstable();
        moves.dedup();
    }

    /// Whether a step with this answer, from a world whose last answer is `last` to one of
    /// the same view, shows nothing but itself.
    fn keeps(&self, label: u32, last: u32) -> bool {
        self.labels[label as usize]
            .answer
            .is_none_or(|answer| answer == last)
    }

    /// Reads worlds with one view and one answer as one state. Each must take every step
    /// that another of its state takes to leave it, at once or after steps inside the state,
    /// unless the step is not `owed`. A step inside a state is kept from the state to itself,
    /// and is owed by none.
    pub(super) fn quotient(
        &self,
        views: usize,
        owed: impl Fn((u32, u32), u32, (u32, u32)) -> bool,
    ) -> Result<Result<Quotient, Gap>, GraphError> {
        let pairs = self.search(|_, _, _| false)?;
        // The worlds of each view, one view after another.
        let mut start = vec![0usize; views + 1];
        for view in &self.class {
            start[*view as usize + 1] += 1;
        }
        for at in 0..views {
            start[at + 1] += start[at];
        }
        let mut free = start.clone();
        let mut worlds = vec![0u32; self.class.len()];
        for (world, view) in (0u32..).zip(&self.class) {
            worlds[free[*view as usize]] = world;
            free[*view as usize] += 1;
        }
        drop(free);
        let members = |view: usize| &worlds[start[view]..start[view + 1]];

        let mut states: Vec<(u32, u32)> = Vec::new();
        let mut first_state = Vec::with_capacity(views + 1);
        for view in 0..views {
            let begin = states.len();
            first_state.push(begin);
            for world in members(view) {
                for answer in pairs.answers(*world) {
                    // Few again.
                    if !states[begin..].contains(&(view as u32, answer)) {
                        states.push((view as u32, answer));
                    }
                }
            }
            states[begin..].sort_unstable();
        }
        first_state.push(states.len());
        let place = |state: (u32, u32)| -> u32 {
            let begin = first_state[state.0 as usize];
            let end = first_state[state.0 as usize + 1];
            match states[begin..end].binary_search(&state) {
                Ok(at) => (begin + at) as u32,
                // `search` followed every step from every pair.
                Err(_) => unreachable!("a step to a state that was not reached"),
            }
        };

        let mut hidden = 0;
        for (world, answer) in pairs.world.iter().zip(&pairs.answer) {
            let view = self.class[*world as usize];
            let inside = self.edges.of(*world as usize).iter().any(|(label, to)| {
                to != world && self.class[*to as usize] == view && self.keeps(*label, *answer)
            });
            hidden += usize::from(inside);
        }

        let mut steps: Vec<Step> = Vec::new();
        let mut moves = Vec::new();
        let mut other = Vec::new();
        let mut due: Vec<(u32, u32)> = Vec::new();
        for view in 0..views {
            let members = members(view);
            self.moves(members[0], &mut moves);
            // Worlds that take the same steps take them with any answer, so there is nothing
            // to look for. That is nearly every view.
            let alike = members[1..].iter().all(|world| {
                self.moves(*world, &mut other);
                other == moves
            });
            for at in first_state[view]..first_state[view + 1] {
                let (_, last) = states[at];
                due.clear();
                let add = |moves: &[Move], due: &mut Vec<(u32, u32)>| {
                    due.extend(moves.iter().map(|(action, answer, to)| {
                        let answer = if *answer == NONE { last } else { *answer };
                        (*action, place((*to, answer)))
                    }));
                };
                if alike {
                    add(&moves, &mut due);
                } else {
                    for world in members {
                        if pairs.answers(*world).any(|answer| answer == last) {
                            self.moves(*world, &mut other);
                            add(&other, &mut due);
                        }
                    }
                }
                due.sort_unstable();
                due.dedup();
                if !alike {
                    for world in members {
                        if !pairs.answers(*world).any(|answer| answer == last) {
                            continue;
                        }
                        let mut takes = Vec::new();
                        let mut seen = std::collections::HashSet::from([*world]);
                        let mut pending = vec![*world];
                        while let Some(from) = pending.pop() {
                            self.moves(from, &mut other);
                            add(&other, &mut takes);
                            for (label, to) in self.edges.of(from as usize) {
                                if self.class[*to as usize] as usize == view
                                    && self.keeps(*label, last)
                                    && seen.insert(*to)
                                {
                                    pending.push(*to);
                                }
                            }
                        }
                        takes.sort_unstable();
                        let state = (view as u32, last);
                        let missing: Vec<(u32, (u32, u32))> = due
                            .iter()
                            .filter(|step| {
                                step.1 as usize != at && takes.binary_search(step).is_err()
                            })
                            .map(|(action, to)| (*action, states[*to as usize]))
                            .filter(|(action, to)| owed(state, *action, *to))
                            .collect();
                        if !missing.is_empty() {
                            return Ok(Err(Gap {
                                world: (*world, last),
                                state,
                                missing,
                            }));
                        }
                    }
                }
                steps.extend(
                    due.iter()
                        .filter(|(action, to)| {
                            *to as usize != at || self.names[*action as usize] != INTERNAL
                        })
                        .map(|(action, to)| (at as u32, *action, *to)),
                );
            }
        }
        let init = self
            .init
            .iter()
            .map(|(world, answer)| place((self.class[*world as usize], *answer)))
            .collect();
        Ok(Ok(Quotient {
            states,
            init,
            steps,
            hidden,
        }))
    }
}
