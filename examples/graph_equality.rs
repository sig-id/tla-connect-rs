//! Holds a bounded counter to the whole state graph of its specification.
//!
//! Run with: `cargo run --example graph_equality`
//!
//! The dump stands for what `write_spec_graph` has `nixie-tla` or TLC write.

use tla_connect::graph::{
    explore, parse_spec_graph, ExploreConfig, GraphDriver, GraphError, SpecState, Steps,
};
use tla_connect::DriverError;

const DUMP: &str = r#"strict digraph DiskGraph {
0 [label="/\\ answer = \"none\"\n/\\ n = 0",style = filled]
1 [label="/\\ answer = \"ok\"\n/\\ n = 1"]
2 [label="/\\ answer = \"full\"\n/\\ n = 1"]
0 -> 1 [label="Increment"];
1 -> 2 [label="Increment"];
2 -> 2 [label="Increment"];
}"#;

struct Counter {
    max: u8,
}

impl GraphDriver for Counter {
    type World = (u8, &'static str);
    type View = (i64, String);

    fn init(&self) -> Vec<Self::World> {
        vec![(0, "none")]
    }

    fn steps(&self, (n, _): &Self::World, steps: &mut Steps<'_, Self::World>) {
        // A refusal is a step too: the answer is what tells it apart.
        let next = if *n < self.max {
            (n + 1, "ok")
        } else {
            (*n, "full")
        };
        steps.push("Increment", next);
    }

    fn view(&self, (n, answer): &Self::World) -> Self::View {
        (i64::from(*n), (*answer).to_owned())
    }

    fn spec_view(&self, state: &SpecState<'_>) -> Result<Self::View, DriverError> {
        let n = state.get("n").and_then(|n| n.as_int());
        let answer = state.get("answer").and_then(|a| a.as_str());
        n.zip(answer.map(str::to_owned))
            .ok_or_else(|| DriverError::StateExtraction("n or answer".to_owned()))
    }
}

fn main() -> Result<(), GraphError> {
    for max in [1, 2] {
        let counter = Counter { max };
        let spec = parse_spec_graph(&counter, DUMP)?;
        let code = explore(&counter, &ExploreConfig::new(1000))?;
        match code.compare(&counter, &spec) {
            Ok(agreement) => println!("max {max}: equal, {}", agreement.digest()),
            Err(error) => println!("max {max}: {error}"),
        }
    }
    Ok(())
}
