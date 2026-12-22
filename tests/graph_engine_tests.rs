//! The engine on machines made at random, held to a plain search that does nothing clever.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use tla_connect::graph::{
    explore, ExploreConfig, GraphDriver, GraphError, SpecState, Steps, INTERNAL,
};
use tla_connect::DriverError;

/// A machine given as a table: the steps of each world, and the view of each.
#[derive(Debug)]
struct Table {
    init: Vec<usize>,
    steps: Vec<Vec<(&'static str, usize)>>,
    view: Vec<u8>,
}

impl GraphDriver for Table {
    type World = usize;
    type View = u8;
    fn init(&self) -> Vec<usize> {
        self.init.clone()
    }
    fn steps(&self, world: &usize, steps: &mut Steps<'_, usize>) {
        for (name, next) in &self.steps[*world] {
            steps.push(name, *next);
        }
    }
    fn view(&self, world: &usize) -> u8 {
        self.view[*world]
    }
    fn spec_view(&self, _: &SpecState<'_>) -> Result<u8, DriverError> {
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
    let worlds = 1 + random.below(40);
    let views = 1 + random.below(12);
    let names = ["Go", "Stop", INTERNAL];
    Table {
        init: (0..1 + random.below(2))
            .map(|_| random.below(worlds))
            .collect(),
        steps: (0..worlds)
            .map(|_| {
                (0..random.below(4))
                    .map(|_| (names[random.below(3)], random.below(worlds)))
                    .collect()
            })
            .collect(),
        view: (0..worlds).map(|_| random.below(views) as u8).collect(),
    }
}

type Found = BTreeSet<(u8, &'static str, u8)>;

/// What the documentation says an exploration is, step by step: the number of worlds, those
/// with hidden steps and the steps of the graph, or nothing where a world lacks a step.
fn plainly(table: &Table) -> Option<(usize, usize, Found)> {
    let mut found: BTreeSet<usize> = table.init.iter().copied().collect();
    let mut queue: VecDeque<usize> = found.iter().copied().collect();
    while let Some(world) = queue.pop_front() {
        for (_, next) in &table.steps[world] {
            if found.insert(*next) {
                queue.push_back(*next);
            }
        }
    }
    let view = |world: usize| table.view[world];
    let mut steps = Found::new();
    for world in &found {
        for (name, next) in &table.steps[*world] {
            if view(*world) != view(*next) || *name != INTERNAL {
                steps.insert((view(*world), name, view(*next)));
            }
        }
    }
    let mut hidden = 0;
    let mut takes: BTreeMap<u8, BTreeSet<Vec<(&str, u8)>>> = BTreeMap::new();
    for world in &found {
        let mut same = BTreeSet::from([*world]);
        let mut leaves = BTreeSet::new();
        loop {
            let mut more = same.clone();
            for (name, next) in same.iter().flat_map(|w| &table.steps[*w]) {
                if view(*next) == view(*world) {
                    more.insert(*next);
                } else {
                    leaves.insert((*name, view(*next)));
                }
            }
            if more == same {
                break;
            }
            same = more;
        }
        hidden += usize::from(same.len() > 1);
        takes
            .entry(view(*world))
            .or_default()
            .insert(leaves.into_iter().collect());
    }
    takes
        .values()
        .all(|all| all.len() == 1)
        .then_some((found.len(), hidden, steps))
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
                (Ok(code), Some((worlds, hidden, steps))) => {
                    assert_eq!(code.worlds(), *worlds, "{table:?}");
                    assert_eq!(code.worlds_with_hidden_steps(), *hidden, "{table:?}");
                    let found: Vec<_> = code
                        .graph()
                        .steps()
                        .map(|(a, name, b)| (*a, name, *b))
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
    type View = (u32, u32);
    fn init(&self) -> Vec<(u32, u32)> {
        vec![(0, 0)]
    }
    fn steps(&self, (x, y): &(u32, u32), steps: &mut Steps<'_, (u32, u32)>) {
        steps.push("Right", ((x + 1) % self.0, *y));
        steps.push("Down", (*x, (y + 1) % self.0));
    }
    fn view(&self, world: &(u32, u32)) -> (u32, u32) {
        *world
    }
    fn spec_view(&self, _: &SpecState<'_>) -> Result<(u32, u32), DriverError> {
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
