//! The engine on machines made at random, held to a plain search that does nothing clever.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use tla_connect::graph::{
    explore, ExploreConfig, GraphDriver, GraphError, SpecState, Steps, INTERNAL,
};
use tla_connect::DriverError;

/// A step of a table: its name, its answer, or none where the last one stands, and where it
/// leads.
type Move = (&'static str, Option<u8>, usize);

/// A machine given as a table: the steps of each world, and the view of each.
#[derive(Debug)]
struct Table {
    init: Vec<(usize, u8)>,
    steps: Vec<Vec<Move>>,
    view: Vec<u8>,
}

impl GraphDriver for Table {
    type World = usize;
    type Answer = u8;
    type View = u8;
    fn init(&self) -> Vec<(usize, u8)> {
        self.init.clone()
    }
    fn steps(&self, world: &usize, steps: &mut Steps<'_, usize, u8>) {
        for (name, answer, next) in &self.steps[*world] {
            match answer {
                // Both ways to say it are the same step.
                Some(answer) if next == world && answer % 2 == 0 => steps.stay(name, *answer),
                Some(answer) => steps.push(name, *answer, *next),
                None if *name == INTERNAL => steps.internal(*next),
                None => steps.push_unanswered(name, *next),
            }
        }
    }
    fn view(&self, world: &usize) -> u8 {
        self.view[*world]
    }
    fn spec_view(&self, _: &SpecState<'_>) -> Result<(u8, u8), DriverError> {
        unreachable!()
    }
}

/// Numbers that look random and are the same in every run (xorshift).
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }
}

fn table(random: &mut Random) -> Table {
    let worlds = 1 + random.below(20);
    let views = 1 + random.below(8);
    let answers = 1 + random.below(3);
    let names = ["Go", "Stop", INTERNAL];
    let mut table = Table {
        init: (0..1 + random.below(2))
            .map(|_| (random.below(worlds), random.below(answers) as u8))
            .collect(),
        steps: Vec::new(),
        view: (0..worlds).map(|_| random.below(views) as u8).collect(),
    };
    for _ in 0..worlds {
        let steps = (0..random.below(4))
            .map(|_| {
                let name = names[random.below(3)];
                let answered = name != INTERNAL && random.below(4) > 0;
                let answer = answered.then(|| random.below(answers) as u8);
                (name, answer, random.below(worlds))
            })
            .collect();
        table.steps.push(steps);
    }
    // Half of them are made of worlds that are copies of others, so that many worlds of one
    // view take the same steps.
    if random.below(2) == 0 {
        for world in 1..worlds {
            if random.below(2) == 0 {
                let of = random.below(world);
                table.view[world] = table.view[of];
                table.steps[world] = table.steps[of].clone();
            }
        }
    }
    table
}

type State = (u8, u8);
type Found = BTreeSet<(State, &'static str, State)>;

/// What the documentation says an exploration is, step by step, with the last answer a part
/// of each state: the number of worlds, the states with hidden steps, the states and the
/// steps of the graph, or nothing where a state lacks a step.
fn plainly(table: &Table) -> Option<(usize, usize, BTreeSet<State>, Found)> {
    let steps = |(world, last): (usize, u8)| {
        table.steps[world]
            .iter()
            .map(move |(name, answer, next)| (*name, (*next, answer.unwrap_or(last))))
    };
    let mut found: BTreeSet<(usize, u8)> = table.init.iter().copied().collect();
    let mut queue: VecDeque<(usize, u8)> = found.iter().copied().collect();
    while let Some(state) = queue.pop_front() {
        for (_, next) in steps(state) {
            if found.insert(next) {
                queue.push_back(next);
            }
        }
    }
    let view = |(world, answer): (usize, u8)| (table.view[world], answer);
    let mut graph = Found::new();
    for state in &found {
        for (name, next) in steps(*state) {
            if view(*state) != view(next) || name != INTERNAL {
                graph.insert((view(*state), name, view(next)));
            }
        }
    }
    let mut hidden = 0;
    let mut takes: BTreeMap<State, BTreeSet<Vec<(&str, State)>>> = BTreeMap::new();
    for state in &found {
        let mut same = BTreeSet::from([*state]);
        let mut leaves = BTreeSet::new();
        loop {
            let mut more = same.clone();
            for (name, next) in same.iter().flat_map(|s| steps(*s)) {
                if view(next) == view(*state) {
                    more.insert(next);
                } else {
                    leaves.insert((name, view(next)));
                }
            }
            if more == same {
                break;
            }
            same = more;
        }
        hidden += usize::from(same.len() > 1);
        takes
            .entry(view(*state))
            .or_default()
            .insert(leaves.into_iter().collect());
    }
    let worlds: BTreeSet<usize> = found.iter().map(|(world, _)| *world).collect();
    let states = found.iter().map(|state| view(*state)).collect();
    takes
        .values()
        .all(|all| all.len() == 1)
        .then_some((worlds.len(), hidden, states, graph))
}

#[test]
fn the_engine_finds_what_a_plain_search_finds_on_any_number_of_threads() {
    let mut random = Random(0x5eed_1234_5678_9abc);
    let (mut uniform, mut not) = (0, 0);
    for _ in 0..4000 {
        let table = table(&mut random);
        let plain = plainly(&table);
        let mut digests = BTreeSet::new();
        for threads in [1, 3] {
            match (
                explore(&table, &ExploreConfig::new(100).threads(threads)),
                &plain,
            ) {
                (Ok(code), Some((worlds, hidden, states, steps))) => {
                    assert_eq!(code.worlds(), *worlds, "{table:?}");
                    assert_eq!(code.worlds_with_hidden_steps(), *hidden, "{table:?}");
                    let graph = code.graph();
                    let state: Vec<State> = graph.states().map(|(v, a)| (*v, *a)).collect();
                    assert_eq!(
                        state,
                        states.iter().copied().collect::<Vec<_>>(),
                        "{table:?}"
                    );
                    let found: Vec<_> = graph
                        .steps()
                        .iter()
                        .map(|(a, name, b)| {
                            let name = graph.actions()[*name as usize].as_str();
                            (state[*a as usize], name, state[*b as usize])
                        })
                        .collect();
                    let steps: Vec<_> = steps.iter().copied().collect();
                    assert_eq!(found, steps, "{table:?}");
                    digests.insert(code.digest(&table).to_string());
                    uniform += 1;
                }
                (Err(GraphError::NotUniform { .. }), None) => not += 1,
                (result, plain) => panic!("{table:?}\nfound {result:?}\nnot {plain:?}"),
            }
        }
        assert!(digests.len() <= 1, "{table:?}");
    }
    // Both outcomes are common enough to mean something.
    assert!(uniform > 1000 && not > 1000, "{uniform} uniform, {not} not");
}

/// A grid whose far corner is many batches away.
struct Grid(u32);

impl GraphDriver for Grid {
    type World = (u32, u32);
    type Answer = ();
    type View = (u32, u32);
    fn init(&self) -> Vec<((u32, u32), ())> {
        vec![((0, 0), ())]
    }
    fn steps(&self, (x, y): &(u32, u32), steps: &mut Steps<'_, (u32, u32), ()>) {
        steps.push("Right", (), ((x + 1) % self.0, *y));
        steps.push("Down", (), (*x, (y + 1) % self.0));
    }
    fn view(&self, world: &(u32, u32)) -> (u32, u32) {
        *world
    }
    fn spec_view(&self, _: &SpecState<'_>) -> Result<((u32, u32), ()), DriverError> {
        unreachable!()
    }
    fn inspect(&self, (x, y): &(u32, u32)) {
        assert!((*x, *y) != (self.0, self.0));
    }
}

#[test]
fn many_threads_find_the_same_graph() {
    let grid = Grid(200);
    let of = |threads: usize| explore(&grid, &ExploreConfig::new(40_000).threads(threads)).unwrap();
    let one = of(1);
    assert_eq!(one.worlds(), 40_000);
    assert_eq!(one.graph().steps().len(), 80_000);
    for threads in [2, 5, 16] {
        let many = of(threads);
        assert_eq!(many.graph(), one.graph());
        assert_eq!(many.digest(&grid), one.digest(&grid));
    }
    assert!(matches!(
        explore(&grid, &ExploreConfig::new(39_999).threads(5)),
        Err(GraphError::StateLimit { max: 39_999 })
    ));
}
