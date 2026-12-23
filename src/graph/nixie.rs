//! The state graph of a specification from `nixie-tla` as a library: no program to install,
//! and no file between the two.

use super::parallel::{available_threads, in_parallel};
use super::spec_graph::{Read, SpecGraphBuilder};
use super::value::sort_fields;
use super::{GraphDriver, GraphError, SpecState, SpecValue, StateGraph};
use nixie_tla::{Name, Value, MODEL_VALUE_PREFIX};
use nixie_tla_check::explicit::graph::{state_graph, GraphSink, Model};
use nixie_tla_check::trace::State;
use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// How many states are kept until all threads read them.
const BATCH: usize = 2048;
/// How many of them a thread takes at a time.
const CHUNK: usize = 32;

/// Which specification to explore.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SpecModel {
    /// The specification, a `.tla` file. The modules it extends are found beside it.
    pub spec: PathBuf,
    /// Its configuration, a TLC `.cfg`. Leave its properties out where only the graph is
    /// wanted.
    pub cfg: PathBuf,
    /// More directories with modules.
    pub library: Vec<PathBuf>,
    /// How many states the specification may have. Default: 50 million.
    pub max_states: usize,
}

impl SpecModel {
    pub fn new(spec: impl Into<PathBuf>, cfg: impl Into<PathBuf>) -> Self {
        Self {
            spec: spec.into(),
            cfg: cfg.into(),
            library: Vec::new(),
            max_states: 50_000_000,
        }
    }

    /// Adds a directory with modules.
    #[must_use]
    pub fn library(mut self, directory: impl AsRef<Path>) -> Self {
        self.library.push(directory.as_ref().to_owned());
        self
    }

    /// Sets how many states the specification may have.
    #[must_use]
    pub fn max_states(mut self, max: usize) -> Self {
        self.max_states = max;
        self
    }
}

/// Explores a specification completely with the explicit-state engine of `nixie-tla`, in
/// this process.
///
/// The graph is the one [`write_spec_graph`](super::write_spec_graph) and
/// [`read_spec_graph`](super::read_spec_graph) give, without its text, which is far larger
/// than the graph. The invariants of the configuration are checked, and a violation is an
/// error.
pub fn spec_graph<D: GraphDriver>(
    driver: &D,
    model: &SpecModel,
) -> Result<StateGraph<D::View, D::Answer>, GraphError> {
    let mut sink = Sink {
        driver,
        graph: SpecGraphBuilder::new(driver),
        waiting: Vec::new(),
        error: None,
    };
    let mut from = Model::new(&model.spec, &model.cfg);
    from.library.clone_from(&model.library);
    from.max_states = model.max_states;
    let explored = state_graph(&from, &mut sink);
    // The sink's own error says more than what the search makes of it.
    if let Some(error) = sink.error.take() {
        return Err(error);
    }
    explored.map_err(|reason| GraphError::Checker {
        program: "nixie-tla".to_owned(),
        reason,
    })?;
    sink.read()?;
    sink.graph.finish()
}

struct Sink<'d, D: GraphDriver> {
    driver: &'d D,
    graph: SpecGraphBuilder<'d, D>,
    /// States that are not read yet. A value is shared, so keeping it copies nothing.
    waiting: Vec<(bool, Vec<(Name, Value)>)>,
    error: Option<GraphError>,
}

impl<D: GraphDriver> Sink<'_, D> {
    /// Reads the states that wait, on all threads: that is most of the work.
    fn read(&mut self) -> Result<(), GraphError> {
        let waiting = std::mem::take(&mut self.waiting);
        let read = |states: &[(bool, Vec<(Name, Value)>)]| -> Result<Vec<_>, GraphError> {
            states
                .iter()
                .map(|(initial, vars)| Ok((*initial, Read::of(self.driver, &spec_state(vars)?)?)))
                .collect()
        };
        for states in in_parallel(available_threads(), waiting.chunks(CHUNK).collect(), read) {
            for (initial, state) in states? {
                self.graph.add(initial, state)?;
            }
        }
        Ok(())
    }
}

impl<D: GraphDriver> GraphSink for Sink<'_, D> {
    fn state(
        &mut self,
        _: u32,
        parent: Option<u32>,
        vars: &[Name],
        values: &State,
    ) -> Result<(), String> {
        let vars = vars
            .iter()
            .filter_map(|name| Some((name.clone(), values.get(name)?.clone())))
            .collect();
        self.waiting.push((parent.is_none(), vars));
        if self.waiting.len() >= BATCH {
            if let Err(error) = self.read() {
                let reason = error.to_string();
                self.error = Some(error);
                return Err(reason);
            }
        }
        Ok(())
    }

    fn step(&mut self, from: u32, to: u32, action: Option<&Name>) -> Result<(), String> {
        self.graph.step(from, action.map_or("", Name::as_str), to);
        Ok(())
    }
}

fn spec_state(vars: &[(Name, Value)]) -> Result<SpecState<'_>, GraphError> {
    let vars = vars.iter().map(|(name, value)| {
        let value = spec_value(value)
            .map_err(|reason| GraphError::BadDump(format!("variable {name}: {reason}")))?;
        Ok((Cow::Borrowed(name.as_str()), value))
    });
    SpecState::new(vars.collect::<Result<_, GraphError>>()?)
}

/// A value as it is read from the text of a dump, so that a driver cannot tell the two
/// apart.
fn spec_value(value: &Value) -> Result<SpecValue<'_>, String> {
    Ok(match value {
        Value::Bool(flag) => SpecValue::Bool(*flag),
        Value::Int(number) => SpecValue::Int(
            i64::try_from(*number).map_err(|_| format!("`{number}` is no number of 64 bits"))?,
        ),
        Value::Str(text) => SpecValue::Str(Cow::Borrowed(bare(text))),
        Value::Set(items) => {
            SpecValue::Set(items.iter().map(spec_value).collect::<Result<_, _>>()?)
        }
        Value::Tuple(items) => {
            SpecValue::Seq(items.iter().map(spec_value).collect::<Result<_, _>>()?)
        }
        // The function on nothing is the empty sequence, however it is written.
        Value::Record(fields) if fields.is_empty() => SpecValue::Seq(Vec::new()),
        Value::Fun(pairs) if pairs.is_empty() => SpecValue::Seq(Vec::new()),
        Value::Record(fields) => record(
            fields
                .iter()
                .map(|(key, value)| Ok((Cow::Borrowed(key.as_str()), spec_value(value)?))),
        )?,
        Value::Fun(pairs) => record(pairs.iter().map(|(key, value)| {
            let key = match spec_value(key)? {
                SpecValue::Str(text) => text,
                other => Cow::Owned(other.to_string()),
            };
            Ok((key, spec_value(value)?))
        }))?,
        Value::Variant(tag, _) => return Err(format!("the variant `{tag}` has no reading")),
    })
}

fn record<'a>(
    fields: impl Iterator<Item = Result<(Cow<'a, str>, SpecValue<'a>), String>>,
) -> Result<SpecValue<'a>, String> {
    let mut fields = fields.collect::<Result<Vec<_>, _>>()?;
    sort_fields(&mut fields)?;
    Ok(SpecValue::Record(fields))
}

/// The text of a string, or the name of a model value.
fn bare(text: &Name) -> &str {
    let text = text.as_str();
    text.strip_prefix(MODEL_VALUE_PREFIX).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every kind of value, inside every other.
    fn values() -> Vec<Value> {
        let model = |name: &str| Value::str(format!("{MODEL_VALUE_PREFIX}{name}"));
        let mut values = vec![
            Value::Bool(true),
            Value::Bool(false),
            Value::Int(0),
            Value::Int(-7),
            Value::Int(i64::MAX.into()),
            Value::str(""),
            Value::str("a b"),
            Value::str("a \"quote\" and a \\ and a\nline"),
            Value::str("é"),
            model("m1"),
            Value::set([]),
            Value::tuple(Vec::new()),
            Value::set([Value::Int(3), Value::Int(1), Value::Int(2)]),
        ];
        // Two rounds of nesting.
        for _ in 0..2 {
            let some: Vec<Value> = values.iter().step_by(3).cloned().collect();
            for value in some {
                values.push(Value::set([value.clone()]));
                values.push(Value::tuple(vec![value.clone(), Value::Int(1)]));
                values.push(Value::fun(
                    [
                        (Value::str("b"), value.clone()),
                        (Value::str("a"), Value::Int(1)),
                    ]
                    .into(),
                ));
                values.push(Value::fun(
                    [(model("m2"), value.clone()), (model("m1"), Value::Int(1))].into(),
                ));
                values.push(Value::fun(
                    [
                        (Value::Int(5), value.clone()),
                        (Value::Int(-1), Value::Int(1)),
                    ]
                    .into(),
                ));
                values.push(Value::fun(
                    [(
                        Value::tuple(vec![Value::Int(1), Value::Int(2)]),
                        value.clone(),
                    )]
                    .into(),
                ));
                let mut fields = nixie_tla::Fields::new();
                fields.insert(Name::new("to"), value.clone());
                fields.insert(Name::new("from"), Value::Int(2));
                values.push(Value::record(fields));
            }
        }
        values
    }

    #[test]
    fn a_value_is_what_its_text_is_read_as() {
        let values = values();
        assert!(values.len() > 80);
        for value in &values {
            let text = format!("v = {}", value.as_tlc());
            let read = SpecState::parse(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
            let made = spec_value(value).unwrap();
            assert_eq!(read.get("v"), Some(&made), "{text}");
        }
    }

    #[test]
    fn what_has_no_reading_is_refused() {
        let wide = Value::Int(i128::from(i64::MAX) + 1);
        assert!(spec_value(&Value::set([wide]))
            .unwrap_err()
            .contains("64 bits"));
        let variant = Value::Variant("Some".to_owned(), Box::new(Value::Int(1)));
        assert!(spec_value(&variant).unwrap_err().contains("Some"));
    }
}
