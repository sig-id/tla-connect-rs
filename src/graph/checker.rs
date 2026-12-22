//! Running a model checker for the state graph of a specification.

use super::GraphError;
use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Which model checker writes the graph. Both write the same format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Checker {
    /// `nixie-tla`, with its explicit-state engine.
    Nixie,
    /// TLC, through a `tlc` command.
    Tlc,
}

/// How to write the state graph of a specification.
///
/// `spec`, `cfg` and `dump` are required. The configuration is a TLC `.cfg`. Leave its
/// properties out where only the graph is wanted.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SpecGraphConfig {
    /// The specification, a `.tla` file.
    pub spec: PathBuf,
    /// Its configuration.
    pub cfg: PathBuf,
    /// Where to write the graph, a `.dot` file. An older one is replaced.
    pub dump: PathBuf,
    /// Default: `nixie-tla`.
    pub checker: Checker,
    /// Threads of the checker. Default: one for each core this process may use.
    pub workers: usize,
    /// The program. Default: `nixie-tla` or `tlc`, found on the `PATH`.
    pub program: Option<PathBuf>,
    /// Variables to set for the checker, such as `NIXIE_TLA_LIB`.
    pub env: Vec<(OsString, OsString)>,
    /// When to give up. Default: never.
    pub timeout: Option<Duration>,
}

impl Default for SpecGraphConfig {
    fn default() -> Self {
        Self {
            spec: PathBuf::new(),
            cfg: PathBuf::new(),
            dump: PathBuf::new(),
            checker: Checker::Nixie,
            workers: super::parallel::available_threads(),
            program: None,
            env: Vec::new(),
            timeout: None,
        }
    }
}

crate::builder::impl_builder!(SpecGraphConfig, SpecGraphConfigBuilder {
    required { spec: PathBuf, cfg: PathBuf, dump: PathBuf }
    optional { checker: Checker, workers: usize, env: Vec<(OsString, OsString)> }
    optional_or { program: PathBuf, timeout: Duration }
});

/// Has a model checker explore the specification and write its state graph to
/// `config.dump`, for [`read_spec_graph`](super::read_spec_graph).
///
/// The checker also checks the invariants of the configuration, and a violation is an
/// error. What it printed is kept beside the graph, in a file that ends in `.log`.
pub fn write_spec_graph(config: &SpecGraphConfig) -> Result<(), GraphError> {
    let absolute = |path: &Path| {
        std::path::absolute(path).map_err(|source| GraphError::Read {
            path: path.to_owned(),
            source,
        })
    };
    let (spec, cfg, dump) = (
        absolute(&config.spec)?,
        absolute(&config.cfg)?,
        absolute(&config.dump)?,
    );
    // TLC adds the ending where it is missing.
    if dump.extension().is_none_or(|ending| ending != "dot") {
        return Err(checker_error(
            "the state graph",
            format!("{} does not end in .dot", dump.display()),
        ));
    }
    let program = config.program.clone().unwrap_or_else(|| {
        PathBuf::from(match config.checker {
            Checker::Nixie => "nixie-tla",
            Checker::Tlc => "tlc",
        })
    });
    let out = dump.parent().unwrap_or(Path::new("/"));
    let flag = |name: &str, value: &Path| {
        let mut flag = OsString::from(name);
        flag.push(value);
        flag
    };
    let mut command = Command::new(&program);
    match config.checker {
        Checker::Nixie => command
            .args(["check", "--engine=explicit"])
            .arg(format!("--workers={}", config.workers.max(1)))
            .arg(flag("--config=", &cfg))
            .arg(flag("--dump=", &dump))
            .arg(flag("--out-dir=", out)),
        Checker::Tlc => command
            .args(["-workers", &config.workers.max(1).to_string()])
            .arg("-config")
            .arg(&cfg)
            .args(["-dump", "dot,actionlabels"])
            .arg(&dump)
            .arg("-metadir")
            .arg(dump.with_extension("states")),
    };
    // The modules a specification extends are found beside it.
    command
        .arg(&spec)
        .current_dir(spec.parent().unwrap_or(Path::new("/")))
        .envs(config.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null());

    // An older graph must not pass for the one this run failed to write.
    match fs::remove_file(&dump) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(GraphError::Write {
                path: dump,
                source: error,
            });
        }
        _ => {}
    }
    let log = dump.with_extension("log");
    let write = |source| GraphError::Write {
        path: log.clone(),
        source,
    };
    let file = File::create(&log).map_err(write)?;
    command
        .stdout(file.try_clone().map_err(write)?)
        .stderr(file);
    if let Err(error) = run(
        command,
        &program.display().to_string(),
        &log,
        config.timeout,
    ) {
        // What a checker wrote before it failed is no graph.
        let _ = fs::remove_file(&dump);
        return Err(error);
    }
    if dump.is_file() {
        Ok(())
    } else {
        Err(checker_error(
            &program.display().to_string(),
            format!("wrote no graph; see {}", log.display()),
        ))
    }
}

fn checker_error(program: &str, reason: String) -> GraphError {
    GraphError::Checker {
        program: program.to_owned(),
        reason,
    }
}

fn run(
    mut command: Command,
    program: &str,
    log: &Path,
    timeout: Option<Duration>,
) -> Result<(), GraphError> {
    let fail = |reason: String| checker_error(program, reason);
    let mut child = command
        .spawn()
        .map_err(|e| fail(format!("cannot be started: {e}")))?;
    let started = Instant::now();
    let status = match timeout {
        None => child.wait().map_err(|e| fail(e.to_string()))?,
        Some(timeout) => loop {
            if let Some(status) = child.try_wait().map_err(|e| fail(e.to_string()))? {
                break status;
            }
            if started.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                return Err(fail(format!("not done after {timeout:?}")));
            }
            std::thread::sleep(Duration::from_millis(50));
        },
    };
    if status.success() {
        return Ok(());
    }
    let text = fs::read(log).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines[lines.len().saturating_sub(12)..].join("\n");
    Err(fail(format!("{status}\n{tail}")))
}
