# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.0.7] - 2026-12-23

### Changed

- `explore` has no rounds: its threads live as long as the exploration, and none waits for
  the slowest of a batch. One that is held up, by a hard world or by another program on its
  core, no longer holds up the others. The result is the same for any number of threads, as
  before
- Bytes in a world are hashed a pair of words at a time. The fingerprints are the same

## [0.0.6] - 2026-12-23

### Changed

- **`GraphDriver` has the last answer as a type of its own**, `Answer`, apart from `World`
  and `View`. A world is expanded once instead of once for each answer that leads to it.
  `Steps::push` takes the answer, and `init`, `spec_view`, `show` and `owed` have it too
- `StateGraph::states` and `initial_states` give a view and an answer, and `steps` gives
  places in `states` and `actions`
- `Exploration::worlds`, and the limit of `ExploreConfig`, count worlds without answers

### Added

- `Steps::stay` for a step that changes nothing, `Steps::push_unanswered` for one the last
  answer outlives, and `Steps::internal`
- `StateGraph::actions`
- `nixie` feature: `spec_graph` takes the state graph from `nixie-tla` as a library, with no
  program to install and no file between the two
- `SpecGraphBuilder` makes the graph of a specification from states and steps as they come,
  and `SpecState::new` makes a state for it. `read_spec_graph` uses it too

## [0.0.5] - 2026-12-23

### Added

- **State graph equality** (`graph` feature, on by default): explores an implementation
  completely and compares it with the whole state graph that `nixie-tla` or TLC writes of a
  spec, in both directions

### Changed

- The dependencies of the trace approaches (`itf`, `serde`, `serde_json`, `similar`,
  `tracing`) are optional. With no trace feature enabled, `Driver`, `State` and
  `Error::Json` are gone too
- `parallel` enables `replay`, which it needs

## [0.0.4] and earlier

### Added

- **Feature flags**: `replay`, `trace-gen`, `trace-validation`, `rpc`, `parallel`, `full`
- **Typed errors**: Replaced `anyhow` with `thiserror` for structured error handling
  - `ReplayError`, `TraceGenError`, `ValidationError`, `RpcError`, `DriverError`
- **Builder patterns**: `ApalacheConfigBuilder`, `InteractiveConfigBuilder`, `TraceValidatorConfigBuilder`
- **Progress callbacks**: `replay_traces_with_progress`, `interactive_test_with_progress`
- **Statistics**: `ReplayStats`, `InteractiveStats` returned from test runs
- **Parallel replay**: `replay_traces_parallel` with rayon (requires `parallel` feature)
- **RPC improvements**:
  - `ApalacheRpcClient::ping()` for health checks
  - `RetryConfig` for configurable retry with exponential backoff
  - `ApalacheRpcClient::with_retry_config()` constructor
- **State comparison**: `State::diff()` trait method for custom diff formatting
- **Helper functions**: `debug_diff()` for unified diff output
- **Seedable RNG**: `InteractiveConfig::seed` for reproducible test runs

### Changed

- `State::from_spec` now takes `&itf::Value` instead of owned value
- `replay_traces` now accepts `impl IntoIterator` instead of `&[Trace]`
- `GeneratedTraces` now owns temp directory and cleans up on drop
- RPC testing shuffles transitions and stops at first enabled (less chatty)
- All public enums/structs marked `#[non_exhaustive]` for semver safety
- All `Result`-returning functions marked `#[must_use]`

### Fixed

- Temp directory leak in `generate_traces` - now properly cleaned up
- RPC session cleanup always runs even on error
- NDJSON validation rejects floats, validates consistent schema, escapes strings

## [0.0.2] - Unreleased

### Added

- Initial public release
- Three approaches for TLA+/Rust integration:
  1. Batch trace replay (Apalache CLI → ITF → Driver)
  2. Interactive symbolic testing (JSON-RPC to Apalache explorer)
  3. Post-hoc trace validation (NDJSON → Apalache TraceSpec)
- Core traits: `Driver`, `State`
- `switch!` macro for action dispatch
- ITF trace parsing via `itf` crate
- State comparison with unified diff output

[Unreleased]: https://github.com/sig-id/tla-connect-rs/compare/v0.0.2...HEAD
[0.0.2]: https://github.com/sig-id/tla-connect-rs/releases/tag/v0.0.2
