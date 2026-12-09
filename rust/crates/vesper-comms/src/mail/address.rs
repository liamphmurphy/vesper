//! Minimal port of Go's `net/mail` address parsing and formatting plus
//! RFC 2047 header-word decoding, shared by the IMAP, MIME and SMTP code.
//!
//! Supported grammar: `addr-spec`, `<addr-spec>`, `phrase <addr-spec>` where
//! the phrase is atoms, quoted strings or RFC 2047 encoded words, `(comments)`,
//! and comma-separated lists of these. Groups and obsolete routing are
//! rejected, matching how the Go callers treat parse errors.

use mail_parser::MessageParser;

/// A parsed mailbox (Go `net/mail.Address`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Address {
    pub name: String,
    pub address: String,
}

impl Address {
    /// Go `Address.String()`: `<addr>` or `Name <addr>`, quoting or
    /// RFC 2047-encoding the display name as needed.
    pub fn to_header_string(&self) -> String {
        let (local, domain) = match self.address.rfind('@') {
            Some(at) => (&self.address[..at], &self.address[at + 1..]),
            None => (self.address.as_str(), ""),
        };
        let local_fmt = if is_dot_atom(local) {
            local.to_string()
        } else {
            quote(local)
        };
        let addr = if domain.is_empty() && !self.address.contains('@') {
            format!("<{local_fmt}>")
        } else {
            format!("<{local_fmt}@{domain}>")
        };
        if self.name.is_empty() {
            return addr;
        }
        if self.name.chars().all(|c| c.is_ascii() && !c.is_control()) {
            if is_phrase_atoms(&self.name) {
                return format!("{} {addr}", self.name);
            }
            return format!("{} {addr}", quote(&self.name));
        }
        format!("{} {addr}", q_encode_word(&self.name))
    }
}

fn is_atext(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c)
}

fn is_dot_atom(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && !s.ends_with('.')
        && !s.contains("..")
        && s.chars().all(|c| is_atext(c) || c == '.')
}

fn is_phrase_atoms(s: &str) -> bool {
    !s.is_empty()
        && s.split(' ')
            .all(|w| !w.is_empty() && w.chars().all(is_atext))
}

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// RFC 2047 "Q" encoding of a UTF-8 string as one or more encoded words
/// (Go `mime.QEncoding.Encode("utf-8", s)`); ASCII-only input is returned
/// unchanged.
pub fn q_encode_word(s: &str) -> String {
    if s.is_ascii() {
        return s.to_string();
    }
    // Words are limited to 75 chars; split on char boundaries conservatively.
    const MAX_ENCODED: usize = 40;
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    let mut buf = [0u8; 4];
    for c in s.chars() {
        let mut enc = String::new();
        for &b in c.encode_utf8(&mut buf).as_bytes() {
            if b.is_ascii_alphanumeric() {
                enc.push(b as char);
            } else if b == b' ' {
                enc.push('_');
            } else {
                enc.push_str(&format!("={b:02X}"));
            }
        }
        if cur_len + enc.len() > MAX_ENCODED && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
            cur_len = 0;
        }
        cur_len += enc.len();
        cur.push_str(&enc);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
        .into_iter()
        .map(|w| format!("=?utf-8?q?{w}?="))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Decodes RFC 2047 encoded words (any charset) in an unstructured header
/// value (Go `mime.WordDecoder.DecodeHeader`). Returns the input on failure.
pub fn decode_header_words(raw: &str) -> String {
    if !raw.contains("=?") {
        return raw.to_string();
    }
    let synthetic = format!("Subject: {}\r\n\r\n", raw.replace(['\r', '\n'], " "));
    MessageParser::default()
        .parse(synthetic.as_bytes())
        .and_then(|m| m.subject().map(str::to_string))
        .unwrap_or_else(|| raw.to_string())
}

struct Parser<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.s[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn skip_space(&mut self) {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.bump();
                }
                Some('(') => {
                    let _ = self.skip_comment();
                }
                _ => break,
            }
        }
    }

    fn skip_comment(&mut self) -> Result<(), String> {
        let mut depth = 0usize;
        while let Some(c) = self.bump() {
            match c {
                '\\' => {
                    self.bump();
                }
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        Err("mail: unclosed comment".to_string())
    }

    fn quoted(&mut self) -> Result<String, String> {
        self.bump(); // opening quote
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Err("mail: unclosed quoted-string".to_string()),
                Some('"') => return Ok(out),
                Some('\\') => match self.bump() {
                    Some(c) => out.push(c),
                    None => return Err("mail: unclosed quoted-string".to_string()),
                },
                Some(c) => out.push(c),
            }
        }
    }

    fn dot_atom(&mut self) -> String {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if is_atext(c) || c == '.' || (!c.is_ascii() && !c.is_whitespace()) {
                self.bump();
            } else {
                break;
            }
        }
        self.s[start..self.pos].to_string()
    }

    fn addr_spec(&mut self) -> Result<String, String> {
        self.skip_space();
        let local = if self.peek() == Some('"') {
            self.quoted()?
        } else {
            let l = self.dot_atom();
            if l.is_empty() || l.starts_with('.') || l.ends_with('.') || l.contains("..") {
                return Err("mail: invalid string".to_string());
            }
            l
        };
        self.skip_space();
        if self.bump() != Some('@') {
            return Err("mail: missing '@' or angle-addr".to_string());
        }
        self.skip_space();
        let domain = if self.peek() == Some('[') {
            let start = self.pos;
            while let Some(c) = self.bump() {
                if c == ']' {
                    break;
                }
            }
            self.s[start..self.pos].to_string()
        } else {
            let d = self.dot_atom();
            if d.is_empty() || d.starts_with('.') || d.ends_with('.') || d.contains("..") {
                return Err("mail: no angle-addr".to_string());
            }
            d
        };
        Ok(format!("{local}@{domain}"))
    }

    fn mailbox(&mut self) -> Result<Address, String> {
        self.skip_space();
        match self.peek() {
            None => return Err("mail: no address".to_string()),
            Some('<') => {
                self.bump();
                let address = self.addr_spec()?;
                self.skip_space();
                if self.bump() != Some('>') {
                    return Err("mail: unclosed angle-addr".to_string());
                }
                return Ok(Address {
                    name: String::new(),
                    address,
                });
            }
            _ => {}
        }
        // Try a bare addr-spec first.
        let save = self.pos;
        if let Ok(address) = self.addr_spec() {
            self.skip_space();
            if matches!(self.peek(), None | Some(',')) {
                return Ok(Address {
                    name: String::new(),
                    address,
                });
            }
        }
        self.pos = save;
        // phrase <addr-spec>
        let mut words: Vec<String> = Vec::new();
        loop {
            self.skip_space();
            match self.peek() {
                Some('"') => words.push(self.quoted()?),
                Some('<') | None => break,
                Some(c) if is_atext(c) || !c.is_ascii() || c == '.' => {
                    let a = self.dot_atom();
                    if a.is_empty() {
                        return Err("mail: invalid string".to_string());
                    }
                    words.push(a);
                }
                Some(_) => return Err("mail: no angle-addr".to_string()),
            }
        }
        if self.bump() != Some('<') {
            return Err("mail: no angle-addr".to_string());
        }
        let address = self.addr_spec()?;
        self.skip_space();
        if self.bump() != Some('>') {
            return Err("mail: unclosed angle-addr".to_string());
        }
        let name = decode_header_words(&words.join(" "));
        Ok(Address { name, address })
    }
}

/// Parses a single mailbox (Go `net/mail.ParseAddress`).
pub fn parse_address(s: &str) -> Result<Address, String> {
    let mut p = Parser { s, pos: 0 };
    let a = p.mailbox()?;
    p.skip_space();
    if p.pos != s.len() {
        return Err("mail: expected single address".to_string());
    }
    Ok(a)
}

/// Parses a comma-separated address list (Go `net/mail.ParseAddressList`).
pub fn parse_address_list(s: &str) -> Result<Vec<Address>, String> {
    let mut p = Parser { s, pos: 0 };
    let mut out = Vec::new();
    loop {
        p.skip_space();
        if p.peek() == Some(',') {
            p.bump();
            continue;
        }
        if p.peek().is_none() {
            break;
        }
        out.push(p.mailbox()?);
        p.skip_space();
        match p.peek() {
            None => break,
            Some(',') => {
                p.bump();
            }
            Some(_) => return Err("mail: expected comma".to_string()),
        }
    }
    if out.is_empty() {
        return Err("mail: no address".to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_forms() {
        let a = parse_address("Alice <alice@example.com>").unwrap();
        assert_eq!(a.name, "Alice");
        assert_eq!(a.address, "alice@example.com");
        let a = parse_address("bob@example.com").unwrap();
        assert_eq!(
            (a.name.as_str(), a.address.as_str()),
            ("", "bob@example.com")
        );
        let a = parse_address("\"Doe, Jane\" <jane@x.org>").unwrap();
        assert_eq!(a.name, "Doe, Jane");
        let l = parse_address_list("a@x.com, B <b@y.com> (comment) ,c@z.com").unwrap();
        assert_eq!(l.len(), 3);
        assert_eq!(l[1].address, "b@y.com");
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_address("not an address").is_err());
        assert!(parse_address("a@b.com c@d.com").is_err());
        assert!(parse_address_list("").is_err());
    }

    #[test]
    fn formats_and_decodes() {
        let a = Address {
            name: "Alice".into(),
            address: "alice@example.com".into(),
        };
        assert_eq!(a.to_header_string(), "Alice <alice@example.com>");
        let a = Address {
            name: String::new(),
            address: "a@b.com".into(),
        };
        assert_eq!(a.to_header_string(), "<a@b.com>");
        let a = Address {
            name: "Doe, Jane".into(),
            address: "j@b.com".into(),
        };
        assert_eq!(a.to_header_string(), "\"Doe, Jane\" <j@b.com>");
        let enc = q_encode_word("Café");
        assert!(enc.starts_with("=?utf-8?q?"));
        assert_eq!(decode_header_words(&enc), "Café");
        let p = parse_address("=?utf-8?q?Caf=C3=A9?= <c@x.com>").unwrap();
        assert_eq!(p.name, "Café");
    }
}
