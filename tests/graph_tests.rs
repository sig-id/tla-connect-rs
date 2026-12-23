//! A lock held to `tests/specs/Lock.tla`, and broken locks that must be refused.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use tla_connect::graph::{
    explore, parse_spec_graph, read_spec_graph, write_spec_graph, Checker, Digest, ExploreConfig,
    GraphDriver, GraphError, SpecGraphBuilder, SpecGraphConfig, SpecState, SpecValue, StateGraph,
    Steps, INTERNAL,
};
use tla_connect::DriverError;

/// What is wrong with a lock.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Fault {
    None,
    /// `release` lets go of a lock that another client holds.
    ReleasesForOthers,
    /// `acquire` never tells the holder that it holds the lock: the call is not made.
    ForgetsHeldAlready,
    /// A refusal is answered as another refusal.
    WrongRefusal,
    /// The lock starts held.
    StartsHeld,
    /// Once it is flushed, the lock is never released.
    StuckOnceFlushed,
    /// The log grows with every call.
    CountsCalls,
    /// The internal step drops the lock.
    FlushDropsTheLock,
}

struct LockDriver {
    fault: Fault,
}

const CLIENTS: [&str; 2] = ["a", "b"];

#[derive(Clone, Hash, Debug)]
struct Lock {
    holder: Option<&'static str>,
    queue: Vec<&'static str>,
    /// Something was written that is not flushed yet: the specification has no such thing.
    dirty: bool,
    calls: u64,
}

type View = (String, Vec<String>);
type Graph = StateGraph<View, String>;

impl LockDriver {
    fn acquire(&self, lock: &Lock, client: &'static str) -> Option<(&'static str, Lock)> {
        let mut next = lock.clone();
        let answer = match lock.holder {
            None => {
                next.holder = Some(client);
                next.queue.retain(|c| *c != client);
                "ok"
            }
            Some(holder) if holder == client => match self.fault {
                Fault::ForgetsHeldAlready => return None,
                Fault::WrongRefusal => "not_held",
                _ => "held_already",
            },
            Some(_) => {
                if !next.queue.contains(&client) {
                    next.queue.push(client);
                }
                "wait"
            }
        };
        Some((answer, self.called(next)))
    }

    fn release(&self, lock: &Lock, client: &'static str) -> Option<(&'static str, Lock)> {
        let mut next = lock.clone();
        if self.fault == Fault::StuckOnceFlushed && !lock.dirty && lock.holder == Some(client) {
            return None;
        }
        let answer = if lock.holder == Some(client)
            || (self.fault == Fault::ReleasesForOthers && lock.holder.is_some())
        {
            next.holder = None;
            "ok"
        } else {
            "not_held"
        };
        Some((answer, self.called(next)))
    }

    fn called(&self, mut lock: Lock) -> Lock {
        lock.dirty = true;
        lock.calls += u64::from(self.fault == Fault::CountsCalls);
        lock
    }
}

impl GraphDriver for LockDriver {
    type World = Lock;
    type Answer = String;
    type View = View;

    fn init(&self) -> Vec<(Lock, String)> {
        let lock = Lock {
            holder: (self.fault == Fault::StartsHeld).then_some("a"),
            queue: Vec::new(),
            dirty: false,
            calls: 0,
        };
        vec![(lock, "none".to_owned())]
    }

    fn steps(&self, lock: &Lock, steps: &mut Steps<'_, Lock, String>) {
        for client in CLIENTS {
            if let Some((answer, next)) = self.acquire(lock, client) {
                steps.push("Acquire", answer.to_owned(), next);
            }
            if let Some((answer, next)) = self.release(lock, client) {
                steps.push("Release", answer.to_owned(), next);
            }
        }
        if lock.dirty {
            let mut next = lock.clone();
            next.dirty = false;
            if self.fault == Fault::FlushDropsTheLock {
                next.holder = None;
            }
            steps.internal(next);
        }
    }

    fn view(&self, lock: &Lock) -> View {
        let mut waiting: Vec<String> = lock.queue.iter().map(|c| (*c).to_owned()).collect();
        waiting.sort();
        (lock.holder.unwrap_or("none").to_owned(), waiting)
    }

    fn spec_view(&self, state: &SpecState<'_>) -> Result<(View, String), DriverError> {
        let text = |name: &str| {
            let value = state.get(name).and_then(|v| v.as_str());
            value
                .map(str::to_owned)
                .ok_or_else(|| DriverError::StateExtraction(name.to_owned()))
        };
        let waiting = state.get("waiting").and_then(|v| v.items()).unwrap_or(&[]);
        let mut waiting: Vec<String> = waiting
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::to_owned)
            .collect();
        waiting.sort();
        Ok(((text("holder")?, waiting), text("answer")?))
    }

    fn inspect(&self, lock: &Lock) {
        assert!(lock.queue.len() <= CLIENTS.len());
    }
}

fn specs(file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/specs")
        .join(file)
}

fn spec() -> Graph {
    read_spec_graph(&LockDriver { fault: Fault::None }, &specs("Lock.nixie.dot")).unwrap()
}

fn verdict(fault: Fault) -> Result<Digest, GraphError> {
    let driver = LockDriver { fault };
    let code = explore(&driver, &ExploreConfig::new(1000))?;
    Ok(code.compare(&driver, &spec())?.digest())
}

#[test]
fn the_lock_is_its_specification() {
    let digest = verdict(Fault::None).unwrap();
    assert_eq!(digest.states, 21);

    let driver = LockDriver { fault: Fault::None };
    let code = explore(&driver, &ExploreConfig::new(1000)).unwrap();
    // What is not flushed makes two worlds of each view, and the answers make none.
    let views: BTreeSet<&View> = code.graph().states().map(|(view, _)| view).collect();
    assert_eq!(code.worlds(), 2 * views.len());
    assert!(code.worlds() < 21, "{}", code.worlds());
    assert!(code.worlds_with_hidden_steps() > 0);
    assert_eq!(code.graph(), &spec());
    assert_eq!(code.graph().initial_states().count(), 1);
    assert_eq!(code.graph().steps().len(), digest.steps);
    assert!(code
        .graph()
        .actions()
        .iter()
        .all(|action| action != INTERNAL));
}

#[test]
fn both_checkers_write_the_same_graph() {
    let tlc = read_spec_graph(&LockDriver { fault: Fault::None }, &specs("Lock.tlc.dot")).unwrap();
    assert_eq!(tlc, spec());
}

#[test]
fn every_broken_lock_is_refused_for_what_is_wrong_with_it() {
    let differs = |fault: Fault, title: &str, step: &str| {
        let Err(GraphError::Differ(report)) = verdict(fault) else {
            panic!(
                "{fault:?} passed, or failed otherwise: {:?}",
                verdict(fault)
            )
        };
        assert!(report.contains(title), "{fault:?}: {report}");
        assert!(report.contains(step), "{fault:?}: {report}");
    };
    let extra = "the implementation takes steps the specification does not";
    let missing = "the specification takes steps the implementation does not";
    differs(Fault::ReleasesForOthers, missing, "Release from");
    differs(
        Fault::ReleasesForOthers,
        "the specification reaches states the implementation does not",
        "(\"a\", []) \"not_held\"",
    );
    differs(Fault::ForgetsHeldAlready, missing, "Acquire from");
    differs(
        Fault::ForgetsHeldAlready,
        "the specification reaches states the implementation does not",
        "held_already",
    );
    differs(Fault::WrongRefusal, extra, "Acquire from");
    differs(
        Fault::StartsHeld,
        "the implementation starts in states the specification does not",
        "(\"a\", []) \"none\"",
    );
    differs(Fault::FlushDropsTheLock, extra, " from ");
}

#[test]
fn a_report_gives_the_shortest_way_to_a_difference() {
    let Err(GraphError::Differ(report)) = verdict(Fault::WrongRefusal) else {
        panic!("a lock that answers one refusal as another")
    };
    assert!(report.contains("reached by: Acquire\n"), "{report}");
}

#[test]
fn a_world_that_lacks_a_step_of_its_view_is_found_though_the_graphs_are_equal() {
    let error = verdict(Fault::StuckOnceFlushed).unwrap_err();
    assert!(matches!(error, GraphError::NotUniform { .. }), "{error}");
    let text = error.to_string();
    assert!(text.contains("Release to (\"none\""), "{text}");
    assert!(text.contains("reached by: Acquire, (internal)"), "{text}");
}

#[test]
fn an_exploration_that_does_not_end_is_an_error() {
    let error = verdict(Fault::CountsCalls).unwrap_err();
    assert!(
        matches!(error, GraphError::StateLimit { max: 1000 }),
        "{error}"
    );
}

#[test]
fn the_limit_is_the_number_of_worlds_allowed() {
    let driver = LockDriver { fault: Fault::None };
    let worlds = explore(&driver, &ExploreConfig::new(1000))
        .unwrap()
        .worlds();
    assert_eq!(
        explore(&driver, &ExploreConfig::new(worlds))
            .unwrap()
            .worlds(),
        worlds
    );
    assert!(explore(&driver, &ExploreConfig::new(worlds - 1)).is_err());
}

#[test]
fn a_kept_digest_holds_the_next_version() {
    let dir = tempfile_dir("digest");
    let file = dir.join("lock.digest");
    let driver = LockDriver { fault: Fault::None };
    let code = explore(&driver, &ExploreConfig::new(1000)).unwrap();
    code.compare(&driver, &spec())
        .unwrap()
        .write_digest(&file)
        .unwrap();
    code.check_digest(&driver, &file).unwrap();

    let broken = LockDriver {
        fault: Fault::WrongRefusal,
    };
    let code = explore(&broken, &ExploreConfig::new(1000)).unwrap();
    let error = code.check_digest(&broken, &file).unwrap_err();
    assert!(matches!(error, GraphError::DigestChanged { .. }), "{error}");
    assert!(matches!(
        code.check_digest(&broken, &dir.join("none")),
        Err(GraphError::Read { .. })
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Reads the lock without who waits, which decides nothing but itself: a sound view.
/// Without the holder it is not.
struct Partial {
    holder: bool,
}

impl GraphDriver for Partial {
    type World = ();
    type Answer = String;
    type View = Option<String>;
    fn init(&self) -> Vec<((), String)> {
        Vec::new()
    }
    fn steps(&self, (): &(), _: &mut Steps<'_, (), String>) {}
    fn view(&self, (): &()) -> Self::View {
        unreachable!()
    }
    fn spec_view(&self, state: &SpecState<'_>) -> Result<(Self::View, String), DriverError> {
        let text = |name: &str| state.get(name).unwrap().as_str().unwrap().to_owned();
        Ok((self.holder.then(|| text("holder")), text("answer")))
    }
}

#[test]
fn a_view_may_not_hide_what_decides_a_step() {
    let sound = read_spec_graph(&Partial { holder: true }, &specs("Lock.nixie.dot")).unwrap();
    assert!(sound.states().len() < 21);
    let error = read_spec_graph(&Partial { holder: false }, &specs("Lock.nixie.dot")).unwrap_err();
    let GraphError::ViewHidesGuard { variables, .. } = &error else {
        panic!("{error}")
    };
    assert!(variables.contains(&"holder".to_owned()), "{error}");
}

#[test]
fn a_driver_that_starts_nowhere_is_an_error() {
    let error = explore(&Partial { holder: true }, &ExploreConfig::new(1)).unwrap_err();
    assert!(matches!(error, GraphError::NoInitialState));
}

#[test]
fn a_dump_that_is_not_whole_is_refused() {
    let driver = LockDriver { fault: Fault::None };
    let dump = std::fs::read_to_string(specs("Lock.nixie.dot")).unwrap();
    let refused = |text: &str, reason: &str| {
        let error = parse_spec_graph(&driver, text).unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    };
    // Cut anywhere, it is refused, or nothing but the layout after the last state is lost.
    for cut in 0..dump.len() {
        if let Ok(read) = parse_spec_graph(&driver, &dump[..cut]) {
            assert_eq!(read, spec(), "cut at {cut}");
        }
    }
    refused("", "cut off");
    refused("strict digraph G {\n}", "no states");
    refused(&dump.replace(",style = filled", ""), "initial");
    refused(
        "digraph G {\n1 [label=\"n = 1\",style = filled];\n1 -> 2 [label=\"Go\"];\n}",
        "state 2",
    );
    refused(
        "digraph G {\n1 [label=\"n = 1\",style = filled];\n1 -> 1;\n}",
        "actionlabels",
    );
    refused(
        "digraph G {\n1 [label=\"n = 1\",style = filled];\n1 [label=\"n = 2\"];\n}",
        "second state",
    );
}

fn tempfile_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tla-connect-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn writes_the_fixture(checker: Checker) {
    let dir = tempfile_dir(&format!("{checker:?}"));
    let config = |cfg: &str| {
        SpecGraphConfig::builder()
            .spec(specs("Lock.tla"))
            .cfg(specs(cfg))
            .dump(dir.join("Lock.dot"))
            .checker(checker)
            .workers(2usize)
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .unwrap()
    };
    write_spec_graph(&config("Lock.cfg")).unwrap();
    let driver = LockDriver { fault: Fault::None };
    assert_eq!(
        read_spec_graph(&driver, &dir.join("Lock.dot")).unwrap(),
        spec()
    );

    // A run that fails leaves no older graph behind to be read.
    assert!(matches!(
        write_spec_graph(&config("Missing.cfg")),
        Err(GraphError::Checker { .. })
    ));
    assert!(!dir.join("Lock.dot").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "needs nixie-tla on the PATH"]
fn nixie_tla_writes_the_graph() {
    writes_the_fixture(Checker::Nixie);
}

#[test]
#[ignore = "needs tlc on the PATH"]
fn tlc_writes_the_graph() {
    writes_the_fixture(Checker::Tlc);
}

#[cfg(feature = "nixie")]
mod in_process {
    use super::*;
    use tla_connect::graph::{spec_graph, SpecModel};

    #[test]
    fn nixie_gives_the_graph_with_no_file() {
        let model = SpecModel::new(specs("Lock.tla"), specs("Lock.cfg"));
        let driver = LockDriver { fault: Fault::None };
        assert_eq!(spec_graph(&driver, &model).unwrap(), spec());
    }

    #[test]
    fn what_goes_wrong_is_said() {
        let driver = LockDriver { fault: Fault::None };
        let model = SpecModel::new(specs("Lock.tla"), specs("Lock.cfg")).max_states(3);
        let error = spec_graph(&driver, &model).unwrap_err();
        assert!(matches!(error, GraphError::Checker { .. }), "{error}");
        let model = SpecModel::new(specs("Lock.tla"), specs("Missing.cfg"));
        assert!(matches!(
            spec_graph(&driver, &model),
            Err(GraphError::Checker { .. })
        ));
        let model = SpecModel::new(specs("Lock.tla"), specs("Lock.cfg"));
        assert!(matches!(
            spec_graph(&Partial { holder: false }, &model),
            Err(GraphError::ViewHidesGuard { .. })
        ));
    }
}

#[test]
fn a_graph_is_built_from_states_and_steps_in_any_order() {
    let driver = Partial { holder: true };
    let state = |holder, answer| {
        SpecState::new(vec![
            ("holder".into(), SpecValue::Str(holder)),
            ("answer".into(), SpecValue::Str(answer)),
        ])
        .unwrap()
    };
    let (free, held) = (
        state("none".into(), "none".into()),
        state("a".into(), "ok".into()),
    );
    let mut one = SpecGraphBuilder::new(&driver);
    assert_eq!(one.state(true, &free).unwrap(), 0);
    one.step(0, "Acquire", 1);
    one.step(1, "Acquire", 1);
    one.step(0, "Acquire", 1);
    one.step(1, "Next", 1);
    assert_eq!(one.state(false, &held).unwrap(), 1);
    let mut two = SpecGraphBuilder::new(&driver);
    two.state(false, &held).unwrap();
    two.state(true, &free).unwrap();
    two.step(1, "Acquire", 0);
    two.step(0, "Acquire", 0);
    let one = one.finish().unwrap();
    assert_eq!(one, two.finish().unwrap());
    assert_eq!((one.states().len(), one.steps().len()), (2, 2));
}

#[test]
fn a_builder_refuses_what_is_no_graph() {
    let driver = Partial { holder: true };
    let state = SpecState::new(vec![
        ("holder".into(), SpecValue::Str("a".into())),
        ("answer".into(), SpecValue::Str("ok".into())),
    ])
    .unwrap();
    let refused = |graph: SpecGraphBuilder<'_, Partial>, reason: &str| {
        let error = graph.finish().unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    };
    refused(SpecGraphBuilder::new(&driver), "initial");
    let mut graph = SpecGraphBuilder::new(&driver);
    graph.state(true, &state).unwrap();
    graph.step(0, "Acquire", 7);
    refused(graph, "state 7");
    let twice = vec![
        ("n".into(), SpecValue::Int(1)),
        ("n".into(), SpecValue::Int(2)),
    ];
    assert!(SpecState::new(twice).is_err());
}
