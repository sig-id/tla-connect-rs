//! The state graph a model checker dumps: `nixie-tla check --engine=explicit --dump=FILE`,
//! or TLC's `-dump dot,actionlabels`, which writes the same format.

use super::fingerprint::NumberMap;
use super::parallel::{available_threads, in_parallel};
use super::spec_graph::{Read, SpecGraphBuilder};
use super::value::unescape_into;
use super::{GraphDriver, GraphError, SpecState, StateGraph};
use std::collections::hash_map::Entry;
use std::fs;
use std::path::Path;

/// How many states a thread reads at a time.
const CHUNK: usize = 256;

/// Reads the state graph a checker dumped to `path`, each state through
/// [`GraphDriver::spec_view`].
pub fn read_spec_graph<D: GraphDriver>(
    driver: &D,
    path: &Path,
) -> Result<StateGraph<D::View, D::Answer>, GraphError> {
    let text = fs::read_to_string(path).map_err(|source| GraphError::Read {
        path: path.to_owned(),
        source,
    })?;
    parse_spec_graph(driver, &text)
}

/// As [`read_spec_graph`], from the text of the dump.
///
/// The graph is made by a [`SpecGraphBuilder`], which says what is checked of it.
pub fn parse_spec_graph<D: GraphDriver>(
    driver: &D,
    dump: &str,
) -> Result<StateGraph<D::View, D::Answer>, GraphError> {
    let dump = scan(dump)?;
    let read = |nodes: &[Node<'_>]| -> Result<Vec<Read<D>>, GraphError> {
        let mut text = String::new();
        let mut states = Vec::with_capacity(nodes.len());
        for node in nodes {
            unescape_into(node.label, &mut text);
            let state = SpecState::parse(&text)
                .map_err(|reason| GraphError::BadDump(format!("state {}: {reason}", node.id)))?;
            states.push(Read::of(driver, &state)?);
        }
        Ok(states)
    };
    let mut graph = SpecGraphBuilder::new(driver);
    let chunks = in_parallel(
        available_threads(),
        dump.nodes.chunks(CHUNK).collect(),
        read,
    );
    let mut nodes = dump.nodes.iter();
    for chunk in chunks {
        for (state, node) in chunk?.into_iter().zip(nodes.by_ref()) {
            graph.add(node.initial, state)?;
        }
    }
    let mut name = String::new();
    for (from, action, to) in &dump.edges {
        unescape_into(action, &mut name);
        graph.step(*from, &name, *to);
    }
    graph.finish_as(|state| dump.nodes[state].id)
}

struct Node<'a> {
    id: i64,
    /// The variables, as the dot language escapes them.
    label: &'a str,
    initial: bool,
}

struct Dump<'a> {
    nodes: Vec<Node<'a>>,
    /// Each step, as places in `nodes` and the name of its action.
    edges: Vec<(u32, &'a str, u32)>,
}

/// The nodes and edges of a dump. A label is read whole where it is wrapped over lines.
fn scan(text: &str) -> Result<Dump<'_>, GraphError> {
    // A checker that was stopped leaves half a graph, which must not pass for a whole one.
    if !text.trim_end().ends_with('}') {
        return Err(GraphError::BadDump(
            "the graph is cut off: it does not end with `}`".to_owned(),
        ));
    }
    let bad = |at: usize, reason: &str| {
        let near: String = text.as_bytes()[at..]
            .iter()
            .take(60)
            .map(|b| char::from(*b))
            .collect();
        GraphError::BadDump(format!("{reason} at byte {at}: {near:?}"))
    };
    let bytes = text.as_bytes();
    let mut nodes: Vec<Node<'_>> = Vec::new();
    let mut places: NumberMap<u32> = NumberMap::default();
    let mut raw: Vec<(i64, &str, i64)> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at].is_ascii_whitespace() || bytes[at] == b';' {
            at += 1;
            continue;
        }
        // Everything that is no node and no edge is a line of its own: the header, the
        // attributes of the graph, its ranks and its legend.
        let Some((id, after)) = number(bytes, at) else {
            at = end_of_line(bytes, at);
            continue;
        };
        let start = at;
        at = after;
        let mut to = None;
        if bytes[at..].starts_with(b" -> ") {
            let (target, after) =
                number(bytes, at + 4).ok_or_else(|| bad(start, "a step to no state"))?;
            to = Some(target);
            at = after;
        }
        if !bytes[at..].starts_with(b" [label=\"") {
            if to.is_none() {
                at = end_of_line(bytes, at);
                continue;
            }
            return Err(bad(
                start,
                "a step without the name of its action (TLC writes them with `-dump dot,actionlabels`)",
            ));
        }
        at += b" [label=\"".len();
        let label_start = at;
        loop {
            match bytes.get(at) {
                Some(b'"') => break,
                Some(b'\\') => at += 2,
                Some(_) => at += 1,
                None => return Err(bad(start, "a label that does not end")),
            }
        }
        let label = &text[label_start..at];
        let close = bytes[at..]
            .iter()
            .position(|b| *b == b']')
            .ok_or_else(|| bad(start, "a statement that does not end"))?;
        let attributes = &text[at..at + close];
        at += close + 1;
        match to {
            Some(to) => raw.push((id, label, to)),
            None => {
                let next = u32::try_from(nodes.len()).map_err(|_| GraphError::TooLarge)?;
                let initial = attributes.contains("filled");
                match places.entry(id) {
                    Entry::Vacant(place) => {
                        place.insert(next);
                        nodes.push(Node { id, label, initial });
                    }
                    Entry::Occupied(place) => {
                        let node = &mut nodes[*place.get() as usize];
                        if node.label != label {
                            return Err(bad(start, "a second state under one number"));
                        }
                        node.initial |= initial;
                    }
                }
            }
        }
    }
    if nodes.is_empty() {
        return Err(GraphError::BadDump("the graph has no states".to_owned()));
    }
    if !nodes.iter().any(|node| node.initial) {
        return Err(GraphError::BadDump(
            "the graph marks no state as initial (`style = filled`)".to_owned(),
        ));
    }
    let place = |id: i64| {
        places.get(&id).copied().ok_or_else(|| {
            GraphError::BadDump(format!(
                "a step names state {id}, which the graph does not have"
            ))
        })
    };
    let edges = raw
        .into_iter()
        .map(|(from, name, to)| Ok((place(from)?, name, place(to)?)))
        .collect::<Result<_, GraphError>>()?;
    Ok(Dump { nodes, edges })
}

fn end_of_line(bytes: &[u8], at: usize) -> usize {
    bytes[at..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(bytes.len(), |n| at + n + 1)
}

/// The number at `at`, and where it ends. TLC numbers states by a signed fingerprint.
fn number(bytes: &[u8], at: usize) -> Option<(i64, usize)> {
    let digits = at + usize::from(bytes.get(at) == Some(&b'-'));
    let end = digits
        + bytes[digits..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
    let number = std::str::from_utf8(&bytes[at..end]).ok()?.parse().ok()?;
    Some((number, end))
}
