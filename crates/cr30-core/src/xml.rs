//! Walking the tags of an XML document, which is all a 3MF model needs.
//!
//! Tags and their attributes come out in order. Text, comments, CDATA,
//! processing instructions and the doctype are stepped over. A tag that isn't
//! closed, or closed out of order, is an error. Nothing is copied: names and
//! values borrow from the document, with entities left as written.

pub(crate) enum Tag<'a> {
    /// `<name …>` or, with `empty`, `<name …/>`, which gets no `Close`.
    Open {
        name: &'a str,
        attributes: &'a str,
        #[cfg_attr(not(test), allow(dead_code))]
        empty: bool,
    },
    /// `</name>`.
    Close { name: &'a str },
}

pub(crate) struct Reader<'a> {
    text: &'a str,
    at: usize,
    /// Names of the elements still open, prefix and all.
    open: Vec<&'a str>,
}

/// A name without its namespace prefix.
pub(crate) fn local(name: &str) -> &str {
    name.split_once(':').map_or(name, |(_, local)| local)
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

impl<'a> Reader<'a> {
    pub fn new(text: &'a str) -> Reader<'a> {
        Reader { text, at: 0, open: Vec::new() }
    }

    fn wrong(&self, what: &str) -> String {
        let line = 1 + self.text.as_bytes()[..self.at].iter().filter(|&&b| b == b'\n').count();
        format!("{what} on line {line}")
    }

    /// Step past the next `end`, starting `skip` bytes into the current markup.
    fn past(&mut self, skip: usize, end: &str) -> Result<&'a str, String> {
        let from = self.at + skip;
        let found = self.text[from..].find(end).ok_or_else(|| self.wrong("markup that never ends"))?;
        self.at = from + found + end.len();
        Ok(&self.text[from..from + found])
    }

    /// The end of the `<…>` at the current place: the first `>` outside quotes
    /// and, for a doctype, outside `[…]`.
    fn closing_bracket(&self, brackets: bool) -> Result<usize, String> {
        let bytes = self.text.as_bytes();
        let (mut quote, mut depth) = (None, 0usize);
        for (i, &b) in bytes.iter().enumerate().skip(self.at + 1) {
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None => match b {
                    b'"' | b'\'' => quote = Some(b),
                    b'[' if brackets => depth += 1,
                    b']' if brackets => depth = depth.saturating_sub(1),
                    b'>' if depth == 0 => return Ok(i),
                    _ => {}
                },
            }
        }
        Err(self.wrong("a tag that never ends"))
    }

    /// The next tag, or None at the end of the document.
    pub fn next(&mut self) -> Result<Option<Tag<'a>>, String> {
        loop {
            let Some(found) = self.text[self.at..].find('<') else { return Ok(None) };
            self.at += found;
            let rest = &self.text[self.at..];
            if rest.starts_with("<!--") {
                self.past(4, "-->")?;
            } else if rest.starts_with("<![CDATA[") {
                self.past(9, "]]>")?;
            } else if rest.starts_with("<!DOCTYPE") {
                self.at = self.closing_bracket(true)? + 1;
            } else if rest.starts_with("<!") {
                return Err(self.wrong("unknown markup"));
            } else if rest.starts_with("<?") {
                self.past(2, "?>")?;
            } else if rest.starts_with("</") {
                let name = self.past(2, ">")?.trim_end_matches(is_space);
                if self.open.pop() != Some(name) {
                    return Err(self.wrong("a closing tag that doesn't match"));
                }
                return Ok(Some(Tag::Close { name }));
            } else {
                let end = self.closing_bracket(false)?;
                let mut inside = &self.text[self.at + 1..end];
                self.at = end + 1;
                let empty = inside.ends_with('/');
                if empty {
                    inside = &inside[..inside.len() - 1];
                }
                let split = inside.find(is_space).unwrap_or(inside.len());
                let (name, attributes) = inside.split_at(split);
                if !empty {
                    self.open.push(name);
                }
                return Ok(Some(Tag::Open { name, attributes, empty }));
            }
        }
    }
}

/// The `key="value"` pairs of a tag, keys as written. Reading stops at the
/// first thing that isn't one.
pub(crate) fn attributes(mut s: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || {
        s = s.trim_start_matches(is_space);
        let (key, rest) = s.split_once('=')?;
        let key = key.trim_end_matches(is_space);
        let rest = rest.trim_start_matches(is_space);
        let quote = rest.chars().next().filter(|&c| c == '"' || c == '\'')?;
        let (value, after) = rest[1..].split_once(quote)?;
        s = after;
        (!key.is_empty() && !key.contains(is_space)).then_some((key, value))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The document as a list: "+name k=v", "-name", "name/" for empty.
    fn walk(doc: &str) -> Result<Vec<String>, String> {
        let mut r = Reader::new(doc);
        let mut out = Vec::new();
        while let Some(tag) = r.next()? {
            out.push(match tag {
                Tag::Open { name, attributes: a, empty } => {
                    let a: String = attributes(a).map(|(k, v)| format!(" {k}={v}")).collect();
                    if empty {
                        format!("{name}{a}/")
                    } else {
                        format!("+{name}{a}")
                    }
                }
                Tag::Close { name } => format!("-{name}"),
            });
        }
        Ok(out)
    }

    #[test]
    fn tags_in_order_and_the_rest_skipped() {
        let doc = "\u{feff}<?xml version=\"1.0\"?>\n<!DOCTYPE a [ <!ENTITY x \">\"> ]>\n<a xmlns:p='u'>text &amp; <!-- <no> --> <![CDATA[<no>]]>\n <p:b k = \"1 > 0\" p:j='say \"hi\"' /><c\n></c ></a>\n";
        assert_eq!(walk(doc).unwrap(), ["+a xmlns:p=u", "p:b k=1 > 0 p:j=say \"hi\"/", "+c", "-c", "-a"]);
        assert_eq!(local("p:b"), "b");
        assert_eq!(local("b"), "b");
    }

    #[test]
    fn broken_documents_are_errors() {
        for bad in ["<a", "<a b=\"1>", "<!-- x", "<![CDATA[ x", "<? x", "<a></b>", "</a>", "<a><b></a></b>"] {
            assert!(walk(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn attributes_stop_at_the_first_that_is_broken() {
        let got: Vec<_> = attributes(" a=\"1\" b=2 c=\"3\"").collect();
        assert_eq!(got, [("a", "1")]);
        assert_eq!(attributes(" just words").count(), 0);
    }
}
