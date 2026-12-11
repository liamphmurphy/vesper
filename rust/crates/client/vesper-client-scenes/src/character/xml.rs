//! A small, strict, namespace-aware XML 1.0 reader standing in for Foundation's `XMLParser`
//! (libxml2) with `shouldProcessNamespaces`: it reports elements by namespace URI and local
//! name, decodes the five predefined entities and character references, and fails on anything
//! not well-formed, including namespace errors, DTDs and undeclared entities. There is no DTD
//! support at all, so nothing can expand or fetch an entity.

use std::sync::LazyLock;

use regex::Regex;

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";
/// libxml2's default nesting limit without `XML_PARSE_HUGE`.
const MAX_DEPTH: usize = 256;

/// An attribute as `XMLParser` reported it: keyed by its qualified name, with the namespace its
/// prefix resolved to. Namespace declarations aren't attributes.
pub(super) struct Attr {
    pub qname: String,
    pub prefixed: bool,
    pub ns: Option<String>,
    pub local: String,
    pub value: String,
}

pub(super) trait Sink {
    /// An element starts. Return false to abort the parse.
    fn start(&mut self, ns: Option<&str>, local: &str, attrs: Vec<Attr>) -> bool;
    /// Character data (text, references, CDATA) inside an element.
    fn text(&mut self, text: &str);
    fn end(&mut self);
}

/// Parses `input`, reporting to `sink`. False when it isn't well-formed or the sink aborted.
pub(super) fn parse(input: &str, sink: &mut impl Sink) -> bool {
    // XML end-of-line handling, before anything else (character references survive it).
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut p = Parser {
        s: &normalized,
        i: 0,
        scopes: Vec::new(),
        open: Vec::new(),
    };
    p.document(sink).is_ok()
}

struct Stop;

type Res<T> = Result<T, Stop>;

struct Parser<'a> {
    s: &'a str,
    i: usize,
    /// Namespace bindings each open element declared: (prefix, "" for the default; URI, None
    /// to undeclare the default).
    scopes: Vec<Vec<(String, Option<String>)>>,
    open: Vec<String>,
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r') || (c >= ' ' && c != '\u{FFFE}' && c != '\u{FFFF}')
}

fn check_chars(s: &str) -> Res<()> {
    if s.chars().all(is_xml_char) {
        Ok(())
    } else {
        Err(Stop)
    }
}

fn is_name_start(c: char) -> bool {
    matches!(c,
        ':' | 'A'..='Z' | '_' | 'a'..='z'
        | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
        | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}'
        | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
        | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
}

fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || matches!(c, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

/// `prefix:local` or `local`, both NCNames; anything else is a namespace error.
fn split_qname(name: &str) -> Res<(Option<&str>, &str)> {
    match name.split_once(':') {
        None => Ok((None, name)),
        Some((prefix, local)) => {
            let local_ok = local
                .chars()
                .next()
                .is_some_and(|c| c != ':' && is_name_start(c))
                && !local.contains(':');
            if prefix.is_empty() || !local_ok {
                return Err(Stop);
            }
            Ok((Some(prefix), local))
        }
    }
}

static XML_DECL: LazyLock<Regex> = LazyLock::new(|| {
    let q = |v: &str| format!(r#"(?:"{v}"|'{v}')"#);
    Regex::new(&format!(
        r"^[ \t\n]+version[ \t\n]*=[ \t\n]*{}(?:[ \t\n]+encoding[ \t\n]*=[ \t\n]*{})?(?:[ \t\n]+standalone[ \t\n]*=[ \t\n]*{})?[ \t\n]*$",
        q(r"1\.[0-9]+"),
        q(r"[A-Za-z][A-Za-z0-9._\-]*"),
        q("(?:yes|no)"),
    ))
    .expect("valid pattern")
});

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn at(&self, lit: &str) -> bool {
        self.rest().starts_with(lit)
    }

    fn eat(&mut self, lit: &str) -> bool {
        if self.at(lit) {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, lit: &str) -> Res<()> {
        if self.eat(lit) { Ok(()) } else { Err(Stop) }
    }

    fn skip_ws(&mut self) -> bool {
        let start = self.i;
        while let Some(c) = self.peek().filter(|c| is_ws(*c)) {
            self.i += c.len_utf8();
        }
        self.i > start
    }

    /// Everything up to `end`, consuming `end` too.
    fn until(&mut self, end: &str) -> Res<&'a str> {
        let rest = self.rest();
        let n = rest.find(end).ok_or(Stop)?;
        self.i += n + end.len();
        Ok(&rest[..n])
    }

    fn name(&mut self) -> Res<&'a str> {
        let rest = self.rest();
        let mut chars = rest.char_indices();
        match chars.next() {
            Some((_, c)) if is_name_start(c) => {}
            _ => return Err(Stop),
        }
        let end = chars
            .find(|(_, c)| !is_name_char(*c))
            .map_or(rest.len(), |(i, _)| i);
        self.i += end;
        Ok(&rest[..end])
    }

    fn document(&mut self, sink: &mut impl Sink) -> Res<()> {
        self.eat("\u{FEFF}");
        if self.at("<?xml") && self.rest()[5..].starts_with(is_ws) {
            self.i += 5;
            let decl = self.until("?>")?;
            if !XML_DECL.is_match(decl) {
                return Err(Stop);
            }
        }
        self.misc()?;
        if !self.at("<") || self.at("<!") || self.at("<?") {
            return Err(Stop);
        }
        self.element_tree(sink)?;
        self.misc()?;
        if self.i == self.s.len() {
            Ok(())
        } else {
            Err(Stop)
        }
    }

    /// Comments, processing instructions and whitespace outside the root.
    fn misc(&mut self) -> Res<()> {
        loop {
            self.skip_ws();
            if self.eat("<!--") {
                self.comment()?;
            } else if self.eat("<?") {
                self.pi()?;
            } else {
                return Ok(());
            }
        }
    }

    fn comment(&mut self) -> Res<()> {
        let body = self.until("--")?;
        check_chars(body)?;
        self.expect(">")
    }

    fn pi(&mut self) -> Res<()> {
        let target = self.name()?;
        if target.eq_ignore_ascii_case("xml") || target.contains(':') {
            return Err(Stop);
        }
        if self.eat("?>") {
            return Ok(());
        }
        if !self.skip_ws() {
            return Err(Stop);
        }
        check_chars(self.until("?>")?)
    }

    fn element_tree(&mut self, sink: &mut impl Sink) -> Res<()> {
        self.start_tag(sink)?;
        let mut text = String::new();
        while !self.open.is_empty() {
            if (self.at("<") || self.i == self.s.len()) && !text.is_empty() {
                sink.text(&text);
                text.clear();
            }
            if self.i == self.s.len() {
                return Err(Stop);
            }
            if self.eat("</") {
                self.end_tag(sink)?;
            } else if self.eat("<!--") {
                self.comment()?;
            } else if self.eat("<![CDATA[") {
                let data = self.until("]]>")?;
                check_chars(data)?;
                if !data.is_empty() {
                    sink.text(data);
                }
            } else if self.eat("<?") {
                self.pi()?;
            } else if self.at("<!") {
                return Err(Stop);
            } else if self.at("<") {
                self.start_tag(sink)?;
            } else if self.eat("&") {
                self.reference(&mut text)?;
            } else {
                let rest = self.rest();
                let n = rest.find(['<', '&']).unwrap_or(rest.len());
                let chunk = &rest[..n];
                if chunk.contains("]]>") {
                    return Err(Stop);
                }
                check_chars(chunk)?;
                text.push_str(chunk);
                self.i += n;
            }
        }
        Ok(())
    }

    fn lookup(&self, prefix: &str) -> Option<Option<&str>> {
        if prefix == "xml" {
            return Some(Some(XML_NAMESPACE));
        }
        self.scopes.iter().rev().find_map(|scope| {
            scope
                .iter()
                .rev()
                .find(|(p, _)| p == prefix)
                .map(|(_, uri)| uri.as_deref())
        })
    }

    fn start_tag(&mut self, sink: &mut impl Sink) -> Res<()> {
        self.expect("<")?;
        if self.open.len() > MAX_DEPTH {
            return Err(Stop);
        }
        let qname = self.name()?;
        let (prefix, local) = split_qname(qname)?;

        let mut raw: Vec<(&'a str, String)> = Vec::new();
        let empty = loop {
            let had_ws = self.skip_ws();
            if self.eat("/>") {
                break true;
            }
            if self.eat(">") {
                break false;
            }
            if !had_ws {
                return Err(Stop);
            }
            let name = self.name()?;
            self.skip_ws();
            self.expect("=")?;
            self.skip_ws();
            let value = self.attr_value()?;
            if raw.iter().any(|(n, _)| *n == name) {
                return Err(Stop);
            }
            raw.push((name, value));
        };

        // Namespace declarations first: they apply to this element and its attributes.
        let mut scope: Vec<(String, Option<String>)> = Vec::new();
        let mut attrs: Vec<(&'a str, Option<&'a str>, &'a str, String)> = Vec::new();
        for (name, value) in raw {
            if name == "xmlns" {
                if value == XML_NAMESPACE || value == XMLNS_NAMESPACE {
                    return Err(Stop);
                }
                scope.push((String::new(), (!value.is_empty()).then_some(value)));
                continue;
            }
            let (p, l) = split_qname(name)?;
            if p == Some("xmlns") {
                let bad = l == "xmlns"
                    || (l == "xml") != (value == XML_NAMESPACE)
                    || value == XMLNS_NAMESPACE
                    || value.is_empty();
                if bad {
                    return Err(Stop);
                }
                if l != "xml" {
                    scope.push((l.to_owned(), Some(value)));
                }
                continue;
            }
            attrs.push((name, p, l, value));
        }
        self.scopes.push(scope);

        let ns = match prefix {
            Some(p) => Some(self.lookup(p).flatten().ok_or(Stop)?.to_owned()),
            None => self.lookup("").flatten().map(str::to_owned),
        };
        let mut out: Vec<Attr> = Vec::with_capacity(attrs.len());
        for (name, p, l, value) in attrs {
            let attr_ns = match p {
                Some(p) => Some(self.lookup(p).flatten().ok_or(Stop)?.to_owned()),
                None => None,
            };
            if attr_ns.is_some()
                && out
                    .iter()
                    .any(|a| a.prefixed && a.ns == attr_ns && a.local == l)
            {
                return Err(Stop);
            }
            out.push(Attr {
                qname: name.to_owned(),
                prefixed: p.is_some(),
                ns: attr_ns,
                local: l.to_owned(),
                value,
            });
        }

        if !sink.start(ns.as_deref(), local, out) {
            return Err(Stop);
        }
        if empty {
            sink.end();
            self.scopes.pop();
        } else {
            self.open.push(qname.to_owned());
        }
        Ok(())
    }

    fn end_tag(&mut self, sink: &mut impl Sink) -> Res<()> {
        let name = self.name()?;
        self.skip_ws();
        self.expect(">")?;
        if self.open.last().map(String::as_str) != Some(name) {
            return Err(Stop);
        }
        self.open.pop();
        sink.end();
        self.scopes.pop();
        Ok(())
    }

    fn attr_value(&mut self) -> Res<String> {
        let quote = match self.peek() {
            Some(q @ ('"' | '\'')) => q,
            _ => return Err(Stop),
        };
        self.i += 1;
        let mut out = String::new();
        loop {
            let c = self.peek().ok_or(Stop)?;
            self.i += c.len_utf8();
            match c {
                c if c == quote => return Ok(out),
                '<' => return Err(Stop),
                '&' => self.reference(&mut out)?,
                // Attribute-value normalization (every attribute is CDATA without a DTD).
                '\t' | '\n' | '\r' => out.push(' '),
                c if is_xml_char(c) => out.push(c),
                _ => return Err(Stop),
            }
        }
    }

    /// A reference after its `&`: a character reference or one of the five predefined entities.
    fn reference(&mut self, out: &mut String) -> Res<()> {
        if self.eat("#") {
            let hex = self.eat("x");
            let rest = self.rest();
            let n = rest.find(';').ok_or(Stop)?;
            let digits = &rest[..n];
            let valid = !digits.is_empty()
                && digits.bytes().all(|b| {
                    if hex {
                        b.is_ascii_hexdigit()
                    } else {
                        b.is_ascii_digit()
                    }
                });
            if !valid {
                return Err(Stop);
            }
            let code = u32::from_str_radix(digits, if hex { 16 } else { 10 }).map_err(|_| Stop)?;
            let c = char::from_u32(code)
                .filter(|c| is_xml_char(*c))
                .ok_or(Stop)?;
            out.push(c);
            self.i += n + 1;
            return Ok(());
        }
        let name = self.name()?;
        self.expect(";")?;
        out.push(match name {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "apos" => '\'',
            "quot" => '"',
            _ => return Err(Stop),
        });
        Ok(())
    }
}
