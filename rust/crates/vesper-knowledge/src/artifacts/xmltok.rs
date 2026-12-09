//! A small XML tokenizer that behaves like the parts of Go's `encoding/xml`
//! `Decoder` that the mockup validators rely on (`Token`, `RawToken`,
//! `InputOffset`, `Strict`, `Entity = nil`).
//!
//! It is not a general XML parser: there is no DTD support (a directive is one
//! opaque token, which every caller rejects), no charset conversion, and
//! syntax-error messages are worded here rather than copied from Go.

use std::collections::HashMap;

const XML_URL: &str = "http://www.w3.org/XML/1998/namespace";

/// A possibly prefixed name. `space` is the prefix as written for raw tokens
/// and the namespace URI (when the prefix is bound) for translated ones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Name {
    pub space: String,
    pub local: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attr {
    pub name: Name,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Token {
    Start { name: Name, attrs: Vec<Attr> },
    End { name: Name },
    CharData(String),
    Comment,
    ProcInst { target: String },
    Directive,
}

/// A syntax error, worded like Go's `XML syntax error on line N: msg`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct XmlError(pub String);

impl std::fmt::Display for XmlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub(crate) struct Decoder<'a> {
    src: &'a str,
    pos: usize,
    /// Go's `Decoder.Strict`.
    strict: bool,
    /// `Token` (true) translates namespaces and checks that elements nest;
    /// `RawToken` (false) does neither.
    cooked: bool,
    pending_end: Option<Name>,
    stack: Vec<Name>,
    ns: HashMap<String, String>,
    ns_undo: Vec<Vec<(String, Option<String>)>>,
}

impl<'a> Decoder<'a> {
    /// A decoder that behaves like `Token()` on a `Strict` decoder.
    pub fn strict(src: &'a str) -> Self {
        Self::new(src, true, true)
    }

    /// A decoder that behaves like `RawToken()` on a `Strict` decoder.
    pub fn raw(src: &'a str) -> Self {
        Self::new(src, true, false)
    }

    /// A decoder that behaves like `Token()` with `Strict = false`.
    pub fn lenient(src: &'a str) -> Self {
        Self::new(src, false, true)
    }

    fn new(src: &'a str, strict: bool, cooked: bool) -> Self {
        Self {
            src,
            pos: 0,
            strict,
            cooked,
            pending_end: None,
            stack: Vec::new(),
            ns: HashMap::new(),
            ns_undo: Vec::new(),
        }
    }

    /// Go's `InputOffset`: bytes consumed so far.
    pub fn offset(&self) -> usize {
        self.pos
    }

    fn err<T>(&self, msg: &str) -> Result<T, XmlError> {
        let line = 1 + self.src.as_bytes()[..self.pos.min(self.src.len())]
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        Err(XmlError(format!("XML syntax error on line {line}: {msg}")))
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    /// The next token, or `None` at a clean end of input.
    pub fn token(&mut self) -> Result<Option<Token>, XmlError> {
        let tok = match self.pending_end.take() {
            Some(name) => Some(Token::End { name }),
            None => self.raw_token()?,
        };
        let Some(tok) = tok else {
            if self.cooked && self.strict && !self.stack.is_empty() {
                return self.err("unexpected EOF");
            }
            return Ok(None);
        };
        if !self.cooked {
            return Ok(Some(tok));
        }
        Ok(Some(match tok {
            Token::Start { name, mut attrs } => {
                let mut undo = Vec::new();
                for a in &attrs {
                    if a.name.space.is_empty() && a.name.local == "xmlns" {
                        undo.push((
                            String::new(),
                            self.ns.insert(String::new(), a.value.clone()),
                        ));
                    } else if a.name.space == "xmlns" {
                        undo.push((
                            a.name.local.clone(),
                            self.ns.insert(a.name.local.clone(), a.value.clone()),
                        ));
                    }
                }
                self.ns_undo.push(undo);
                self.stack.push(name.clone());
                let name = self.translate(name, true);
                for a in &mut attrs {
                    a.name = self.translate(std::mem::take(&mut a.name), false);
                }
                Token::Start { name, attrs }
            }
            Token::End { name } => {
                if self.strict {
                    match self.stack.pop() {
                        None => {
                            return self.err(&format!("unexpected end element </{}>", name.local));
                        }
                        Some(open) if open != name => {
                            return self.err(&format!(
                                "element <{}> closed by </{}>",
                                open.local, name.local
                            ));
                        }
                        Some(_) => {}
                    }
                } else {
                    self.stack.pop();
                }
                let name = self.translate(name, true);
                if let Some(undo) = self.ns_undo.pop() {
                    for (k, old) in undo.into_iter().rev() {
                        match old {
                            Some(v) => self.ns.insert(k, v),
                            None => self.ns.remove(&k),
                        };
                    }
                }
                Token::End { name }
            }
            other => other,
        }))
    }

    fn translate(&self, mut n: Name, is_element: bool) -> Name {
        if n.space == "xmlns" || (n.space.is_empty() && !is_element) {
            return n;
        }
        if n.space == "xml" {
            n.space = XML_URL.to_owned();
        } else if n.space.is_empty() && n.local == "xmlns" {
            return n;
        } else if let Some(v) = self.ns.get(&n.space) {
            n.space = v.clone();
        }
        n
    }

    fn raw_token(&mut self) -> Result<Option<Token>, XmlError> {
        let rest = self.rest();
        if rest.is_empty() {
            return Ok(None);
        }
        if !rest.starts_with('<') {
            let end = rest.find('<').unwrap_or(rest.len());
            let text = self.decode_text(&rest[..end], false)?;
            self.pos += end;
            return Ok(Some(Token::CharData(text)));
        }
        if rest.starts_with("</") {
            self.pos += 2;
            let Some(name) = self.name() else {
                return self.err("expected element name after </");
            };
            self.skip_space();
            if !self.rest().starts_with('>') {
                return self.err(&format!(
                    "invalid characters between </{} and >",
                    name.local
                ));
            }
            self.pos += 1;
            return Ok(Some(Token::End { name }));
        }
        if rest.starts_with("<?") {
            return self.proc_inst().map(Some);
        }
        if let Some(inner) = rest.strip_prefix("<!--") {
            let Some(end) = inner.find("-->") else {
                self.pos = self.src.len();
                return self.err("unexpected EOF");
            };
            self.pos += 4 + end + 3;
            return Ok(Some(Token::Comment));
        }
        if let Some(inner) = rest.strip_prefix("<![CDATA[") {
            let Some(end) = inner.find("]]>") else {
                self.pos = self.src.len();
                return self.err("unexpected EOF in CDATA section");
            };
            let text = self.decode_text(&inner[..end], true)?;
            self.pos += 9 + end + 3;
            return Ok(Some(Token::CharData(text)));
        }
        if rest.starts_with("<!") {
            return self.directive().map(Some);
        }
        self.start_element().map(Some)
    }

    fn skip_space(&mut self) {
        let n = self
            .rest()
            .find(|c: char| !matches!(c, ' ' | '\t' | '\r' | '\n'))
            .unwrap_or(self.rest().len());
        self.pos += n;
    }

    /// Reads a (possibly prefixed) name at the cursor.
    fn name(&mut self) -> Option<Name> {
        let rest = self.rest();
        let mut end = 0;
        for (i, c) in rest.char_indices() {
            let ok = if i == 0 {
                c.is_alphabetic() || c == '_' || c == ':'
            } else {
                c.is_alphanumeric()
                    || matches!(c, '_' | ':' | '.' | '-' | '·')
                    || (!c.is_ascii() && !c.is_whitespace())
            };
            if !ok {
                break;
            }
            end = i + c.len_utf8();
        }
        if end == 0 {
            return None;
        }
        let s = &rest[..end];
        if s.matches(':').count() > 1 {
            return None;
        }
        self.pos += end;
        Some(match s.split_once(':') {
            Some((space, local)) if !space.is_empty() && !local.is_empty() => Name {
                space: space.to_owned(),
                local: local.to_owned(),
            },
            _ => Name {
                space: String::new(),
                local: s.to_owned(),
            },
        })
    }

    fn start_element(&mut self) -> Result<Token, XmlError> {
        self.pos += 1; // <
        let Some(name) = self.name() else {
            return self.err("expected element name after <");
        };
        let mut attrs: Vec<Attr> = Vec::new();
        loop {
            self.skip_space();
            let rest = self.rest();
            if rest.is_empty() {
                return self.err("unexpected EOF");
            }
            if rest.starts_with('>') {
                self.pos += 1;
                break;
            }
            if rest.starts_with("/>") {
                self.pos += 2;
                self.pending_end = Some(name.clone());
                break;
            }
            if rest.starts_with('/') {
                return self.err("expected /> in element");
            }
            let Some(attr_name) = self.name() else {
                return self.err("expected attribute name in element");
            };
            self.skip_space();
            if !self.rest().starts_with('=') {
                if self.strict {
                    return self.err("attribute name without = in element");
                }
                attrs.push(Attr {
                    name: attr_name.clone(),
                    value: attr_name.local,
                });
                continue;
            }
            self.pos += 1;
            self.skip_space();
            let value = self.attr_value()?;
            attrs.push(Attr {
                name: attr_name,
                value,
            });
        }
        Ok(Token::Start { name, attrs })
    }

    fn attr_value(&mut self) -> Result<String, XmlError> {
        let rest = self.rest();
        let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            if self.strict {
                return self.err("unquoted or missing attribute value in element");
            }
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '>')
                .unwrap_or(rest.len());
            let v = self.decode_text(&rest[..end], false)?;
            self.pos += end;
            return Ok(v);
        };
        let body = &rest[1..];
        let Some(end) = body.find(q) else {
            self.pos = self.src.len();
            return self.err("unexpected EOF");
        };
        let raw = &body[..end];
        if raw.contains('<') {
            return self.err("unescaped < inside quoted string");
        }
        let v = self.decode_text(raw, false)?;
        self.pos += 1 + end + 1;
        Ok(v)
    }

    fn proc_inst(&mut self) -> Result<Token, XmlError> {
        self.pos += 2;
        let Some(target) = self.name() else {
            return self.err("expected target name after <?");
        };
        let rest = self.rest();
        let Some(end) = rest.find("?>") else {
            self.pos = self.src.len();
            return self.err("unexpected EOF");
        };
        let content = &rest[..end];
        let target = if target.space.is_empty() {
            target.local
        } else {
            format!("{}:{}", target.space, target.local)
        };
        if target == "xml" {
            if let Some(ver) = proc_inst_param("version", content)
                && ver != "1.0"
            {
                return self.err(&format!(
                    "unsupported version: {ver}; only version 1.0 is supported"
                ));
            }
            if let Some(enc) = proc_inst_param("encoding", content)
                && !enc.is_empty()
                && !enc.eq_ignore_ascii_case("utf-8")
            {
                return self.err(&format!(
                    "encoding \"{enc}\" declared but no charset reader is configured"
                ));
            }
        }
        self.pos += end + 2;
        Ok(Token::ProcInst { target })
    }

    fn directive(&mut self) -> Result<Token, XmlError> {
        let bytes = self.rest().as_bytes();
        let mut depth = 0usize;
        let mut quote = 0u8;
        let mut i = 2;
        while i < bytes.len() {
            let b = bytes[i];
            if quote != 0 {
                if b == quote {
                    quote = 0;
                }
            } else if b == b'"' || b == b'\'' {
                quote = b;
            } else if b == b'<' {
                depth += 1;
            } else if b == b'>' {
                if depth == 0 {
                    self.pos += i + 1;
                    return Ok(Token::Directive);
                }
                depth -= 1;
            }
            i += 1;
        }
        self.pos = self.src.len();
        self.err("unexpected EOF")
    }

    /// Decodes character data: validates characters, normalizes line breaks
    /// and expands the five predefined entities and numeric references.
    fn decode_text(&self, raw: &str, cdata: bool) -> Result<String, XmlError> {
        let mut out = String::with_capacity(raw.len());
        let mut chars = raw.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if !is_xml_char(c) {
                return self.err(&format!("illegal character code U+{:04X}", c as u32));
            }
            match c {
                '\r' => {
                    if matches!(chars.peek(), Some((_, '\n'))) {
                        chars.next();
                    }
                    out.push('\n');
                }
                ']' if !cdata && raw[i..].starts_with("]]>") => {
                    return self.err("unescaped ]]> not in CDATA section");
                }
                '&' if !cdata => {
                    let after = &raw[i + 1..];
                    let Some(semi) = after.find(';') else {
                        if self.strict {
                            return self.err("invalid character entity & (no semicolon)");
                        }
                        out.push('&');
                        continue;
                    };
                    let ent = &after[..semi];
                    let decoded = if let Some(num) = ent.strip_prefix('#') {
                        let n = match num.strip_prefix('x') {
                            Some(h) => u32::from_str_radix(h, 16).ok(),
                            None => num.parse::<u32>().ok(),
                        };
                        n.and_then(char::from_u32).filter(|c| is_xml_char(*c))
                    } else {
                        match ent {
                            "lt" => Some('<'),
                            "gt" => Some('>'),
                            "amp" => Some('&'),
                            "apos" => Some('\''),
                            "quot" => Some('"'),
                            _ => None,
                        }
                    };
                    match decoded {
                        Some(d) => {
                            out.push(d);
                            for _ in 0..ent.chars().count() + 1 {
                                chars.next();
                            }
                        }
                        None if self.strict => {
                            return self.err(&format!("invalid character entity &{ent};"));
                        }
                        None => out.push('&'),
                    }
                }
                c => out.push(c),
            }
        }
        Ok(out)
    }
}

fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r')
        || ('\u{20}'..='\u{D7FF}').contains(&c)
        || ('\u{E000}'..='\u{FFFD}').contains(&c)
        || c as u32 >= 0x10000
}

/// Go's `procInst`: the quoted value of `param="…"` in a processing
/// instruction's content.
fn proc_inst_param<'s>(param: &str, s: &'s str) -> Option<&'s str> {
    let mut search = s;
    loop {
        let idx = search.find(param)?;
        let rest = &search[idx + param.len()..];
        let trimmed = rest.trim_start();
        if let Some(after_eq) = trimmed.strip_prefix('=') {
            let after_eq = after_eq.trim_start();
            let q = after_eq
                .chars()
                .next()
                .filter(|c| *c == '"' || *c == '\'')?;
            let body = &after_eq[1..];
            let end = body.find(q)?;
            return Some(&body[..end]);
        }
        search = rest;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(src: &str, mut d: Decoder<'_>) -> Result<Vec<Token>, XmlError> {
        let _ = src;
        let mut out = Vec::new();
        while let Some(t) = d.token()? {
            out.push(t);
        }
        Ok(out)
    }

    fn name(local: &str) -> Name {
        Name {
            space: String::new(),
            local: local.into(),
        }
    }

    #[test]
    fn translates_namespaces_and_entities() {
        let src = r#"<a xmlns="urn:d" xmlns:p="urn:p" p:x="1&amp;2&#65;&#x42;" y='q"'>t&lt;<p:b/><![CDATA[<c>]]></a>"#;
        let got = tokens(src, Decoder::strict(src)).expect("tokens");
        let Token::Start { name: n, attrs } = &got[0] else {
            panic!("{got:?}")
        };
        assert_eq!((n.space.as_str(), n.local.as_str()), ("urn:d", "a"));
        let vals: Vec<(&str, &str, &str)> = attrs
            .iter()
            .map(|a| {
                (
                    a.name.space.as_str(),
                    a.name.local.as_str(),
                    a.value.as_str(),
                )
            })
            .collect();
        assert_eq!(
            vals,
            vec![
                ("", "xmlns", "urn:d"),
                ("xmlns", "p", "urn:p"),
                ("urn:p", "x", "1&2AB"),
                ("", "y", "q\""),
            ]
        );
        assert_eq!(got[1], Token::CharData("t<".into()));
        assert!(matches!(&got[2], Token::Start { name: n, .. } if n.space == "urn:p"));
        assert!(matches!(&got[3], Token::End { name: n } if n.space == "urn:p" && n.local == "b"));
        assert_eq!(got[4], Token::CharData("<c>".into()));
    }

    #[test]
    fn offsets_follow_tokens() {
        let src = "<a x='1'>hi<b/></a>";
        let mut d = Decoder::strict(src);
        let mut spans = Vec::new();
        loop {
            let before = d.offset();
            let Some(_) = d.token().expect("token") else {
                break;
            };
            spans.push((before, d.offset()));
        }
        assert_eq!(spans, vec![(0, 9), (9, 11), (11, 15), (15, 15), (15, 19)]);
    }

    #[test]
    fn strict_rejects_malformed_documents() {
        for src in [
            "<a>",
            "<a></b>",
            "</a>",
            "<a b=c/>",
            "<a b/>",
            "<a b='<'/>",
            "<a>&nope;</a>",
            "<a>&amp</a>",
            "<a>]]></a>",
            "<a:b:c/>",
            "<a>\u{1}</a>",
            "<?xml version=\"2.0\"?><a/>",
            "<?xml version=\"1.0\" encoding=\"latin1\"?><a/>",
            "<a b='1' c></a>",
            "<!-- open",
        ] {
            assert!(tokens(src, Decoder::strict(src)).is_err(), "{src:?}");
        }
        // Raw tokens don't verify nesting, and the lenient decoder tolerates
        // bare ampersands and unquoted values.
        let src = "<a></b>";
        assert_eq!(tokens(src, Decoder::raw(src)).expect("raw").len(), 2);
        let src = "<a b=c>x & y</a>";
        let got = tokens(src, Decoder::lenient(src)).expect("lenient");
        assert!(matches!(&got[0], Token::Start { attrs, .. } if attrs[0].value == "c"));
        assert_eq!(got[1], Token::CharData("x & y".into()));
        let _ = name("unused");
    }

    #[test]
    fn directives_and_processing_instructions() {
        let src = r#"<!DOCTYPE svg [<!ENTITY x "y>">]><?xml version="1.0" encoding="UTF-8"?><a/>"#;
        let got = tokens(src, Decoder::strict(src)).expect("tokens");
        assert_eq!(got[0], Token::Directive);
        assert_eq!(
            got[1],
            Token::ProcInst {
                target: "xml".into()
            }
        );
    }
}
