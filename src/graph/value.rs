//! The values of a TLA+ state, as `nixie-tla` and TLC print them.

use super::GraphError;
use std::borrow::Cow;
use std::fmt;

/// How many members a printed range (`1..n`) may stand for. A longer one is refused
/// rather than built.
const LONGEST_RANGE: i64 = 1 << 20;

/// A TLA+ value of a state in a dump.
///
/// Strings borrow from the text of the state where they can, so reading a state does not
/// allocate for each of them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SpecValue<'a> {
    /// A string, or a model value, which is printed as a bare name.
    Str(Cow<'a, str>),
    Bool(bool),
    Int(i64),
    /// A set, in the order it was printed.
    Set(Vec<SpecValue<'a>>),
    /// A sequence or a tuple.
    Seq(Vec<SpecValue<'a>>),
    /// A record or a function, sorted by key. A key that is no name (`1 :> "a"`) is kept
    /// as its printed text.
    Record(Vec<(Cow<'a, str>, SpecValue<'a>)>),
}

impl<'a> SpecValue<'a> {
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(text) => Some(text),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(flag) => Some(*flag),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(number) => Some(*number),
            _ => None,
        }
    }

    /// The members of a set or a sequence.
    #[must_use]
    pub fn items(&self) -> Option<&[SpecValue<'a>]> {
        match self {
            Self::Set(items) | Self::Seq(items) => Some(items),
            _ => None,
        }
    }

    /// The fields of a record or a function, sorted by key.
    #[must_use]
    pub fn fields(&self) -> Option<&[(Cow<'a, str>, SpecValue<'a>)]> {
        match self {
            Self::Record(fields) => Some(fields),
            _ => None,
        }
    }

    /// One field of a record or a function.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&SpecValue<'a>> {
        find(self.fields()?, key)
    }
}

fn find<'v, 'a>(
    fields: &'v [(Cow<'a, str>, SpecValue<'a>)],
    key: &str,
) -> Option<&'v SpecValue<'a>> {
    let at = fields
        .binary_search_by(|(name, _)| name.as_ref().cmp(key))
        .ok()?;
    Some(&fields[at].1)
}

/// Prints the value in TLA+ notation.
impl fmt::Display for SpecValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn list(
            f: &mut fmt::Formatter<'_>,
            open: &str,
            items: &[SpecValue<'_>],
            close: &str,
        ) -> fmt::Result {
            f.write_str(open)?;
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    f.write_str(", ")?;
                }
                write!(f, "{item}")?;
            }
            f.write_str(close)
        }
        match self {
            Self::Str(text) => write!(f, "{text:?}"),
            Self::Bool(flag) => f.write_str(if *flag { "TRUE" } else { "FALSE" }),
            Self::Int(number) => write!(f, "{number}"),
            Self::Set(items) => list(f, "{", items, "}"),
            Self::Seq(items) => list(f, "<<", items, ">>"),
            Self::Record(fields) => {
                f.write_str("[")?;
                for (at, (key, value)) in fields.iter().enumerate() {
                    if at > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{key} |-> {value}")?;
                }
                f.write_str("]")
            }
        }
    }
}

/// A state of the specification: its variables, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecState<'a> {
    vars: Vec<(Cow<'a, str>, SpecValue<'a>)>,
}

impl<'a> SpecState<'a> {
    /// One variable.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&SpecValue<'a>> {
        find(&self.vars, name)
    }

    /// Every variable, sorted by name.
    #[must_use]
    pub fn vars(&self) -> &[(Cow<'a, str>, SpecValue<'a>)] {
        &self.vars
    }

    /// A state from its variables, in any order.
    pub fn new(mut vars: Vec<(Cow<'a, str>, SpecValue<'a>)>) -> Result<Self, GraphError> {
        sort_fields(&mut vars).map_err(GraphError::BadDump)?;
        Ok(Self { vars })
    }

    /// Reads a state as a checker prints it: `/\ name = value` for each variable, or
    /// `name = value` alone where there is one.
    pub(super) fn parse(text: &'a str) -> Result<Self, String> {
        let mut reader = Reader { text, at: 0 };
        let mut vars = Vec::new();
        while reader.take("/\\") || (vars.is_empty() && !reader.at_end()) {
            let name = Cow::Borrowed(reader.name()?);
            reader.expect("=")?;
            vars.push((name, reader.value()?));
        }
        if !reader.at_end() {
            return Err(reader.unexpected("a variable or the end of the state"));
        }
        sort_fields(&mut vars)?;
        Ok(Self { vars })
    }
}

pub(super) fn sort_fields<'a>(fields: &mut [(Cow<'a, str>, SpecValue<'a>)]) -> Result<(), String> {
    if !fields.is_sorted_by(|a, b| a.0 < b.0) {
        fields.sort_by(|a, b| a.0.cmp(&b.0));
        if let Some(twice) = fields.windows(2).find(|pair| pair[0].0 == pair[1].0) {
            return Err(format!("`{}` is given twice", twice[0].0));
        }
    }
    Ok(())
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Reader<'a> {
    fn rest(&self) -> &'a [u8] {
        &self.text.as_bytes()[self.at..]
    }

    fn space(&mut self) {
        let skipped = self
            .rest()
            .iter()
            .take_while(|b| b.is_ascii_whitespace())
            .count();
        self.at += skipped;
    }

    fn at_end(&mut self) -> bool {
        self.space();
        self.at == self.text.len()
    }

    fn take(&mut self, token: &str) -> bool {
        self.space();
        let found = self.rest().starts_with(token.as_bytes());
        if found {
            self.at += token.len();
        }
        found
    }

    fn unexpected(&self, wanted: &str) -> String {
        let near: String = self.text[self.at..].chars().take(40).collect();
        format!("expected {wanted} at byte {}: {near:?}", self.at)
    }

    fn expect(&mut self, token: &str) -> Result<(), String> {
        if self.take(token) {
            Ok(())
        } else {
            Err(self.unexpected(&format!("`{token}`")))
        }
    }

    fn name(&mut self) -> Result<&'a str, String> {
        self.space();
        let rest = &self.text[self.at..];
        // Names are ASCII but for a rare model value, so bytes are looked at first.
        let mut end = rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        if rest.as_bytes().get(end).is_some_and(|b| !b.is_ascii()) {
            end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
        }
        if end == 0 {
            return Err(self.unexpected("a name or a number"));
        }
        self.at += end;
        Ok(&rest[..end])
    }

    fn string(&mut self) -> Result<Cow<'a, str>, String> {
        let start = self.at;
        let mut escaped = false;
        let bytes = self.text.as_bytes();
        while let Some(byte) = bytes.get(self.at) {
            match byte {
                b'"' => {
                    let raw = &self.text[start..self.at];
                    self.at += 1;
                    return Ok(if escaped {
                        Cow::Owned(unescape(raw))
                    } else {
                        Cow::Borrowed(raw)
                    });
                }
                b'\\' => {
                    escaped = true;
                    self.at += 2;
                }
                _ => self.at += 1,
            }
        }
        self.at = start;
        Err(self.unexpected("a string that ends"))
    }

    fn list(&mut self, close: &str) -> Result<Vec<SpecValue<'a>>, String> {
        let mut items = Vec::new();
        if self.take(close) {
            return Ok(items);
        }
        loop {
            items.push(self.value()?);
            if self.take(close) {
                return Ok(items);
            }
            self.expect(",")?;
        }
    }

    fn number(&mut self, negative: bool, digits: &str) -> Result<i64, String> {
        let sign = if negative { "-" } else { "" };
        format!("{sign}{digits}").parse().map_err(|_| {
            format!(
                "`{sign}{digits}` before byte {} is no number of 64 bits",
                self.at
            )
        })
    }

    /// What follows a number: the rest of a range, or nothing.
    fn range(&mut self, first: i64) -> Result<SpecValue<'a>, String> {
        if !self.rest().starts_with(b"..") {
            return Ok(SpecValue::Int(first));
        }
        self.at += 2;
        let negative = self.take("-");
        let digits = self.name()?;
        let last = self.number(negative, digits)?;
        if last
            .checked_sub(first)
            .is_none_or(|length| length >= LONGEST_RANGE)
        {
            return Err(format!(
                "the range {first}..{last} has too many members to read"
            ));
        }
        Ok(SpecValue::Set((first..=last).map(SpecValue::Int).collect()))
    }

    fn value(&mut self) -> Result<SpecValue<'a>, String> {
        self.space();
        match self.rest().first() {
            Some(b'"') => {
                self.at += 1;
                Ok(SpecValue::Str(self.string()?))
            }
            Some(b'{') => {
                self.at += 1;
                Ok(SpecValue::Set(self.list("}")?))
            }
            Some(b'<') => {
                self.expect("<<")?;
                Ok(SpecValue::Seq(self.list(">>")?))
            }
            Some(b'[') => {
                self.at += 1;
                let mut fields = Vec::new();
                loop {
                    let key = Cow::Borrowed(self.name()?);
                    self.expect("|->")?;
                    fields.push((key, self.value()?));
                    if self.take("]") {
                        break;
                    }
                    self.expect(",")?;
                }
                sort_fields(&mut fields)?;
                Ok(SpecValue::Record(fields))
            }
            // A function over values that are no names: `(1 :> {} @@ 2 :> {1})`.
            Some(b'(') => {
                self.at += 1;
                let mut fields = Vec::new();
                loop {
                    let key = match self.value()? {
                        SpecValue::Str(text) => text,
                        other => Cow::Owned(other.to_string()),
                    };
                    self.expect(":>")?;
                    fields.push((key, self.value()?));
                    if !self.take("@@") {
                        break;
                    }
                }
                self.expect(")")?;
                sort_fields(&mut fields)?;
                Ok(SpecValue::Record(fields))
            }
            Some(b'-') => {
                self.at += 1;
                let digits = self.name()?;
                let first = self.number(true, digits)?;
                self.range(first)
            }
            _ => match self.name()? {
                "TRUE" => Ok(SpecValue::Bool(true)),
                "FALSE" => Ok(SpecValue::Bool(false)),
                digits if digits.bytes().all(|b| b.is_ascii_digit()) => {
                    let first = self.number(false, digits)?;
                    self.range(first)
                }
                // A model value is printed as its bare name.
                name => Ok(SpecValue::Str(Cow::Borrowed(name))),
            },
        }
    }
}

/// Undoes one level of backslashes: `\n` is a line end, and any other character after a
/// backslash is itself.
pub(super) fn unescape(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    unescape_into(raw, &mut text);
    text
}

/// As [`unescape`], into a buffer that is used again.
pub(super) fn unescape_into(raw: &str, text: &mut String) {
    text.clear();
    let bytes = raw.as_bytes();
    // What is not copied yet starts here, and always at the start of a character.
    let mut start = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'\\' {
            at += 1;
            continue;
        }
        text.push_str(&raw[start..at]);
        at += 1;
        start = at;
        if bytes.get(at) == Some(&b'n') {
            text.push('\n');
            start += 1;
        }
        // The character after a backslash is copied with what follows, though it is one.
        at += 1;
    }
    if start < raw.len() {
        text.push_str(&raw[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(text: &str) -> SpecState<'_> {
        SpecState::parse(text).unwrap()
    }

    #[test]
    fn reads_every_kind_of_value() {
        let s = state(
            "/\\ n = -3\n/\\ on = TRUE\n/\\ r = [b |-> \"x\", a |-> <<1, 2>>]\n/\\ s = {up, \"down\"}\n/\\ e = {}\n/\\ f = ( 1 :> {} @@ 2 :> {1, 2} @@\n 10 :> 4..6 )",
        );
        assert_eq!(s.get("n").unwrap().as_int(), Some(-3));
        assert_eq!(s.get("on").unwrap().as_bool(), Some(true));
        assert_eq!(
            s.get("r").unwrap().get("a").unwrap().items().unwrap().len(),
            2
        );
        assert_eq!(
            s.get("r").unwrap().to_string(),
            "[a |-> <<1, 2>>, b |-> \"x\"]"
        );
        assert_eq!(s.get("s").unwrap().items().unwrap()[0].as_str(), Some("up"));
        assert_eq!(s.get("e").unwrap().items(), Some(&[][..]));
        assert_eq!(
            s.get("f").unwrap().get("10").unwrap().to_string(),
            "{4, 5, 6}"
        );
        assert_eq!(s.get("missing"), None);
    }

    #[test]
    fn a_single_variable_may_stand_without_a_conjunction() {
        assert_eq!(state("n = 1").get("n").unwrap().as_int(), Some(1));
    }

    #[test]
    fn one_level_of_backslashes_is_undone() {
        for (raw, text) in [
            ("", ""),
            ("plain", "plain"),
            (r#"/\\ s = \"a\"\n/\\ t"#, "/\\ s = \"a\"\n/\\ t"),
            (r"\\n\\\n", "\\n\\\n"),
            (r"\é\\", "é\\"),
            ("cut\\", "cut"),
        ] {
            assert_eq!(unescape(raw), text, "{raw}");
        }
    }

    #[test]
    fn a_string_keeps_what_it_escapes() {
        assert_eq!(
            state(r#"s = "a\"b\\c""#).get("s").unwrap().as_str(),
            Some(r#"a"b\c"#)
        );
    }

    #[test]
    fn a_range_may_be_empty_or_negative() {
        assert_eq!(state("s = 1..0").get("s").unwrap().items(), Some(&[][..]));
        assert_eq!(
            state("s = -1..1").get("s").unwrap().to_string(),
            "{-1, 0, 1}"
        );
    }

    #[test]
    fn refuses_what_is_no_state() {
        for bad in [
            "/\\ n = ",
            "/\\ n 1",
            "n = 1 2",
            "n = {1, 2",
            "n = \"open",
            "n = \"open\\",
            "n = [a |-> 1, a |-> 2]",
            "n = 0..99999999999",
            "n = -9223372036854775808..9223372036854775807",
            "n = 99999999999999999999",
        ] {
            assert!(SpecState::parse(bad).is_err(), "{bad}");
        }
    }
}
