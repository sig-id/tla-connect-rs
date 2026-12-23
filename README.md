# tla-connect

TLA+/Apalache integration for model-based testing in Rust.

## Overview

`tla-connect` provides tools for integrating [TLA+](https://lamport.azurewebsites.net/tla/tla.html) and [Apalache](https://apalache.informal.systems/) model checking into Rust test suites. It enables:

- **Trace validation**: Verify that your implementation matches TLA+ specifications
- **Model-based testing**: Generate test cases from TLA+ models
- **Counterexample replay**: Automatically reproduce bugs found by model checkers

## Architecture

```mermaid
flowchart TB
    subgraph TLA["TLA+ Specification"]
        Spec[MySpec.tla]
        TraceSpec[TraceSpec.tla]
    end

    subgraph Apalache["Apalache Model Checker"]
        CLI[apalache-mc CLI]
        RPC[JSON-RPC Server]
    end

    subgraph Rust["Rust Implementation"]
        Driver[Driver trait]
        State[State trait]
        Emitter[StateEmitter]
    end

    subgraph Traces["Trace Formats"]
        ITF[ITF Traces]
        NDJSON[NDJSON Trace]
    end

    %% Approach 1: Batch Replay
    Spec -->|"generate_traces()"| CLI
    CLI -->|produces| ITF
    ITF -->|"replay_traces()"| Driver
    Driver -->|compared via| State

    %% Approach 2: Interactive RPC  
    Spec -->|"interactive_test()"| RPC
    RPC <-->|step-by-step| Driver

    %% Approach 3: Post-hoc Validation
    Driver -->|records| Emitter
    Emitter -->|writes| NDJSON
    NDJSON -->|"validate_trace()"| CLI
    CLI -->|checks against| TraceSpec

    classDef tla fill:#e1f5fe,stroke:#01579b
    classDef apalache fill:#fff3e0,stroke:#e65100
    classDef rust fill:#e8f5e9,stroke:#2e7d32
    classDef trace fill:#fce4ec,stroke:#880e4f

    class Spec,TraceSpec tla
    class CLI,RPC apalache
    class Driver,State,Emitter rust
    class ITF,NDJSON trace
```

| Approach | Direction | Catches |
|----------|-----------|---------|
| 1. Batch Replay | Spec → Implementation | Implementation doesn't handle a case the spec allows |
| 2. Interactive RPC | Spec ↔ Implementation | Implementation doesn't handle a case the spec allows |
| 3. Post-hoc Validation | Implementation → Spec | Implementation does something the spec doesn't allow |
| 4. State Graph Equality | Spec ↔ Implementation | Both, from every reachable state of a finite configuration |

Approaches 1–3 follow single traces and work for specs of any size. Approach 4 compares
everything, so it needs a configuration small enough to list all of its states.

## Features

- ITF (Informal Trace Format) parsing and validation
- Apalache CLI integration for trace generation
- Apalache JSON-RPC client for interactive symbolic testing
- Trace generation from TLA+ specifications
- State comparison and diff output for debugging mismatches
- Support for both file-based and RPC-based workflows
- Exhaustive comparison with the state graph written by `nixie-tla` or TLC, on all cores

## Feature Flags

- `replay` (default): ITF trace replay against a Driver
- `trace-gen` (default): Apalache CLI trace generation
- `trace-validation` (default): Post-hoc NDJSON trace validation
- `rpc`: Interactive symbolic testing via Apalache JSON-RPC
- `parallel`: Parallel trace replay using rayon
- `graph` (default): Exhaustive state graph equality. Alone, it needs no dependency but `thiserror`
- `nixie`: The state graph from `nixie-tla` as a library, with no program to install and no file
- `full`: Enable all features but `nixie`

## Installation

Add this to your `Cargo.toml`:

```toml
[dependencies]
tla-connect = "0.0.7"

# For interactive RPC testing:
# tla-connect = { version = "0.0.7", features = ["rpc"] }
```

## Quick Start

### Approach 1: Batch Trace Replay

Generate traces with Apalache, then replay against your implementation:

```rust
use tla_connect::*;
use serde::Deserialize;

#[derive(Debug, PartialEq, Deserialize)]
struct MyState {
    counter: i64,
}

impl State<MyDriver> for MyState {
    fn from_driver(driver: &MyDriver) -> Result<Self, DriverError> {
        Ok(MyState { counter: driver.counter })
    }
}

struct MyDriver {
    counter: i64,
}

impl Driver for MyDriver {
    type State = MyState;

    fn step(&mut self, step: &Step) -> Result<(), DriverError> {
        switch!(step {
            "init" => { self.counter = 0; },
            "increment" => { self.counter += 1; },
            "decrement" => { self.counter -= 1; },
        })
    }
}

fn main() -> Result<(), Error> {
    let config = ApalacheConfig::builder()
        .spec("specs/Counter.tla")
        .inv("TraceComplete")
        .build();

    let generated = generate_traces(&config)?;
    replay_traces(|| MyDriver { counter: 0 }, &generated.traces)?;
    Ok(())
}
```

### Approach 2: Interactive Symbolic Testing (requires `rpc` feature)

Step-by-step symbolic execution via Apalache's explorer server:

```rust
use tla_connect::*;

#[tokio::main]
async fn main() -> Result<(), Error> {
    let client = ApalacheRpcClient::new("http://localhost:8822").await?;

    let config = InteractiveConfig::builder()
        .spec("specs/Counter.tla")
        .num_runs(100)
        .max_steps(50)
        .seed(42) // Reproducible runs
        .build();

    interactive_test(|| MyDriver::default(), &client, &config).await?;

    Ok(())
}
```

### Approach 3: Post-hoc Trace Validation

Record your implementation's execution, then validate against the spec:

```rust
use tla_connect::*;
use serde::Serialize;
use std::path::Path;

#[derive(Serialize)]
struct RecordedState {
    counter: i64,
}

fn main() -> Result<(), Error> {
    // Record execution trace
    let mut emitter = StateEmitter::new(Path::new("trace.ndjson"))?;
    emitter.emit("init", &RecordedState { counter: 0 })?;
    emitter.emit("increment", &RecordedState { counter: 1 })?;
    emitter.emit("increment", &RecordedState { counter: 2 })?;
    emitter.finish()?;

    // Validate against TLA+ spec
    let config = TraceValidatorConfig::builder()
        .trace_spec("specs/CounterTrace.tla")
        .build();

    let result = validate_trace(&config, Path::new("trace.ndjson"))?;

    match result {
        TraceResult::Valid => println!("Trace is valid!"),
        TraceResult::Invalid { reason } => println!("Invalid: {reason}"),
    }

    Ok(())
}
```

### Approach 4: State Graph Equality

List every step the implementation can take, and compare all of them with the state graph
of the spec:

```rust
use std::path::Path;
use tla_connect::graph::*;
use tla_connect::DriverError;

struct Counter { max: u8 }

impl GraphDriver for Counter {
    type World = u8;      // the implementation's whole state
    type Answer = String; // what the last call was answered
    type View = i64;      // the state as the spec sees it

    fn init(&self) -> Vec<(u8, String)> { vec![(0, "none".into())] }

    fn steps(&self, n: &u8, steps: &mut Steps<'_, u8, String>) {
        if *n < self.max {
            steps.push("Increment", "ok".into(), n + 1);
        } else {
            // A refusal is a step too: the answer tells it apart.
            steps.stay("Increment", "full".into());
        }
    }

    fn view(&self, n: &u8) -> i64 { i64::from(*n) }

    fn spec_view(&self, state: &SpecState<'_>) -> Result<(i64, String), DriverError> {
        let n = state.get("n").and_then(|n| n.as_int());
        let answer = state.get("answer").and_then(|a| a.as_str());
        n.zip(answer.map(str::to_owned))
            .ok_or_else(|| DriverError::StateExtraction("n or answer".into()))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dump = Path::new("target/Counter.dot");
    write_spec_graph(&SpecGraphConfig::builder()
        .spec("specs/Counter.tla")
        .cfg("specs/Counter.cfg")
        .dump(dump)
        .build()?)?;

    let counter = Counter { max: 3 };
    let spec = read_spec_graph(&counter, dump)?;
    let code = explore(&counter, &ExploreConfig::new(1_000_000))?;
    code.compare(&counter, &spec)?.write_digest(Path::new("tests/counter.digest"))?;
    Ok(())
}
```

`compare` fails with the shortest sequence of actions that leads to each kind of
difference. The digest lets ordinary tests hold the implementation to the same graph
without a model checker: `code.check_digest(&counter, path)`.

A state graph is far larger as text than in memory. With the `nixie` feature the
specification is explored in the same process, and no text is written. This replaces
`write_spec_graph` and `read_spec_graph`:

```rust
let spec = spec_graph(&counter, &SpecModel::new("specs/Counter.tla", "specs/Counter.cfg"))?;
```

The feature builds the state search of `nixie-tla`, which has no solver in it. Enable it for tests only. Another source of
states and steps can fill a `SpecGraphBuilder`.

Keep the last answer out of `World`. What the implementation does next cannot depend on it,
so each world is expanded once, whatever answers lead to it, and the graph still has every
answer. A step that changes nothing goes to `stay`, which hashes and stores no world.

The driver usually costs more than the engine, and a debug build of it far more. Optimize
both in your workspace's `Cargo.toml`:

```toml
[profile.dev.package.tla-connect]
opt-level = 3
[profile.dev.package.my-crate]
opt-level = 3
# With the `nixie` feature:
[profile.dev.package."*"]
opt-level = 3
```

See `examples/graph_equality.rs` for a complete program.

## Requirements

- Rust 1.93 or later
- Apalache (if using trace generation or validation features)
- [`nixie-tla`](https://github.com/0kenx/nixie) or TLC (to write the state graph for approach 4, unless the `nixie` feature is on)

## Documentation

For detailed documentation, see [docs.rs/tla-connect](https://docs.rs/tla-connect).

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.

## Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
