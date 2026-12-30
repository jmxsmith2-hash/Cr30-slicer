//! Settings and project files, written in TOML (version 1.0).
//!
//! [`parse`] and [`write`] go between text and a tree of [`Value`]s; the
//! [`Field`] trait goes between that tree and the slicer's own types. A
//! setting missing from a file keeps its default and an unknown one is
//! ignored, so files move between versions of the slicer.

use std::collections::HashMap;
use std::fmt::Write as _;

/// Arrays and inline tables may nest this deep.
const MAX_DEPTH: usize = 128;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    String(String),
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Array(Vec<Value>),
    Table(Table),
}

/// How a table came to be, which decides what may still be added to it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Kind {
    /// Only mentioned on the way to a deeper table.
    #[default]
    Implicit,
    /// Named by its own `[header]`.
    Header,
    /// One of a `[[list]]`.
    Element,
    /// Made by a dotted key.
    Dotted,
    /// Written whole, as `{ … }`.
    Inline,
}

/// Keys and values in the order written.
#[derive(Clone, Debug, Default)]
pub struct Table {
    entries: Vec<(String, Value)>,
    index: HashMap<String, usize>,
    kind: Kind,
}

impl PartialEq for Table {
    fn eq(&self, other: &Table) -> bool {
        self.entries == other.entries
    }
}

impl Table {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.index.get(key).map(|&i| &self.entries[i].1)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.index.get(key).map(|&i| &mut self.entries[i].1)
    }

    /// Set a key, replacing what it held.
    pub fn insert(&mut self, key: &str, value: Value) {
        match self.get_mut(key) {
            Some(slot) => *slot = value,
            None => {
                self.index.insert(key.to_string(), self.entries.len());
                self.entries.push((key.to_string(), value));
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v))
    }
}

/// What was wrong, and where.
#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    /// Line in the file, or 0 when the text parsed and a value was wrong.
    pub line: usize,
    pub what: String,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line > 0 {
            write!(f, "line {}: {}", self.line, self.what)
        } else {
            f.write_str(&self.what)
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    fn value(what: impl Into<String>) -> Error {
        Error { line: 0, what: what.into() }
    }

    /// Name the setting a value error came from.
    pub(crate) fn inside(mut self, name: &str) -> Error {
        self.what = format!("{name}: {}", self.what);
        self
    }
}

// ---------------------------------------------------------------- reading

struct Parser<'a> {
    text: &'a str,
    at: usize,
}

type Result<T> = std::result::Result<T, Error>;

impl<'a> Parser<'a> {
    fn wrong<T>(&self, what: impl Into<String>) -> Result<T> {
        let line = 1 + self.text.as_bytes()[..self.at.min(self.text.len())].iter().filter(|&&b| b == b'\n').count();
        Err(Error { line, what: what.into() })
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn eat(&mut self, s: &str) -> bool {
        let found = self.rest().starts_with(s);
        if found {
            self.at += s.len();
        }
        found
    }

    /// Spaces and tabs.
    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.at += 1;
        }
    }

    fn comment(&mut self) {
        if self.peek() == Some(b'#') {
            self.at += self.rest().find('\n').unwrap_or(self.rest().len());
        }
    }

    /// Spaces, comments and line ends.
    fn blank(&mut self) {
        loop {
            self.space();
            self.comment();
            if !(self.eat("\n") || self.eat("\r\n")) {
                return;
            }
        }
    }

    fn end_of_line(&mut self) -> Result<()> {
        self.space();
        self.comment();
        if self.at == self.text.len() || self.eat("\n") || self.eat("\r\n") {
            Ok(())
        } else {
            self.wrong("expected the end of the line")
        }
    }

    /// `a`, `"b c"`, `d.'e'`: the parts of a key.
    fn key(&mut self) -> Result<Vec<String>> {
        let mut parts = Vec::new();
        loop {
            self.space();
            let part = match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    self.basic_string(false)?
                }
                Some(b'\'') => {
                    self.at += 1;
                    self.literal_string(false)?
                }
                _ => {
                    let n = self.rest().bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-').count();
                    if n == 0 {
                        return self.wrong("expected a name");
                    }
                    let part = self.rest()[..n].to_string();
                    self.at += n;
                    part
                }
            };
            parts.push(part);
            self.space();
            if !self.eat(".") {
                return Ok(parts);
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value> {
        if depth > MAX_DEPTH {
            return self.wrong("nested too deeply");
        }
        if self.eat("\"\"\"") {
            return self.basic_string(true).map(Value::String);
        }
        if self.eat("\"") {
            return self.basic_string(false).map(Value::String);
        }
        if self.eat("'''") {
            return self.literal_string(true).map(Value::String);
        }
        if self.eat("'") {
            return self.literal_string(false).map(Value::String);
        }
        if self.eat("[") {
            let mut items = Vec::new();
            loop {
                self.blank();
                if self.eat("]") {
                    return Ok(Value::Array(items));
                }
                items.push(self.value(depth + 1)?);
                self.blank();
                if !self.eat(",") {
                    self.blank();
                    return if self.eat("]") { Ok(Value::Array(items)) } else { self.wrong("expected , or ]") };
                }
            }
        }
        if self.eat("{") {
            let mut table = Table::default();
            loop {
                self.blank();
                if self.eat("}") {
                    break;
                }
                let key = self.key()?;
                // TOML 1.1 lets an inline table run over several lines.
                self.blank();
                if !self.eat("=") {
                    return self.wrong("expected =");
                }
                self.blank();
                let value = self.value(depth + 1)?;
                self.set(&mut table, &key, value)?;
                self.blank();
                if !self.eat(",") {
                    if self.eat("}") {
                        break;
                    }
                    return self.wrong("expected , or }");
                }
            }
            seal(&mut table);
            return Ok(Value::Table(table));
        }
        // true, false or a number: everything up to what can follow a value.
        let n = self.rest().find([' ', '\t', '\r', '\n', ',', ']', '}', '#']).unwrap_or(self.rest().len());
        let word = &self.rest()[..n];
        let value = match word {
            "true" => Value::Boolean(true),
            "false" => Value::Boolean(false),
            _ => match number(word) {
                Some(v) => v,
                None => return self.wrong(format!("\"{word}\" isn't a value (text needs quotes)")),
            },
        };
        self.at += n;
        Ok(value)
    }

    /// The rest of a `"…"` or, with `multi`, a `"""…"""` string.
    fn basic_string(&mut self, multi: bool) -> Result<String> {
        let mut out = String::new();
        if multi {
            // A line end straight after the opening quotes isn't part of it.
            let _ = self.eat("\n") || self.eat("\r\n");
        }
        loop {
            let Some(c) = self.rest().chars().next() else { return self.wrong("text with no closing quote") };
            match c {
                '"' if !multi => {
                    self.at += 1;
                    return Ok(out);
                }
                '"' if self.rest().starts_with("\"\"\"") => {
                    // Up to two quotes may end the text itself.
                    let quotes = self.rest().bytes().take_while(|&b| b == b'"').count().min(5);
                    out.extend(std::iter::repeat_n('"', quotes - 3));
                    self.at += quotes;
                    return Ok(out);
                }
                '\\' => {
                    self.at += 1;
                    if multi && self.line_continuation() {
                        continue;
                    }
                    out.push(self.escape()?);
                }
                '\n' if !multi => return self.wrong("text with no closing quote"),
                '\r' if multi && self.rest().starts_with("\r\n") => {
                    out.push('\n');
                    self.at += 2;
                }
                c if c.is_control() && c != '\t' && c != '\n' => return self.wrong("control character in text"),
                c => {
                    out.push(c);
                    self.at += c.len_utf8();
                }
            }
        }
    }

    /// After a backslash: if only blanks remain on the line, skip them and all
    /// the blank space that follows.
    fn line_continuation(&mut self) -> bool {
        let rest = self.rest().trim_start_matches([' ', '\t']);
        if !(rest.starts_with('\n') || rest.starts_with("\r\n")) {
            return false;
        }
        self.at = self.text.len() - rest.trim_start_matches([' ', '\t', '\r', '\n']).len();
        true
    }

    fn escape(&mut self) -> Result<char> {
        let Some(c) = self.rest().chars().next() else { return self.wrong("text with no closing quote") };
        self.at += c.len_utf8();
        let digits = match c {
            'b' => return Ok('\u{8}'),
            't' => return Ok('\t'),
            'n' => return Ok('\n'),
            'f' => return Ok('\u{c}'),
            'r' => return Ok('\r'),
            'e' => return Ok('\u{1b}'),
            '"' => return Ok('"'),
            '\\' => return Ok('\\'),
            'x' => 2,
            'u' => 4,
            'U' => 8,
            _ => return self.wrong(format!("unknown escape \\{c}")),
        };
        let code = self.rest().get(..digits).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
        match code.and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32) {
            Some(ch) => {
                self.at += digits;
                Ok(ch)
            }
            None => self.wrong("bad character code"),
        }
    }

    /// The rest of a `'…'` or `'''…'''` string, taken as written.
    fn literal_string(&mut self, multi: bool) -> Result<String> {
        if multi {
            let _ = self.eat("\n") || self.eat("\r\n");
        }
        let end = if multi { "'''" } else { "'" };
        let Some(mut n) = self.rest().find(end) else { return self.wrong("text with no closing quote") };
        if multi {
            // Up to two quotes may end the text itself.
            let quotes = self.rest()[n..].bytes().take_while(|&b| b == b'\'').count().min(5);
            n += quotes - 3;
        }
        let out = self.rest()[..n].replace("\r\n", "\n");
        if out.chars().any(|c| c.is_control() && c != '\t' && !(multi && c == '\n')) {
            return self.wrong(if multi { "control character in text" } else { "text with no closing quote" });
        }
        self.at += n + end.len();
        Ok(out)
    }

    /// Set a possibly dotted key inside `table`.
    fn set(&self, table: &mut Table, key: &[String], value: Value) -> Result<()> {
        let (last, path) = key.split_last().expect("a key has at least one part");
        let mut at = table;
        for part in path {
            if at.get(part).is_none() {
                at.insert(part, Value::Table(Table { kind: Kind::Dotted, ..Table::default() }));
            }
            at = match at.get_mut(part) {
                Some(Value::Table(t)) if matches!(t.kind, Kind::Dotted | Kind::Implicit) => {
                    t.kind = Kind::Dotted;
                    t
                }
                _ => return self.wrong(format!("\"{part}\" is already set")),
            };
        }
        if at.get(last).is_some() {
            return self.wrong(format!("\"{last}\" is set twice"));
        }
        at.insert(last, value);
        Ok(())
    }

    /// The table a `[a.b]` or `[[a.b]]` header opens.
    fn open<'t>(&self, root: &'t mut Table, key: &[String], list: bool) -> Result<&'t mut Table> {
        let (last, path) = key.split_last().expect("a key has at least one part");
        let mut at = root;
        for part in path {
            if at.get(part).is_none() {
                at.insert(part, Value::Table(Table::default()));
            }
            at = match at.get_mut(part) {
                Some(Value::Table(t)) if t.kind != Kind::Inline => t,
                // A header under a list goes into its last element.
                Some(Value::Array(a)) => match a.last_mut() {
                    Some(Value::Table(t)) if t.kind == Kind::Element => t,
                    _ => return self.wrong(format!("\"{part}\" isn't a table")),
                },
                _ => return self.wrong(format!("\"{part}\" isn't a table")),
            };
        }
        if list {
            if at.get(last).is_none() {
                at.insert(last, Value::Array(Vec::new()));
            } else if !matches!(at.get(last), Some(Value::Array(a)) if matches!(a.last(), Some(Value::Table(t)) if t.kind == Kind::Element)) {
                return self.wrong(format!("\"{last}\" is already set"));
            }
            let Some(Value::Array(a)) = at.get_mut(last) else { unreachable!("just checked") };
            a.push(Value::Table(Table { kind: Kind::Element, ..Table::default() }));
            let Some(Value::Table(t)) = a.last_mut() else { unreachable!("just pushed") };
            return Ok(t);
        }
        if at.get(last).is_none() {
            at.insert(last, Value::Table(Table::default()));
        }
        match at.get_mut(last) {
            Some(Value::Table(t)) if t.kind == Kind::Implicit => {
                t.kind = Kind::Header;
                Ok(t)
            }
            _ => self.wrong(format!("[{}] appears twice", key.join("."))),
        }
    }
}

/// An inline table is complete: nothing may be added to it or inside it.
fn seal(table: &mut Table) {
    table.kind = Kind::Inline;
    for (_, v) in &mut table.entries {
        if let Value::Table(t) = v {
            seal(t);
        }
    }
}

/// An integer or float as TOML writes them.
fn number(word: &str) -> Option<Value> {
    let (sign, body) = match word.as_bytes().first()? {
        b'+' => ("", &word[1..]),
        b'-' => ("-", &word[1..]),
        _ => ("", word),
    };
    match body {
        "inf" => return Some(Value::Float(if sign == "-" { f64::NEG_INFINITY } else { f64::INFINITY })),
        "nan" => return Some(Value::Float(f64::NAN)),
        _ => {}
    }
    // Underscores may separate digits, and only digits.
    let b = body.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_hexdigit);
    if (0..b.len()).any(|i| b[i] == b'_' && !(i > 0 && digit(i - 1) && digit(i + 1))) {
        return None;
    }
    let body = body.replace('_', "");
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = body.strip_prefix(prefix) {
            if !sign.is_empty() || word.starts_with('+') || digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return None;
            }
            return i64::from_str_radix(digits, radix).ok().map(Value::Integer);
        }
    }
    // Digits, then maybe a point with digits, then maybe an exponent.
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let whole = digits(&body);
    if whole == 0 || (whole > 1 && body.starts_with('0')) {
        return None;
    }
    let mut rest = &body[whole..];
    if rest.is_empty() {
        return format!("{sign}{body}").parse().ok().map(Value::Integer);
    }
    if let Some(after) = rest.strip_prefix('.') {
        let n = digits(after);
        if n == 0 {
            return None;
        }
        rest = &after[n..];
    }
    if let Some(after) = rest.strip_prefix(['e', 'E']) {
        let after = after.strip_prefix(['+', '-']).unwrap_or(after);
        let n = digits(after);
        if n == 0 {
            return None;
        }
        rest = &after[n..];
    }
    if !rest.is_empty() {
        return None;
    }
    format!("{sign}{body}").parse::<f64>().ok().filter(|v| v.is_finite()).map(Value::Float)
}

/// Read a whole document.
pub fn parse(text: &str) -> Result<Table> {
    let mut p = Parser { text, at: 0 };
    p.eat("\u{feff}");
    let mut root = Table { kind: Kind::Header, ..Table::default() };
    let mut header: Option<(Vec<String>, bool)> = None;
    loop {
        p.blank();
        if p.at == text.len() {
            return Ok(root);
        }
        if p.eat("[") {
            let list = p.eat("[");
            let key = p.key()?;
            if !(p.eat("]") && (!list || p.eat("]"))) {
                return p.wrong("expected ]");
            }
            p.end_of_line()?;
            p.open(&mut root, &key, list)?;
            header = Some((key, list));
        } else {
            let key = p.key()?;
            if !p.eat("=") {
                return p.wrong("expected =");
            }
            p.space();
            let value = p.value(0)?;
            p.end_of_line()?;
            let table = match &header {
                None => &mut root,
                Some((path, _)) => current(&mut root, path),
            };
            p.set(table, &key, value)?;
        }
    }
}

/// The table the last header opened.
fn current<'t>(root: &'t mut Table, path: &[String]) -> &'t mut Table {
    path.iter().fold(root, |at, part| match at.get_mut(part) {
        Some(Value::Table(t)) => t,
        Some(Value::Array(a)) => match a.last_mut() {
            Some(Value::Table(t)) => t,
            _ => unreachable!("opened by the header"),
        },
        _ => unreachable!("opened by the header"),
    })
}

// ---------------------------------------------------------------- writing

fn write_key(out: &mut String, key: &str) {
    if !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        out.push_str(key);
    } else {
        // A key is always one line, so anything unusual is escaped.
        out.push('"');
        for c in key.chars() {
            if c == '\n' {
                out.push_str("\\n");
            } else {
                escape_into(out, c.encode_utf8(&mut [0; 4]));
            }
        }
        out.push('"');
    }
}

/// The quoting that leaves the text most readable: as it is between quotes,
/// over several lines when it has several, escaped only when it must be.
fn write_string(out: &mut String, s: &str) {
    let control = s.chars().any(|c| c.is_control() && c != '\n');
    if !s.contains('\n') {
        if !control && !s.contains(['"', '\\']) {
            let _ = write!(out, "\"{s}\"");
        } else if !control && !s.contains('\'') {
            let _ = write!(out, "'{s}'");
        } else {
            out.push('"');
            escape_into(out, s);
            out.push('"');
        }
    } else if !control && !s.contains('\\') && !s.contains("\"\"\"") && !s.ends_with('"') {
        let _ = write!(out, "\"\"\"\n{s}\"\"\"");
    } else if !control && !s.contains("'''") && !s.ends_with('\'') {
        let _ = write!(out, "'''\n{s}'''");
    } else {
        out.push_str("\"\"\"\n");
        escape_into(out, s);
        out.push_str("\"\"\"");
    }
}

/// The inside of a basic string. Line ends stay as they are when the string is
/// written over several lines, which it is when it has any.
fn escape_into(out: &mut String, s: &str) {
    let multi = s.contains('\n');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' if multi => out.push('\n'),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
}

/// A value on the right of `=`, or inside brackets.
fn write_value(out: &mut String, v: &Value) {
    match v {
        Value::String(s) => write_string(out, s),
        Value::Integer(i) => {
            let _ = write!(out, "{i}");
        }
        Value::Float(f) if f.is_nan() => out.push_str("nan"),
        Value::Float(f) => {
            let text = f.to_string();
            out.push_str(&text);
            // A float keeps its point, so it reads back as one.
            if f.is_finite() && !text.contains('.') {
                out.push_str(".0");
            }
        }
        Value::Boolean(b) => {
            let _ = write!(out, "{b}");
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Table(t) => {
            out.push_str("{ ");
            for (i, (k, v)) in t.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_key(out, k);
                out.push_str(" = ");
                write_value(out, v);
            }
            out.push_str(" }");
        }
    }
}

/// Whether a value gets sections of its own.
fn sections(v: &Value) -> bool {
    match v {
        Value::Table(_) => true,
        Value::Array(a) => !a.is_empty() && a.iter().all(|x| matches!(x, Value::Table(_))),
        _ => false,
    }
}

fn write_table(out: &mut String, path: &mut String, table: &Table) {
    for (key, value) in table.iter().filter(|(_, v)| !sections(v)) {
        write_key(out, key);
        out.push_str(" = ");
        match value {
            // Long lists go one item to a line.
            Value::Array(items) if items.len() > 1 => {
                out.push_str("[\n");
                for item in items {
                    out.push_str("    ");
                    write_value(out, item);
                    out.push_str(",\n");
                }
                out.push(']');
            }
            v => write_value(out, v),
        }
        out.push('\n');
    }
    for (key, value) in table.iter().filter(|(_, v)| sections(v)) {
        let back = path.len();
        if back > 0 {
            path.push('.');
        }
        write_key(path, key);
        let (list, tables): (bool, Vec<&Value>) = match value {
            Value::Array(a) => (true, a.iter().collect()),
            v => (false, vec![v]),
        };
        for t in tables {
            let Value::Table(t) = t else { continue };
            // A table holding only tables needs no header of its own.
            if list || t.entries.is_empty() || t.iter().any(|(_, v)| !sections(v)) {
                if !out.is_empty() {
                    out.push('\n');
                }
                let _ = if list { writeln!(out, "[[{path}]]") } else { writeln!(out, "[{path}]") };
            }
            write_table(out, path, t);
        }
        path.truncate(back);
    }
}

/// The document for `table`.
pub fn write(table: &Table) -> String {
    let mut out = String::new();
    write_table(&mut out, &mut String::new(), table);
    out
}

// ---------------------------------------------------------------- types

/// A type that can be stored in a settings or project file.
pub trait Field: Sized {
    /// None leaves the key out.
    fn to_value(&self) -> Option<Value>;
    fn from_value(v: &Value) -> Result<Self>;
}

fn expected<T>(what: &str, got: &Value) -> Result<T> {
    let got = match got {
        Value::String(_) => "text",
        Value::Integer(_) => "a whole number",
        Value::Float(_) => "a number",
        Value::Boolean(_) => "true or false",
        Value::Array(_) => "a list",
        Value::Table(_) => "a table",
    };
    Err(Error::value(format!("expected {what}, found {got}")))
}

impl Field for String {
    fn to_value(&self) -> Option<Value> {
        Some(Value::String(self.clone()))
    }
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::String(s) => Ok(s.clone()),
            v => expected("text", v),
        }
    }
}

impl Field for bool {
    fn to_value(&self) -> Option<Value> {
        Some(Value::Boolean(*self))
    }
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Boolean(b) => Ok(*b),
            v => expected("true or false", v),
        }
    }
}

impl Field for f64 {
    fn to_value(&self) -> Option<Value> {
        Some(Value::Float(*self))
    }
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Float(f) => Ok(*f),
            // "bed_width = 200" is as good as 200.0.
            Value::Integer(i) => Ok(*i as f64),
            v => expected("a number", v),
        }
    }
}

impl Field for u32 {
    fn to_value(&self) -> Option<Value> {
        Some(Value::Integer((*self).into()))
    }
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Integer(i) => u32::try_from(*i).map_err(|_| Error::value(format!("{i} is out of range"))),
            v => expected("a whole number", v),
        }
    }
}

impl<T: Field> Field for Option<T> {
    fn to_value(&self) -> Option<Value> {
        self.as_ref().and_then(Field::to_value)
    }
    fn from_value(v: &Value) -> Result<Self> {
        T::from_value(v).map(Some)
    }
}

impl<T: Field> Field for Vec<T> {
    fn to_value(&self) -> Option<Value> {
        Some(Value::Array(self.iter().filter_map(Field::to_value).collect()))
    }
    fn from_value(v: &Value) -> Result<Self> {
        match v {
            Value::Array(a) => a.iter().map(T::from_value).collect(),
            v => expected("a list", v),
        }
    }
}

impl<const N: usize> Field for [f64; N] {
    fn to_value(&self) -> Option<Value> {
        Some(Value::Array(self.iter().map(|&f| Value::Float(f)).collect()))
    }
    fn from_value(v: &Value) -> Result<Self> {
        let list = Vec::<f64>::from_value(v)?;
        let n = list.len();
        list.try_into().map_err(|_| Error::value(format!("expected {N} numbers, found {n}")))
    }
}

/// Store an enum of plain names as its name.
macro_rules! names {
    ($type:ident { $($variant:ident),+ }) => {
        impl crate::config::Field for $type {
            fn to_value(&self) -> Option<crate::config::Value> {
                let name = match self {
                    $($type::$variant => stringify!($variant),)+
                };
                Some(crate::config::Value::String(name.to_string()))
            }
            fn from_value(v: &crate::config::Value) -> Result<Self, crate::config::Error> {
                let name = String::from_value(v)?;
                match name.as_str() {
                    $(x if x == stringify!($variant) => Ok($type::$variant),)+
                    _ => Err(crate::config::Error {
                        line: 0,
                        what: format!("\"{name}\" isn't one of {}", [$(stringify!($variant)),+].join(", ")),
                    }),
                }
            }
        }
    };
}

/// Store a struct as a table with a key for each field. A missing key keeps
/// the value the struct's default has. Every field must be listed, or the
/// writer doesn't compile.
macro_rules! record {
    ($type:ident { $($field:ident),+ $(,)? }) => {
        impl crate::config::Field for $type {
            fn to_value(&self) -> Option<crate::config::Value> {
                let $type { $($field),+ } = self;
                let mut table = crate::config::Table::default();
                $(if let Some(v) = crate::config::Field::to_value($field) {
                    table.insert(stringify!($field), v);
                })+
                Some(crate::config::Value::Table(table))
            }
            fn from_value(v: &crate::config::Value) -> Result<Self, crate::config::Error> {
                let table = crate::config::table(v)?;
                let mut out = <$type>::default();
                $(if let Some(v) = table.get(stringify!($field)) {
                    out.$field = crate::config::Field::from_value(v).map_err(|e| e.inside(stringify!($field)))?;
                })+
                Ok(out)
            }
        }
    };
}

pub(crate) use {names, record};

/// The table in `v`.
pub(crate) fn table(v: &Value) -> Result<&Table> {
    match v {
        Value::Table(t) => Ok(t),
        v => expected("a table", v),
    }
}

/// A record as a whole document.
pub fn to_string(record: &impl Field) -> String {
    match record.to_value() {
        Some(Value::Table(t)) => write(&t),
        _ => String::new(),
    }
}

/// A record from a whole document.
pub fn from_str<T: Field>(text: &str) -> Result<T> {
    T::from_value(&Value::Table(parse(text)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(t: &'a Table, path: &str) -> &'a Value {
        let mut parts = path.split('.');
        let first = t.get(parts.next().unwrap()).unwrap();
        parts.fold(first, |v, part| match v {
            Value::Table(t) => t.get(part).unwrap(),
            Value::Array(a) => &a[part.parse::<usize>().unwrap()],
            _ => panic!("no {part}"),
        })
    }

    #[test]
    fn reads_the_forms_people_write() {
        let t = parse(concat!(
            "# a comment\r\n",
            "a = \"x\\ty \\\"z\\\" \\u00e9\"   # trailing\n",
            "b = 'C:\\new'\n",
            "c = \"\"\"\nfirst\nsecond \\\n     joined\"\"\"\n",
            "d = '''\nraw \\n'''\n",
            "n = [ 1_000, -2, +3, 0x1F, 0o17, 0b101 ]\n",
            "f = [1.5, -0.0, 6.02e+23, 1E3, inf, -inf]\n",
            "g = [\n  [1, 2], # pair\n  [3, 4],\n]\n",
            "h = { x = 1, y.z = true }\n",
            "i.j.k = false\n",
            "\"quoted key\" = 1\n",
            "[s.t]\nv = 1\n[s]\nw = 2\n",
            "[[l]]\nn = 1\n[l.sub]\nm = 2\n[[l]]\nn = 3\n",
        ))
        .unwrap();
        assert_eq!(*get(&t, "a"), Value::String("x\ty \"z\" é".into()));
        assert_eq!(*get(&t, "b"), Value::String("C:\\new".into()));
        assert_eq!(*get(&t, "c"), Value::String("first\nsecond joined".into()));
        assert_eq!(*get(&t, "d"), Value::String("raw \\n".into()));
        assert_eq!(*get(&t, "n.3"), Value::Integer(31));
        assert_eq!(*get(&t, "f.2"), Value::Float(6.02e23));
        assert_eq!(*get(&t, "g.1.0"), Value::Integer(3));
        assert_eq!(*get(&t, "h.y.z"), Value::Boolean(true));
        assert_eq!(*get(&t, "i.j.k"), Value::Boolean(false));
        assert_eq!(*get(&t, "quoted key"), Value::Integer(1));
        assert_eq!(*get(&t, "s.t.v"), Value::Integer(1));
        assert_eq!(*get(&t, "s.w"), Value::Integer(2));
        assert_eq!(*get(&t, "l.0.sub.m"), Value::Integer(2));
        assert_eq!(*get(&t, "l.1.n"), Value::Integer(3));
    }

    #[test]
    fn mistakes_are_errors_with_a_line() {
        for bad in [
            "a", "a =", "= 1", "a = x", "a = 1 b = 2", "a = 1\na = 2", "[t]\n[t]", "a = 1\n[a]", "a = []\n[[a]]",
            "a = {x=1}\n[a.y]", "a = \"open", "a = 'open", "a = \"\"\"open", "a = [1, 2", "a = {x = 1", "a = 01", "a = 1.",
            "a = .5", "a = 1__0", "a = _1", "a = -0x1", "a = 1e", "a = \"\\q\"", "a = \"\\ud800\"", "[t\n", "[]", "a..b = 1",
            "a = 2024-01-01",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(parse("a = 1\nb = 2\nc = ?\n").unwrap_err().line, 3);
        assert!(parse(&format!("a = {}", "[".repeat(100_000))).is_err());
    }

    #[test]
    fn what_is_written_reads_back() {
        let odd = [
            "", "plain", "with \"quotes\"", "it's", "both ' and \"", "back\\slash", "tab\there", "bell\u{7}\r\n", "two\nlines\n",
            "\nstarts with a line end", "ends with \"\nx\"", "'''\n\"\"\"", "é 日 😀", "quote at end\n\"", "a\\\nb",
        ];
        let mut inner = Table::default();
        for (i, s) in odd.iter().enumerate() {
            inner.insert(&format!("s{i}"), Value::String(s.to_string()));
            inner.insert(s, Value::Integer(i as i64));
        }
        let mut t = Table::default();
        t.insert("floats", Value::Array([200.0, -0.0, 0.42, 1e-7, 1e300, f64::INFINITY].map(Value::Float).into()));
        t.insert("pairs", Value::Array(vec![[1.0, 2.0].to_value().unwrap(), [3.0, 4.0].to_value().unwrap()]));
        t.insert("none", Value::Array(Vec::new()));
        t.insert("text", Value::Table(inner.clone()));
        t.insert("empty", Value::Table(Table::default()));
        let mut nest = Table::default();
        nest.insert("deeper", Value::Table(inner.clone()));
        t.insert("only tables", Value::Table(nest.clone()));
        t.insert("list", Value::Array(vec![Value::Table(nest), Value::Table(Table::default()), Value::Table(inner)]));
        let text = write(&t);
        let back = parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        // Sections come after plain keys, so compare by key, not by order.
        for (k, v) in t.iter() {
            assert_eq!(back.get(k), Some(v), "{k}\n{text}");
        }
        assert!(write(&parse("x = nan").unwrap()).contains("x = nan"));
    }
}
