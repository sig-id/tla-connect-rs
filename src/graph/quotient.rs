//! A graph read through a view: which steps each view takes, and whether every state
//! with that view takes them.

use super::Step;

/// The steps out of each state, one list after another.
#[derive(Debug, Clone)]
pub(super) struct Edges {
    /// Where the steps of each state start in `steps`, and at the end their count.
    start: Vec<usize>,
    /// The action and the state it leads to.
    steps: Vec<(u32, u32)>,
}

impl Default for Edges {
    fn default() -> Self {
        Self {
            start: vec![0],
            steps: Vec::new(),
        }
    }
}

impl Edges {
    /// Adds a step of the state that is being added.
    pub(super) fn push(&mut self, action: u32, to: u32) {
        self.steps.push((action, to));
    }

    /// The state that is being added has no more steps.
    pub(super) fn end_state(&mut self) {
        self.start.push(self.steps.len());
    }

    /// From steps `(from, action, to)` in any order.
    pub(super) fn new(states: usize, edges: Vec<Step>) -> Self {
        let mut start = vec![0; states + 1];
        for (from, _, _) in &edges {
            start[*from as usize + 1] += 1;
        }
        for at in 0..states {
            start[at + 1] += start[at];
        }
        let mut free = start.clone();
        let mut steps = vec![(0, 0); edges.len()];
        for (from, action, to) in edges {
            let place = &mut free[from as usize];
            steps[*place] = (action, to);
            *place += 1;
        }
        Self { start, steps }
    }

    pub(super) fn of(&self, state: usize) -> &[(u32, u32)] {
        &self.steps[self.start[state]..self.start[state + 1]]
    }

    /// Gives every action another number.
    pub(super) fn rename(&mut self, actions: &[u32]) {
        for (action, _) in &mut self.steps {
            *action = actions[*action as usize];
        }
    }

    pub(super) fn states(&self) -> usize {
        self.start.len() - 1
    }
}

/// A state that does not take what another state with its view takes.
#[derive(Debug)]
pub(super) struct Gap {
    pub(super) state: usize,
    /// The action and the view it leads to.
    pub(super) missing: Vec<(u32, u32)>,
}

/// The steps `(from, action, to)` between classes, sorted, and how many states have a step
/// inside their class to take. `class` gives the class of each state.
///
/// Every state of a class must take each step of the class that leaves it, at once or
/// after steps inside the class, unless the step is not `owed`. A step inside a class is
/// kept from the class to itself, and is owed by none.
pub(super) fn quotient(
    class: &[u32],
    classes: usize,
    edges: &Edges,
    owed: impl Fn(u32, u32, u32) -> bool,
) -> Result<(Vec<Step>, usize), Gap> {
    let mut steps = Vec::with_capacity(edges.steps.len());
    for state in 0..edges.states() {
        let from = class[state];
        steps.extend(
            edges
                .of(state)
                .iter()
                .map(|(action, to)| (from, *action, class[*to as usize])),
        );
    }
    super::sort_steps(&mut steps);
    let mut start = vec![0; classes + 1];
    for (from, _, _) in &steps {
        start[*from as usize + 1] += 1;
    }
    for at in 0..classes {
        start[at + 1] += start[at];
    }

    let mut hidden = 0;
    // The state whose search saw each state last: a set that need not be emptied.
    let mut seen = vec![usize::MAX; edges.states()];
    let mut pending = Vec::new();
    let mut takes = Vec::new();
    for state in 0..edges.states() {
        let own = class[state];
        takes.clear();
        seen[state] = state;
        pending.push(state);
        let mut reached = 1;
        while let Some(at) = pending.pop() {
            for (action, to) in edges.of(at) {
                let (to, class) = (*to as usize, class[*to as usize]);
                if class != own {
                    takes.push((*action, class));
                } else if seen[to] != state {
                    seen[to] = state;
                    reached += 1;
                    pending.push(to);
                }
            }
        }
        hidden += usize::from(reached > 1);
        takes.sort_unstable();
        takes.dedup();
        let due = &steps[start[own as usize]..start[own as usize + 1]];
        let missing: Vec<(u32, u32)> = due
            .iter()
            .filter(|(_, action, to)| *to != own && takes.binary_search(&(*action, *to)).is_err())
            .filter(|(from, action, to)| owed(*from, *action, *to))
            .map(|(_, action, to)| (*action, *to))
            .collect();
        if !missing.is_empty() {
            return Err(Gap { state, missing });
        }
    }
    Ok((steps, hidden))
}
