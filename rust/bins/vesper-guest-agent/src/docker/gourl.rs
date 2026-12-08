//! The parts of Go's `net/url` and `path` the guard's decisions depend on:
//! how a request target splits into path and query, how queries parse and
//! re-encode, and how paths clean and escape. Values are raw bytes because
//! Go strings are: `%ff` unescapes to a byte that is not UTF-8, and Go
//! carries it through to messages and the forwarded request unchanged.

use std::collections::BTreeMap;

use super::gojson::go_quote;

/// `url.Values`. Go's map ranges in random order; this one ranges sorted,
/// which is also the order `Encode` writes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Values(BTreeMap<Vec<u8>, Vec<Vec<u8>>>);

impl Values {
    pub fn new() -> Values {
        Values::default()
    }

    /// `v.Get(key)`: the first value, or empty.
    pub fn get(&self, key: &[u8]) -> &[u8] {
        self.0
            .get(key)
            .and_then(|vs| vs.first())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// `v[key]`.
    pub fn values(&self, key: &[u8]) -> &[Vec<u8>] {
        self.0.get(key).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn set(&mut self, key: &[u8], value: &[u8]) {
        self.0.insert(key.to_vec(), vec![value.to_vec()]);
    }

    pub fn add(&mut self, key: &[u8], value: &[u8]) {
        self.0.entry(key.to_vec()).or_default().push(value.to_vec());
    }

    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &[Vec<u8>])> {
        self.0.iter().map(|(k, v)| (k.as_slice(), v.as_slice()))
    }

    /// `v.Encode()`: keys sorted, each value `QueryEscape`d.
    pub fn encode(&self) -> String {
        let mut out = String::new();
        for (k, vs) in &self.0 {
            let key = query_escape(k);
            for v in vs {
                if !out.is_empty() {
                    out.push('&');
                }
                out.push_str(&key);
                out.push('=');
                out.push_str(&query_escape(v));
            }
        }
        out
    }
}

/// `url.ParseQuery`: every parseable pair, and the error Go reports (the
/// last semicolon error, else the first bad escape).
pub fn parse_query(raw: &[u8]) -> (Values, Option<String>) {
    let mut out = Values::new();
    let mut err: Option<String> = None;
    for seg in raw.split(|b| *b == b'&') {
        if seg.contains(&b';') {
            err = Some("invalid semicolon separator in query".to_owned());
            continue;
        }
        if seg.is_empty() {
            continue;
        }
        let (k, v) = match seg.iter().position(|b| *b == b'=') {
            Some(i) => (&seg[..i], &seg[i + 1..]),
            None => (seg, &seg[seg.len()..]),
        };
        let key = match unescape(k, Mode::QueryComponent) {
            Ok(k) => k,
            Err(e) => {
                err.get_or_insert(e);
                continue;
            }
        };
        let value = match unescape(v, Mode::QueryComponent) {
            Ok(v) => v,
            Err(e) => {
                err.get_or_insert(e);
                continue;
            }
        };
        out.add(&key, &value);
    }
    (out, err)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Path,
    PathSegment,
    QueryComponent,
}

fn unhex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Go's `unescape` for paths and query components.
fn unescape(s: &[u8], mode: Mode) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'%' => {
                let hi = s.get(i + 1).copied().and_then(unhex);
                let lo = s.get(i + 2).copied().and_then(unhex);
                match (hi, lo) {
                    (Some(hi), Some(lo)) => {
                        out.push(hi << 4 | lo);
                        i += 3;
                    }
                    _ => {
                        let bad = &s[i..s.len().min(i + 3)];
                        return Err(format!("invalid URL escape {}", go_quote(bad)));
                    }
                }
            }
            b'+' if mode == Mode::QueryComponent => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    Ok(out)
}

/// Go's `shouldEscape` for the modes the guard uses.
fn should_escape(c: u8, mode: Mode) -> bool {
    if c.is_ascii_alphanumeric() {
        return false;
    }
    match c {
        b'-' | b'_' | b'.' | b'~' => false,
        b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' => match mode {
            Mode::Path => c == b'?',
            Mode::PathSegment => matches!(c, b'/' | b';' | b',' | b'?'),
            Mode::QueryComponent => true,
        },
        _ => true,
    }
}

fn escape(s: &[u8], mode: Mode) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &c in s {
        if c == b' ' && mode == Mode::QueryComponent {
            out.push('+');
        } else if should_escape(c, mode) {
            out.push('%');
            out.push(char::from(HEX[usize::from(c >> 4)]));
            out.push(char::from(HEX[usize::from(c & 0xF)]));
        } else {
            out.push(char::from(c));
        }
    }
    out
}

/// `url.QueryEscape`.
pub fn query_escape(s: &[u8]) -> String {
    escape(s, Mode::QueryComponent)
}

/// `url.PathEscape` (one path segment).
pub fn path_escape(s: &[u8]) -> String {
    escape(s, Mode::PathSegment)
}

/// How `URL.EscapedPath` writes a path with no `RawPath`.
pub fn escape_path(s: &[u8]) -> String {
    escape(s, Mode::Path)
}

/// Go's `path.Clean`.
pub fn clean_path(p: &[u8]) -> Vec<u8> {
    if p.is_empty() {
        return b".".to_vec();
    }
    let rooted = p[0] == b'/';
    let mut parts: Vec<&[u8]> = Vec::new();
    for seg in p.split(|b| *b == b'/') {
        match seg {
            b"" | b"." => {}
            b".." => {
                if parts.last().is_some_and(|last| *last != b"..") {
                    parts.pop();
                } else if !rooted {
                    parts.push(seg);
                }
            }
            _ => parts.push(seg),
        }
    }
    let mut out = Vec::with_capacity(p.len());
    if rooted {
        out.push(b'/');
    }
    out.extend_from_slice(&parts.join(&b'/'));
    if out.is_empty() {
        out.push(b'.');
    }
    out
}

/// `cleanQueryParams` from `httputil.ReverseProxy`: a query with a semicolon
/// or a bad escape is re-encoded, dropping what doesn't parse.
pub fn clean_query_params(s: &str) -> String {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b';' => return parse_query(b).0.encode(),
            b'%' => {
                let ok = i + 2 < b.len() && unhex(b[i + 1]).is_some() && unhex(b[i + 2]).is_some();
                if !ok {
                    return parse_query(b).0.encode();
                }
                i += 3;
            }
            _ => i += 1,
        }
    }
    s.to_owned()
}

/// What Go's server learns from a request target (`url.ParseRequestURI`
/// plus `RequestURI`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestUri {
    /// `URL.Path`, unescaped.
    pub path: Vec<u8>,
    /// Every spelling of the path the guard validates: `URL.Path`, then
    /// `URL.RawPath` when set, then the path of `RequestURI` when it is in
    /// origin form.
    pub candidates: Vec<Vec<u8>>,
    pub raw_query: String,
    pub force_query: bool,
}

/// `url.ParseRequestURI(target)`. An error is the plain "400 Bad Request"
/// Go's server sends before any handler runs.
pub fn parse_request_uri(target: &str) -> Result<RequestUri, String> {
    if target.bytes().any(|b| b < b' ' || b == 0x7f) {
        return Err("net/url: invalid control character in URL".to_owned());
    }
    if target == "*" {
        return Ok(RequestUri {
            path: b"*".to_vec(),
            candidates: vec![b"*".to_vec()],
            raw_query: String::new(),
            force_query: false,
        });
    }
    let (rest, raw_query, force_query) = match target.split_once('?') {
        Some((r, q)) => (r, q.to_owned(), q.is_empty()),
        None => (target, String::new(), false),
    };
    let origin_form = rest.starts_with('/');
    let raw_path: &str = if origin_form {
        rest
    } else {
        // Absolute form: scheme "://" authority path.
        let scheme_end = rest
            .find(':')
            .filter(|&i| {
                i > 0
                    && rest.as_bytes()[0].is_ascii_alphabetic()
                    && rest[..i]
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))
            })
            .ok_or_else(|| "invalid URI for request".to_owned())?;
        let after = &rest[scheme_end + 1..];
        match after.strip_prefix("//") {
            Some(auth_and_path) => match auth_and_path.find('/') {
                Some(i) => &auth_and_path[i..],
                None => "",
            },
            // "scheme:/path" has a path; "scheme:opaque" has none.
            None if after.starts_with('/') => after,
            None => "",
        }
    };
    let path = unescape(raw_path.as_bytes(), Mode::Path)?;
    let mut candidates = vec![path.clone()];
    if escape_path(&path) != raw_path {
        candidates.push(raw_path.as_bytes().to_vec());
    }
    if origin_form {
        candidates.push(raw_path.as_bytes().to_vec());
    }
    Ok(RequestUri {
        path,
        candidates,
        raw_query,
        force_query,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_round_trips_like_go() {
        let (q, err) = parse_query(b"b=2&a=1+x&a=%2F&&c");
        assert_eq!(err, None);
        assert_eq!(q.encode(), "a=1+x&a=%2F&b=2&c=");
        let (_, err) = parse_query(b"a=%zz&b;c");
        assert_eq!(err.as_deref(), Some("invalid semicolon separator in query"));
        let (_, err) = parse_query(b"a=%z");
        assert_eq!(err.as_deref(), Some("invalid URL escape \"%z\""));
    }

    #[test]
    fn escapes_like_go() {
        assert_eq!(path_escape(b"a/b c:@$&+=;,?"), "a%2Fb%20c:@$&+=%3B%2C%3F");
        assert_eq!(escape_path(b"/a b/c:d;e?\xff"), "/a%20b/c:d;e%3F%FF");
        assert_eq!(query_escape(b"{\"a\":[1]} ~"), "%7B%22a%22%3A%5B1%5D%7D+~");
    }

    #[test]
    fn cleans_paths_like_go() {
        assert_eq!(clean_path(b"/a/b/"), b"/a/b".to_vec());
        assert_eq!(clean_path(b"/../a/./b/../c"), b"/a/c".to_vec());
        assert_eq!(clean_path(b""), b".".to_vec());
        assert_eq!(clean_path(b"/"), b"/".to_vec());
    }

    #[test]
    fn parses_request_targets_like_go() {
        let u = parse_request_uri("/v1.45/%2e%2e/x?y=1").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(u.path, b"/v1.45/../x".to_vec());
        assert_eq!(u.raw_query, "y=1");
        assert_eq!(u.candidates.len(), 3);
        assert!(parse_request_uri("/a%zz").is_err());
        let abs = parse_request_uri("http://docker/_ping").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(abs.path, b"/_ping".to_vec());
        assert_eq!(abs.candidates.len(), 1);
    }
}
