//! Minimal IMAP4rev1 client over TLS for Mail Butler.
//! Ported from `server/internal/mail/imap.go`.
//!
//! Go used `emersion/go-imap/v2`; this hand-rolls exactly the commands the
//! Go code issued (LOGIN / AUTHENTICATE XOAUTH2, SELECT/EXAMINE, LIST (+
//! STATUS), CREATE, RENAME, UID SEARCH, UID FETCH, UID MOVE (or COPY + STORE
//! + EXPUNGE), UID STORE, APPEND, LOGOUT) over `tokio-rustls`. The client is
//!   generic over the byte stream so it can be driven by a scripted in-memory
//!   server in tests.
//!
//! Go enforced per-operation deadlines by closing the socket when the
//! context ended. Here every operation is wrapped in a timeout and a
//! cancelled (dropped) operation poisons the connection, since its reply
//! stream is no longer in sync.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_rustls::TlsConnector;
use vesper_core::error::AppError;

use super::address::{decode_header_words, parse_address_list};
use super::mime::{
    decode_charset_bytes, decode_transfer_encoding, header_get, parse_media_type, split_message,
    split_multipart,
};
use super::smtp::default_tls_config;
use super::types::{
    AccountCredentials, Client, DEFAULT_IMAP_HOST, DEFAULT_IMAP_PORT, InboxFetchResult,
    MAX_SNIPPET_RUNES, Mailbox, MessageSummary, Result, SearchQuery, SyncClient, internal,
    normalize_email, sanitize_snippet,
};

const IMAP_DIAL_TIMEOUT: Duration = Duration::from_secs(20);
const IMAP_OP_TIMEOUT: Duration = Duration::from_secs(30);
const IMAP_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_LINE: usize = 1 << 20;
const MAX_LITERAL: usize = 64 << 20;
const MAX_DEPTH: usize = 16;
const SNIPPET_PARTIAL_BYTES: usize = 16384;

// ---------------------------------------------------------------------------
// Modified UTF-7 mailbox names (RFC 3501 §5.1.3)
// ---------------------------------------------------------------------------

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";

pub(crate) fn utf7_encode(s: &str) -> String {
    let mut out = String::new();
    let mut pending: Vec<u16> = Vec::new();
    let flush = |pending: &mut Vec<u16>, out: &mut String| {
        if pending.is_empty() {
            return;
        }
        let mut bytes = Vec::with_capacity(pending.len() * 2);
        for u in pending.drain(..) {
            bytes.extend_from_slice(&u.to_be_bytes());
        }
        out.push('&');
        let mut i = 0;
        while i < bytes.len() {
            let chunk = &bytes[i..bytes.len().min(i + 3)];
            let n = match chunk.len() {
                3 => (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]),
                2 => (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8),
                _ => u32::from(chunk[0]) << 16,
            };
            let chars = chunk.len() + 1;
            for k in 0..chars {
                let idx = ((n >> (18 - 6 * k)) & 0x3f) as usize;
                out.push(B64_ALPHABET[idx] as char);
            }
            i += 3;
        }
        out.push('-');
    };
    for c in s.chars() {
        if ('\u{20}'..='\u{7e}').contains(&c) {
            flush(&mut pending, &mut out);
            if c == '&' {
                out.push_str("&-");
            } else {
                out.push(c);
            }
        } else {
            let mut buf = [0u16; 2];
            pending.extend_from_slice(c.encode_utf16(&mut buf));
        }
    }
    flush(&mut pending, &mut out);
    out
}

pub(crate) fn utf7_decode(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' {
            out.push(c);
            continue;
        }
        let mut b64 = String::new();
        let mut terminated = false;
        for d in chars.by_ref() {
            if d == '-' {
                terminated = true;
                break;
            }
            b64.push(d);
        }
        if !terminated {
            out.push('&');
            out.push_str(&b64);
            continue;
        }
        if b64.is_empty() {
            out.push('&');
            continue;
        }
        let mut bits: u32 = 0;
        let mut nbits = 0;
        let mut bytes: Vec<u8> = Vec::new();
        for ch in b64.bytes() {
            let Some(v) = B64_ALPHABET.iter().position(|&a| a == ch) else {
                continue;
            };
            bits = (bits << 6) | v as u32;
            nbits += 6;
            if nbits >= 8 {
                nbits -= 8;
                bytes.push(((bits >> nbits) & 0xff) as u8);
            }
        }
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u16::from_be_bytes(*p))
            .collect();
        out.push_str(&String::from_utf16_lossy(&units));
    }
    out
}

// ---------------------------------------------------------------------------
// Response parsing
// ---------------------------------------------------------------------------

/// One parsed IMAP value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Val {
    Nil,
    Atom(String),
    Str(Vec<u8>),
    List(Vec<Val>),
}

impl Val {
    fn text(&self) -> Option<String> {
        match self {
            Val::Atom(a) => Some(a.clone()),
            Val::Str(s) => Some(String::from_utf8_lossy(s).into_owned()),
            _ => None,
        }
    }
    fn bytes(&self) -> Option<&[u8]> {
        match self {
            Val::Str(s) => Some(s),
            Val::Atom(a) => Some(a.as_bytes()),
            _ => None,
        }
    }
    fn num(&self) -> Option<u64> {
        match self {
            Val::Atom(a) => a.parse().ok(),
            _ => None,
        }
    }
    fn list(&self) -> Option<&[Val]> {
        match self {
            Val::List(l) => Some(l),
            _ => None,
        }
    }
    fn is_atom(&self, name: &str) -> bool {
        matches!(self, Val::Atom(a) if a.eq_ignore_ascii_case(name))
    }
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, i: 0 }
    }

    fn skip_ws(&mut self) {
        while self.i < self.b.len() && (self.b[self.i] == b' ' || self.b[self.i] == b'\t') {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn at_end(&mut self) -> bool {
        self.skip_ws();
        matches!(self.peek(), None | Some(b'\r') | Some(b'\n'))
    }

    fn value(&mut self, depth: usize) -> Option<Val> {
        if depth > MAX_DEPTH * 4 {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            b'(' => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    match self.peek()? {
                        b')' => {
                            self.i += 1;
                            return Some(Val::List(items));
                        }
                        _ => items.push(self.value(depth + 1)?),
                    }
                }
            }
            b'"' => {
                self.i += 1;
                let mut out = Vec::new();
                loop {
                    let c = self.peek()?;
                    self.i += 1;
                    match c {
                        b'"' => return Some(Val::Str(out)),
                        b'\\' => {
                            out.push(self.peek()?);
                            self.i += 1;
                        }
                        c => out.push(c),
                    }
                }
            }
            b'{' => {
                let end = self.b[self.i..].iter().position(|&c| c == b'}')? + self.i;
                let n: usize = std::str::from_utf8(&self.b[self.i + 1..end])
                    .ok()?
                    .trim_end_matches('+')
                    .parse()
                    .ok()?;
                // "}\r\n" then n bytes
                let mut start = end + 1;
                if self.b.get(start) == Some(&b'\r') {
                    start += 1;
                }
                if self.b.get(start) == Some(&b'\n') {
                    start += 1;
                }
                let stop = start.checked_add(n)?;
                if stop > self.b.len() {
                    return None;
                }
                self.i = stop;
                Some(Val::Str(self.b[start..stop].to_vec()))
            }
            _ => {
                let start = self.i;
                let mut in_bracket = 0usize;
                while let Some(c) = self.peek() {
                    match c {
                        b'[' => in_bracket += 1,
                        b']' => in_bracket = in_bracket.saturating_sub(1),
                        b' ' | b'\r' | b'\n' | b')' | b'(' if in_bracket == 0 => break,
                        b'"' if in_bracket == 0 => break,
                        _ => {}
                    }
                    self.i += 1;
                }
                if self.i == start {
                    return None;
                }
                let atom = String::from_utf8_lossy(&self.b[start..self.i]).into_owned();
                if atom.eq_ignore_ascii_case("NIL") {
                    Some(Val::Nil)
                } else {
                    Some(Val::Atom(atom))
                }
            }
        }
    }

    fn rest_text(&self) -> String {
        String::from_utf8_lossy(&self.b[self.i.min(self.b.len())..])
            .trim()
            .to_string()
    }
}

/// An untagged response line.
#[derive(Debug, Clone)]
pub(crate) enum Untagged {
    /// `* OK|NO|BAD|BYE|PREAUTH [code] text`
    Status {
        kind: String,
        code: Option<String>,
        #[allow(dead_code)] // status text is parsed for completeness (Go keeps it)
        text: String,
    },
    /// Anything else, tokenized: e.g. `* 3 EXISTS`, `* LIST (...) "/" "INBOX"`.
    Data(Vec<Val>),
}

pub(crate) fn parse_untagged(line: &[u8]) -> Option<Untagged> {
    let mut p = Parser::new(line);
    p.skip_ws();
    if p.peek()? != b'*' {
        return None;
    }
    p.i += 1;
    p.skip_ws();
    let save = p.i;
    let first = p.value(0)?;
    if let Val::Atom(a) = &first {
        let up = a.to_ascii_uppercase();
        if matches!(up.as_str(), "OK" | "NO" | "BAD" | "BYE" | "PREAUTH") {
            p.skip_ws();
            let mut code = None;
            if p.peek() == Some(b'[')
                && let Some(end) = p.b[p.i..].iter().position(|&c| c == b']')
            {
                code = Some(String::from_utf8_lossy(&p.b[p.i + 1..p.i + end]).into_owned());
                p.i += end + 1;
            }
            return Some(Untagged::Status {
                kind: up,
                code,
                text: p.rest_text(),
            });
        }
    }
    p.i = save;
    let mut vals = Vec::new();
    while !p.at_end() {
        vals.push(p.value(0)?);
    }
    Some(Untagged::Data(vals))
}

/// A completed command: untagged data plus the tagged status.
#[derive(Debug)]
pub(crate) struct Reply {
    pub untagged: Vec<Untagged>,
    #[allow(dead_code)] // reply text is kept for diagnostics
    pub text: String,
    pub code: Option<String>,
}

// ---------------------------------------------------------------------------
// Connection
// ---------------------------------------------------------------------------

struct Conn<S> {
    stream: BufReader<S>,
    next_tag: u32,
    poisoned: bool,
    in_flight: bool,
    caps: Option<Vec<String>>,
}

/// One part of a command line; literals are sent with the synchronizing
/// `{n}` handshake.
enum Part {
    Text(String),
    Literal(Vec<u8>),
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

/// An IMAP astring: quoted when it's plain printable ASCII, else a literal.
fn astring(s: &str) -> Part {
    if s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        Part::Text(quote(s))
    } else {
        Part::Literal(s.as_bytes().to_vec())
    }
}

fn mailbox_arg(name: &str) -> Part {
    Part::Text(quote(&utf7_encode(name)))
}

fn uid_set(uids: &[u32]) -> String {
    let mut sorted: Vec<u32> = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < sorted.len() {
        let start = sorted[i];
        let mut end = start;
        while i + 1 < sorted.len() && sorted[i + 1] == end.saturating_add(1) {
            i += 1;
            end = sorted[i];
        }
        if start == end {
            parts.push(start.to_string());
        } else {
            parts.push(format!("{start}:{end}"));
        }
        i += 1;
    }
    parts.join(",")
}

impl<S> Conn<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    fn check_usable(&self) -> Result<()> {
        if self.poisoned || self.in_flight {
            return Err(internal("imap: connection is no longer usable"));
        }
        Ok(())
    }

    /// Reads one response including any literals (kept inline as `{n}\r\n…`).
    async fn read_response(&mut self) -> Result<Vec<u8>> {
        let mut out: Vec<u8> = Vec::new();
        loop {
            let mut line = Vec::new();
            loop {
                let buf = self
                    .stream
                    .fill_buf()
                    .await
                    .map_err(|e| internal(format!("imap read: {e}")))?;
                if buf.is_empty() {
                    return Err(internal("imap: connection closed by server"));
                }
                match buf.iter().position(|&b| b == b'\n') {
                    Some(pos) => {
                        line.extend_from_slice(&buf[..=pos]);
                        self.stream.consume(pos + 1);
                        break;
                    }
                    None => {
                        let n = buf.len();
                        line.extend_from_slice(buf);
                        self.stream.consume(n);
                    }
                }
                if out.len() + line.len() > MAX_LINE {
                    return Err(internal("imap: response line too long"));
                }
            }
            out.extend_from_slice(&line);
            // Literal announcement at end of line: `{123}\r\n`.
            let trimmed = line.strip_suffix(b"\n").unwrap_or(&line);
            let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
            if trimmed.last() == Some(&b'}')
                && let Some(open) = trimmed.iter().rposition(|&b| b == b'{')
                && let Ok(n) = std::str::from_utf8(&trimmed[open + 1..trimmed.len() - 1])
                    .unwrap_or("")
                    .trim_end_matches('+')
                    .parse::<usize>()
            {
                if n > MAX_LITERAL {
                    return Err(internal("imap: literal too large"));
                }
                let mut lit = vec![0u8; n];
                self.stream
                    .read_exact(&mut lit)
                    .await
                    .map_err(|e| internal(format!("imap read: {e}")))?;
                out.extend_from_slice(&lit);
                continue;
            }
            return Ok(out);
        }
    }

    async fn write_all(&mut self, data: &[u8]) -> Result<()> {
        self.stream
            .get_mut()
            .write_all(data)
            .await
            .map_err(|e| internal(format!("imap write: {e}")))?;
        self.stream
            .get_mut()
            .flush()
            .await
            .map_err(|e| internal(format!("imap write: {e}")))
    }

    /// Sends a tagged command and collects its reply. A tagged NO/BAD becomes
    /// an error.
    async fn exec(&mut self, parts: Vec<Part>) -> Result<Reply> {
        self.check_usable()?;
        self.in_flight = true;
        let res = self.exec_inner(parts).await;
        match &res {
            Ok(_) => self.in_flight = false,
            Err(_) => {
                // An I/O or protocol failure leaves the stream out of sync;
                // a tagged NO/BAD leaves it usable.
                self.in_flight = false;
                if !matches!(&res, Err(e) if e.to_string().starts_with("imap: server said")) {
                    self.poisoned = true;
                }
            }
        }
        res
    }

    async fn exec_inner(&mut self, parts: Vec<Part>) -> Result<Reply> {
        self.next_tag += 1;
        let tag = format!("a{}", self.next_tag);
        let mut line = format!("{tag} ");
        let mut iter = parts.into_iter().peekable();
        while let Some(part) = iter.next() {
            match part {
                Part::Text(t) => line.push_str(&t),
                Part::Literal(bytes) => {
                    line.push_str(&format!("{{{}}}\r\n", bytes.len()));
                    self.write_all(line.as_bytes()).await?;
                    line = String::new();
                    // Wait for the continuation request.
                    let mut untagged = Vec::new();
                    loop {
                        let resp = self.read_response().await?;
                        if resp.starts_with(b"+") {
                            break;
                        }
                        if let Some(rest) = resp.strip_prefix(tag.as_bytes())
                            && rest.first() == Some(&b' ')
                        {
                            return self.finish(&tag, resp, untagged);
                        }
                        if let Some(u) = parse_untagged(&resp) {
                            untagged.push(u);
                        }
                    }
                    self.write_all(&bytes).await?;
                    let _ = iter.peek();
                }
            }
        }
        line.push_str("\r\n");
        self.write_all(line.as_bytes()).await?;
        self.read_until_tagged(&tag).await
    }

    async fn read_until_tagged(&mut self, tag: &str) -> Result<Reply> {
        let mut untagged = Vec::new();
        loop {
            let resp = self.read_response().await?;
            if let Some(rest) = resp.strip_prefix(tag.as_bytes())
                && rest.first() == Some(&b' ')
            {
                return self.finish(tag, resp, untagged);
            }
            if resp.starts_with(b"*") {
                if let Some(u) = parse_untagged(&resp) {
                    untagged.push(u);
                }
            } else if resp.starts_with(b"+") {
                return Err(internal("imap: unexpected continuation request"));
            }
        }
    }

    fn finish(&mut self, tag: &str, resp: Vec<u8>, untagged: Vec<Untagged>) -> Result<Reply> {
        let text = String::from_utf8_lossy(&resp[tag.len()..])
            .trim()
            .to_string();
        let mut words = text.splitn(2, ' ');
        let status = words.next().unwrap_or("").to_ascii_uppercase();
        let mut rest = words.next().unwrap_or("").trim().to_string();
        let mut code = None;
        if rest.starts_with('[')
            && let Some(end) = rest.find(']')
        {
            code = Some(rest[1..end].to_string());
            rest = rest[end + 1..].trim().to_string();
        }
        if status != "OK" {
            let code_part = code.map(|c| format!("[{c}] ")).unwrap_or_default();
            return Err(internal(format!(
                "imap: server said {status} {code_part}{rest}"
            )));
        }
        Ok(Reply {
            untagged,
            text: rest,
            code,
        })
    }

    async fn simple(&mut self, cmd: &str) -> Result<Reply> {
        self.exec(vec![Part::Text(cmd.to_string())]).await
    }

    async fn capabilities(&mut self) -> Result<Vec<String>> {
        if let Some(c) = &self.caps {
            return Ok(c.clone());
        }
        let reply = self.simple("CAPABILITY").await?;
        let mut caps = Vec::new();
        for u in &reply.untagged {
            if let Untagged::Data(v) = u
                && v.first().is_some_and(|a| a.is_atom("CAPABILITY"))
            {
                caps.extend(
                    v.iter()
                        .skip(1)
                        .filter_map(Val::text)
                        .map(|c| c.to_ascii_uppercase()),
                );
            }
        }
        self.caps = Some(caps.clone());
        Ok(caps)
    }

    async fn has_cap(&mut self, name: &str) -> bool {
        self.capabilities()
            .await
            .map(|c| c.iter().any(|x| x.eq_ignore_ascii_case(name)))
            .unwrap_or(false)
    }

    async fn select(&mut self, mailbox: &str, read_only: bool) -> Result<SelectData> {
        let verb = if read_only { "EXAMINE" } else { "SELECT" };
        let reply = self
            .exec(vec![Part::Text(format!("{verb} ")), mailbox_arg(mailbox)])
            .await?;
        let mut sel = SelectData::default();
        for u in &reply.untagged {
            match u {
                Untagged::Data(v) if v.len() >= 2 && v[1].is_atom("EXISTS") => {
                    sel.num_messages = v[0].num().unwrap_or(0) as u32;
                }
                Untagged::Status {
                    code: Some(code), ..
                } => {
                    let mut it = code.split_whitespace();
                    match (it.next().map(str::to_ascii_uppercase).as_deref(), it.next()) {
                        (Some("UIDVALIDITY"), Some(n)) => sel.uid_validity = n.parse().unwrap_or(0),
                        (Some("UIDNEXT"), Some(n)) => sel.uid_next = n.parse().unwrap_or(0),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        Ok(sel)
    }

    async fn uid_search(&mut self, criteria: &str, charset_utf8: bool) -> Result<Vec<u32>> {
        let prefix = if charset_utf8 { "CHARSET UTF-8 " } else { "" };
        let reply = self
            .simple(&format!("UID SEARCH {prefix}{criteria}"))
            .await?;
        Ok(collect_search(&reply))
    }
}

fn collect_search(reply: &Reply) -> Vec<u32> {
    let mut out = Vec::new();
    for u in &reply.untagged {
        if let Untagged::Data(v) = u
            && v.first().is_some_and(|a| a.is_atom("SEARCH"))
        {
            out.extend(v.iter().skip(1).filter_map(|n| n.num()).map(|n| n as u32));
        }
    }
    out
}

#[derive(Debug, Default, Clone, Copy)]
struct SelectData {
    num_messages: u32,
    uid_validity: u32,
    uid_next: u32,
}

// ---------------------------------------------------------------------------
// FETCH parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct FetchData {
    uid: u32,
    flags: Vec<String>,
    internal_date: Option<DateTime<Utc>>,
    size: i64,
    envelope: Option<Envelope>,
    header_section: Option<Vec<u8>>,
    body_section: Option<Vec<u8>>,
}

#[derive(Debug, Default)]
struct Envelope {
    date: Option<DateTime<Utc>>,
    subject: String,
    from: Vec<EnvAddr>,
    to: Vec<EnvAddr>,
    cc: Vec<EnvAddr>,
    in_reply_to: Vec<String>,
    message_id: String,
}

#[derive(Debug, Default)]
struct EnvAddr {
    name: String,
    mailbox: String,
    host: String,
}

impl EnvAddr {
    fn addr(&self) -> String {
        if self.mailbox.is_empty() || self.host.is_empty() {
            return String::new();
        }
        format!("{}@{}", self.mailbox, self.host)
    }
}

fn parse_env_addrs(v: Option<&Val>) -> Vec<EnvAddr> {
    let Some(list) = v.and_then(Val::list) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|a| {
            let f = a.list()?;
            Some(EnvAddr {
                name: decode_header_words(&f.first()?.text().unwrap_or_default()),
                mailbox: f.get(2).and_then(Val::text).unwrap_or_default(),
                host: f.get(3).and_then(Val::text).unwrap_or_default(),
            })
        })
        .collect()
}

fn parse_imap_date(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    for layout in ["%d-%b-%Y %H:%M:%S %z", "%e-%b-%Y %H:%M:%S %z"] {
        if let Ok(t) = DateTime::parse_from_str(s, layout) {
            return Some(t.with_timezone(&Utc));
        }
    }
    DateTime::parse_from_rfc2822(s)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

fn parse_envelope(v: &Val) -> Option<Envelope> {
    let l = v.list()?;
    let in_reply_to = l
        .get(8)
        .and_then(Val::text)
        .map(|s| s.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default();
    Some(Envelope {
        date: l
            .first()
            .and_then(Val::text)
            .and_then(|d| parse_imap_date(&d)),
        subject: decode_header_words(&l.get(1).and_then(Val::text).unwrap_or_default()),
        from: parse_env_addrs(l.get(2)),
        to: parse_env_addrs(l.get(5)),
        cc: parse_env_addrs(l.get(6)),
        in_reply_to,
        message_id: l.get(9).and_then(Val::text).unwrap_or_default(),
    })
}

fn parse_fetch(vals: &[Val]) -> Option<FetchData> {
    // [seq, FETCH, List(items)]
    if vals.len() < 3 || !vals[1].is_atom("FETCH") {
        return None;
    }
    let items = vals[2].list()?;
    let mut fd = FetchData::default();
    let mut i = 0;
    while i + 1 < items.len() {
        let key = items[i].text().unwrap_or_default();
        let val = &items[i + 1];
        let up = key.to_ascii_uppercase();
        match up.as_str() {
            "UID" => fd.uid = val.num().unwrap_or(0) as u32,
            "FLAGS" => {
                fd.flags = val
                    .list()
                    .map(|l| l.iter().filter_map(Val::text).collect())
                    .unwrap_or_default();
            }
            "INTERNALDATE" => {
                fd.internal_date = val.text().and_then(|d| parse_imap_date(&d));
            }
            "RFC822.SIZE" => fd.size = val.num().unwrap_or(0) as i64,
            "ENVELOPE" => fd.envelope = parse_envelope(val),
            _ if up.starts_with("BODY[HEADER") => {
                fd.header_section = val.bytes().map(<[u8]>::to_vec);
            }
            _ if up.starts_with("BODY[]") => {
                fd.body_section = val.bytes().map(<[u8]>::to_vec);
            }
            _ => {}
        }
        i += 2;
    }
    Some(fd)
}

fn fetches(reply: &Reply) -> Vec<FetchData> {
    reply
        .untagged
        .iter()
        .filter_map(|u| match u {
            Untagged::Data(v) => parse_fetch(v),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Header / body helpers (pure)
// ---------------------------------------------------------------------------

/// Parses the extra header fields fetched alongside the envelope.
pub(crate) fn parse_extra_headers(raw: &[u8], msg: &mut MessageSummary) {
    // Unfold RFC 5322 folded header lines (CRLF or LF followed by space/tab).
    let normalized = String::from_utf8_lossy(raw).replace("\r\n", "\n");
    let mut unfolded: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        if (line.starts_with(' ') || line.starts_with('\t')) && !unfolded.is_empty() {
            if let Some(last) = unfolded.last_mut() {
                last.push(' ');
                last.push_str(line.trim());
            }
            continue;
        }
        unfolded.push(line.trim().to_string());
    }
    for line in unfolded {
        let Some(colon) = line.find(':') else {
            continue;
        };
        if colon == 0 {
            continue;
        }
        let name = line[..colon].trim().to_lowercase();
        let val = line[colon + 1..].trim().to_string();
        if val.is_empty() {
            continue;
        }
        match name.as_str() {
            "list-unsubscribe" => {
                msg.list_unsubscribe = true;
                let u = extract_list_unsubscribe_url(&val);
                if !u.is_empty() {
                    msg.list_unsubscribe_url = u;
                }
            }
            "list-unsubscribe-post" => msg.list_unsubscribe_post = val,
            "list-id" => msg.list_id = val,
            "in-reply-to" => {
                if msg.in_reply_to.is_empty() {
                    msg.in_reply_to = val;
                }
            }
            "to" => {
                if msg.to_addrs.is_empty() {
                    msg.to_addrs = parse_header_addr_list(&val);
                }
            }
            "cc" if msg.cc_addrs.is_empty() => {
                msg.cc_addrs = parse_header_addr_list(&val);
            }
            _ => {}
        }
    }
}

/// RFC 2369 / RFC 8058 `List-Unsubscribe` value: prefer an https:// URL,
/// else mailto: / http://.
pub(crate) fn extract_list_unsubscribe_url(val: &str) -> String {
    let mut fallback = String::new();
    let mut rest = val;
    while let Some(start) = rest.find('<') {
        let Some(end) = rest[start + 1..].find('>') else {
            break;
        };
        let candidate = rest[start + 1..start + 1 + end].trim().to_string();
        rest = &rest[start + 1 + end + 1..];
        let lower = candidate.to_lowercase();
        if lower.starts_with("https://") {
            return candidate;
        }
        if fallback.is_empty() && (lower.starts_with("mailto:") || lower.starts_with("http://")) {
            fallback = candidate;
        }
    }
    if !fallback.is_empty() {
        return fallback;
    }
    let lower = val.to_lowercase();
    if lower.starts_with("https://") || lower.starts_with("mailto:") {
        return val.to_string();
    }
    String::new()
}

pub(crate) fn parse_header_addr_list(val: &str) -> Vec<String> {
    match parse_address_list(val) {
        Ok(addrs) => addrs
            .iter()
            .map(|a| normalize_email(&a.address))
            .filter(|a| !a.is_empty())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// First `text/plain` inline part as a snippet, plus whether any part is a
/// `Content-Disposition: attachment` (go-message `AttachmentHeader`).
pub(crate) fn extract_plain_snippet_and_attachments(raw: &[u8]) -> (String, bool) {
    let Some((headers, body)) = split_message(raw) else {
        return (String::new(), false);
    };
    let mut snippet = String::new();
    let mut has_attachments = false;
    walk_snippet(&headers, body, 0, &mut snippet, &mut has_attachments);
    (snippet, has_attachments)
}

fn walk_snippet(
    hdr: &super::mime::Headers,
    body: &[u8],
    depth: usize,
    snippet: &mut String,
    has_attachments: &mut bool,
) {
    if depth > MAX_DEPTH {
        return;
    }
    let ct_raw = header_get(hdr, "Content-Type");
    let (media, params) = if ct_raw.trim().is_empty() {
        ("text/plain".to_string(), Default::default())
    } else {
        parse_media_type(ct_raw).unwrap_or_else(|| ("text/plain".to_string(), Default::default()))
    };
    if media.starts_with("multipart/") {
        let Some(boundary) = params.get("boundary").filter(|b| !b.is_empty()) else {
            return;
        };
        for part in split_multipart(body, boundary) {
            if let Some((ph, pb)) = split_message(part) {
                walk_snippet(&ph, pb, depth + 1, snippet, has_attachments);
            }
        }
        return;
    }
    let disp = parse_media_type(header_get(hdr, "Content-Disposition"))
        .map(|(d, _)| d)
        .unwrap_or_default();
    if disp == "attachment" {
        *has_attachments = true;
        return;
    }
    if snippet.is_empty() && media.starts_with("text/plain") {
        let mut decoded =
            decode_transfer_encoding(header_get(hdr, "Content-Transfer-Encoding"), body);
        decoded.truncate(4096);
        let text = decode_charset_bytes(params.get("charset").map_or("", String::as_str), &decoded);
        let s = sanitize_snippet(&text, MAX_SNIPPET_RUNES);
        if !s.is_empty() {
            *snippet = s;
        }
    }
}

fn summary_from_fetch(fd: FetchData, uid_validity: u32, include_snippet: bool) -> MessageSummary {
    let mut msg = MessageSummary {
        uid: fd.uid,
        uid_validity,
        received_at: fd.internal_date,
        raw_size: fd.size,
        ..Default::default()
    };
    for fl in &fd.flags {
        if fl.eq_ignore_ascii_case("\\Seen") {
            msg.seen = true;
        } else if fl.eq_ignore_ascii_case("\\Flagged") {
            msg.flagged = true;
        }
    }
    if let Some(env) = &fd.envelope {
        msg.subject = env.subject.trim().to_string();
        msg.message_id = env.message_id.trim().to_string();
        if let Some(first) = env.in_reply_to.first() {
            msg.in_reply_to = first.trim().to_string();
        }
        if msg.received_at.is_none() {
            msg.received_at = env.date;
        }
        if let Some(from) = env.from.first() {
            msg.from_name = from.name.trim().to_string();
            msg.from_email = normalize_email(&from.addr());
        }
        for a in &env.to {
            let n = normalize_email(&a.addr());
            if !n.is_empty() {
                msg.to_addrs.push(n);
            }
        }
        for a in &env.cc {
            let n = normalize_email(&a.addr());
            if !n.is_empty() {
                msg.cc_addrs.push(n);
            }
        }
    }
    if let Some(h) = fd.header_section.as_deref()
        && !h.is_empty()
    {
        parse_extra_headers(h, &mut msg);
    }
    if include_snippet
        && let Some(b) = fd.body_section.as_deref()
        && !b.is_empty()
    {
        let (snip, has_att) = extract_plain_snippet_and_attachments(b);
        msg.snippet = snip;
        msg.has_attachments = has_att;
    }
    msg
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// An authenticated IMAP connection.
pub struct ImapClient<S> {
    conn: Mutex<Conn<S>>,
}

fn is_ascii_criteria(q: &SearchQuery) -> bool {
    q.from.is_ascii() && q.subject.is_ascii() && q.text.is_ascii()
}

impl<S> ImapClient<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    /// Wraps an open stream and reads the server greeting.
    pub async fn from_stream(stream: S) -> Result<Self> {
        let mut conn = Conn {
            stream: BufReader::new(stream),
            next_tag: 0,
            poisoned: false,
            in_flight: false,
            caps: None,
        };
        let greeting = tokio::time::timeout(IMAP_OP_TIMEOUT, conn.read_response())
            .await
            .map_err(|_| internal("imap: timed out waiting for greeting"))??;
        match parse_untagged(&greeting) {
            Some(Untagged::Status { kind, .. }) if kind == "OK" || kind == "PREAUTH" => {}
            _ => {
                return Err(internal(format!(
                    "imap: unexpected greeting {:?}",
                    String::from_utf8_lossy(&greeting).trim()
                )));
            }
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Plain `LOGIN`.
    pub async fn login(&self, user: &str, password: &str) -> Result<()> {
        let mut c = self.conn.lock().await;
        let parts = vec![
            Part::Text("LOGIN ".into()),
            astring(user),
            Part::Text(" ".into()),
            astring(password),
        ];
        tokio::time::timeout(IMAP_OP_TIMEOUT, c.exec(parts))
            .await
            .map_err(|_| {
                c.poisoned = true;
                internal("imap: login timed out")
            })??;
        c.caps = None;
        Ok(())
    }

    /// SASL XOAUTH2 (RFC 7628 / Google): `user=…^Aauth=Bearer …^A^A`. An
    /// error challenge is acknowledged with an empty line so the server
    /// returns its tagged NO cleanly.
    pub async fn authenticate_xoauth2(&self, user: &str, token: &str) -> Result<()> {
        let mut c = self.conn.lock().await;
        let fut = async {
            c.check_usable()?;
            c.next_tag += 1;
            let tag = format!("a{}", c.next_tag);
            c.in_flight = true;
            c.write_all(format!("{tag} AUTHENTICATE XOAUTH2\r\n").as_bytes())
                .await?;
            let mut untagged = Vec::new();
            loop {
                let resp = c.read_response().await?;
                if resp.starts_with(b"+") {
                    break;
                }
                if let Some(rest) = resp.strip_prefix(tag.as_bytes())
                    && rest.first() == Some(&b' ')
                {
                    c.in_flight = false;
                    return c.finish(&tag, resp, untagged).map(|_| ());
                }
                if let Some(u) = parse_untagged(&resp) {
                    untagged.push(u);
                }
            }
            let ir = xoauth2_initial_response(user, token);
            c.write_all(format!("{ir}\r\n").as_bytes()).await?;
            loop {
                let resp = c.read_response().await?;
                if resp.starts_with(b"+") {
                    // Error challenge: acknowledge with an empty response.
                    c.write_all(b"\r\n").await?;
                    continue;
                }
                if let Some(rest) = resp.strip_prefix(tag.as_bytes())
                    && rest.first() == Some(&b' ')
                {
                    c.in_flight = false;
                    return c.finish(&tag, resp, untagged).map(|_| ());
                }
                if let Some(u) = parse_untagged(&resp) {
                    untagged.push(u);
                }
            }
        };
        let res = tokio::time::timeout(IMAP_OP_TIMEOUT, fut).await;
        match res {
            Ok(Ok(())) => {
                c.caps = None;
                Ok(())
            }
            Ok(Err(e)) => {
                c.in_flight = false;
                if !e.to_string().starts_with("imap: server said") {
                    c.poisoned = true;
                }
                Err(e)
            }
            Err(_) => {
                c.poisoned = true;
                Err(internal("imap: authenticate timed out"))
            }
        }
    }
}

/// Go `xoauth2SASLClient.Start`: the (un-encoded) initial response, base64'd.
pub(crate) fn xoauth2_initial_response(user: &str, token: &str) -> String {
    let ir = format!("user={user}\x01auth=Bearer {token}\x01\x01");
    base64::engine::general_purpose::STANDARD.encode(ir)
}

/// Runs `$fut` (borrowing the locked connection) under the per-operation
/// timeout; a timeout poisons the connection.
macro_rules! timed {
    ($self:ident, $c:ident, $fut:expr) => {{
        let mut $c = $self.conn.lock().await;
        $c.check_usable()?;
        match tokio::time::timeout(IMAP_OP_TIMEOUT, $fut).await {
            Ok(r) => r,
            Err(_) => {
                $c.poisoned = true;
                Err(internal("imap: operation timed out"))
            }
        }
    }};
}

fn ctx(prefix: String, e: AppError) -> AppError {
    // Preserve NotFound / Invalid kinds; wrap everything else with context.
    match e {
        AppError::NotFound | AppError::Invalid { .. } | AppError::Conflict { .. } => e,
        other => internal(format!("{prefix}: {other}")),
    }
}

impl<S> ImapClient<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    async fn do_test_connection(c: &mut Conn<S>) -> Result<()> {
        c.select("INBOX", true)
            .await
            .map(|_| ())
            .map_err(|e| ctx("select INBOX".into(), e))
    }

    async fn do_list_mailboxes(c: &mut Conn<S>) -> Result<Vec<Mailbox>> {
        let list_status = c.has_cap("LIST-STATUS").await;
        let reply = if list_status {
            c.simple("LIST \"\" \"*\" RETURN (STATUS (MESSAGES UNSEEN))")
                .await
        } else {
            c.simple("LIST \"\" \"*\"").await
        }
        .map_err(|e| ctx("imap list".into(), e))?;

        let mut out: Vec<(Mailbox, bool)> = Vec::new();
        let mut statuses: std::collections::HashMap<String, (Option<u32>, Option<u32>)> =
            Default::default();
        for u in &reply.untagged {
            let Untagged::Data(v) = u else { continue };
            if v.first().is_some_and(|a| a.is_atom("LIST")) && v.len() >= 4 {
                let attrs = v[1].list().unwrap_or(&[]);
                let noselect = attrs.iter().filter_map(Val::text).any(|a| {
                    a.eq_ignore_ascii_case("\\Noselect") || a.eq_ignore_ascii_case("\\NonExistent")
                });
                let delim = v[2].text().unwrap_or_default();
                let name = utf7_decode(&v[3].text().unwrap_or_default());
                out.push((
                    Mailbox {
                        name,
                        delimiter: delim.chars().next().map(String::from).unwrap_or_default(),
                        messages: 0,
                        unseen: 0,
                    },
                    noselect,
                ));
            } else if v.first().is_some_and(|a| a.is_atom("STATUS")) && v.len() >= 3 {
                statuses.insert(
                    utf7_decode(&v[1].text().unwrap_or_default()),
                    parse_status_items(&v[2]),
                );
            }
        }
        if !list_status {
            for (mb, noselect) in &out {
                if *noselect {
                    continue;
                }
                let r = c
                    .exec(vec![
                        Part::Text("STATUS ".into()),
                        mailbox_arg(&mb.name),
                        Part::Text(" (MESSAGES UNSEEN)".into()),
                    ])
                    .await;
                let Ok(r) = r else { continue };
                for u in &r.untagged {
                    if let Untagged::Data(v) = u
                        && v.first().is_some_and(|a| a.is_atom("STATUS"))
                        && v.len() >= 3
                    {
                        statuses.insert(
                            utf7_decode(&v[1].text().unwrap_or_default()),
                            parse_status_items(&v[2]),
                        );
                    }
                }
            }
        }
        Ok(out
            .into_iter()
            .map(|(mut mb, _)| {
                if let Some((m, u)) = statuses.get(&mb.name) {
                    mb.messages = m.unwrap_or(0);
                    mb.unseen = u.unwrap_or(0);
                }
                mb
            })
            .collect())
    }

    async fn do_create(c: &mut Conn<S>, name: &str) -> Result<()> {
        c.exec(vec![Part::Text("CREATE ".into()), mailbox_arg(name)])
            .await
            .map(|_| ())
            .map_err(|e| ctx(format!("imap create {name:?}"), e))
    }

    async fn do_rename(c: &mut Conn<S>, old: &str, new: &str) -> Result<()> {
        c.exec(vec![
            Part::Text("RENAME ".into()),
            mailbox_arg(old),
            Part::Text(" ".into()),
            mailbox_arg(new),
        ])
        .await
        .map(|_| ())
        .map_err(|e| ctx(format!("imap rename {old:?} -> {new:?}"), e))
    }

    async fn fetch_summaries(
        c: &mut Conn<S>,
        uids: &[u32],
        uid_validity: u32,
        include_snippet: bool,
    ) -> Result<Vec<MessageSummary>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let mut items = String::from(
            "UID ENVELOPE FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER.FIELDS (List-Id List-Unsubscribe List-Unsubscribe-Post In-Reply-To To Cc)]",
        );
        if include_snippet {
            items.push_str(&format!(" BODY.PEEK[]<0.{SNIPPET_PARTIAL_BYTES}>"));
        }
        let reply = c
            .simple(&format!("UID FETCH {} ({items})", uid_set(uids)))
            .await
            .map_err(|e| ctx("imap fetch".into(), e))?;
        let mut by_uid: std::collections::HashMap<u32, MessageSummary> = Default::default();
        for fd in fetches(&reply) {
            let uid = fd.uid;
            by_uid.insert(uid, summary_from_fetch(fd, uid_validity, include_snippet));
        }
        Ok(uids.iter().filter_map(|u| by_uid.remove(u)).collect())
    }

    async fn do_search(c: &mut Conn<S>, q: &SearchQuery) -> Result<Vec<MessageSummary>> {
        let mailbox = match q.mailbox.trim() {
            "" => "INBOX",
            m => m,
        };
        let sel = c
            .select(mailbox, true)
            .await
            .map_err(|e| ctx(format!("imap select {mailbox:?}"), e))?;
        let limit = match q.limit {
            l if l <= 0 => 25,
            l => l.min(100) as usize,
        };
        let mut crit: Vec<String> = Vec::new();
        let enc = |s: &str| -> String {
            // Quoted when plain ASCII; non-ASCII goes through CHARSET UTF-8
            // with a quoted UTF-8 string (servers accept 8-bit quoted here).
            quote(s)
        };
        if !q.from.trim().is_empty() {
            crit.push(format!("HEADER From {}", enc(q.from.trim())));
        }
        if !q.subject.trim().is_empty() {
            crit.push(format!("HEADER Subject {}", enc(q.subject.trim())));
        }
        if !q.text.trim().is_empty() {
            crit.push(format!("TEXT {}", enc(q.text.trim())));
        }
        if q.unseen {
            crit.push("NOT SEEN".into());
        }
        let criteria = if crit.is_empty() {
            "ALL".to_string()
        } else {
            crit.join(" ")
        };
        let mut uids = c
            .uid_search(&criteria, !is_ascii_criteria(q))
            .await
            .map_err(|e| ctx("imap search".into(), e))?;
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        // Newest first.
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids.truncate(limit);
        Self::fetch_summaries(c, &uids, sel.uid_validity, false).await
    }

    async fn do_fetch_new_inbox(
        c: &mut Conn<S>,
        last_uid_validity: u32,
        last_seen_uid: u32,
        limit: i32,
    ) -> Result<InboxFetchResult> {
        let sel = c
            .select("INBOX", true)
            .await
            .map_err(|e| ctx("imap select INBOX".into(), e))?;
        let mut out = InboxFetchResult {
            uid_validity: sel.uid_validity,
            max_uid: last_seen_uid,
            messages: Vec::new(),
        };
        if sel.num_messages == 0 {
            return Ok(out);
        }
        let limit = if limit <= 0 { 30 } else { limit as usize };

        // First sync or UIDVALIDITY changed: establish the high-water mark
        // without retroactively sweeping the entire historical inbox.
        if last_uid_validity == 0 || last_uid_validity != sel.uid_validity {
            if sel.uid_next > 1 {
                out.max_uid = sel.uid_next - 1;
            }
            return Ok(out);
        }
        if sel.uid_next > 0 && sel.uid_next <= last_seen_uid.saturating_add(1) {
            return Ok(out);
        }
        let raw = c
            .uid_search(&format!("UID {}:*", last_seen_uid.saturating_add(1)), false)
            .await
            .map_err(|e| ctx("imap search new uids".into(), e))?;
        let mut uids: Vec<u32> = raw.into_iter().filter(|u| *u > last_seen_uid).collect();
        if uids.is_empty() {
            return Ok(out);
        }
        uids.sort_unstable();
        uids.dedup();
        uids.truncate(limit);
        let msgs = Self::fetch_summaries(c, &uids, sel.uid_validity, true).await?;
        for m in &msgs {
            if m.uid > out.max_uid {
                out.max_uid = m.uid;
            }
        }
        out.messages = msgs;
        Ok(out)
    }

    /// MOVE, or COPY + STORE \Deleted + EXPUNGE when unsupported.
    async fn move_selected(c: &mut Conn<S>, uids: &[u32], target: &str) -> Result<()> {
        let set = uid_set(uids);
        if c.has_cap("MOVE").await {
            c.exec(vec![
                Part::Text(format!("UID MOVE {set} ")),
                mailbox_arg(target),
            ])
            .await?;
            return Ok(());
        }
        c.exec(vec![
            Part::Text(format!("UID COPY {set} ")),
            mailbox_arg(target),
        ])
        .await?;
        c.simple(&format!("UID STORE {set} +FLAGS.SILENT (\\Deleted)"))
            .await?;
        if c.has_cap("UIDPLUS").await {
            c.simple(&format!("UID EXPUNGE {set}")).await?;
        } else {
            c.simple("EXPUNGE").await?;
        }
        Ok(())
    }

    async fn do_move_by_uid(
        c: &mut Conn<S>,
        source: &str,
        uids: &[u32],
        target: &str,
    ) -> Result<()> {
        let source = if source.is_empty() { "INBOX" } else { source };
        c.select(source, false)
            .await
            .map_err(|e| ctx(format!("imap select {source:?}"), e))?;
        Self::move_selected(c, uids, target)
            .await
            .map_err(|e| ctx(format!("imap move to {target:?}"), e))
    }

    async fn do_move_by_message_id(
        c: &mut Conn<S>,
        source: &str,
        message_id: &str,
        target: &str,
    ) -> Result<bool> {
        let message_id = message_id.trim();
        if message_id.is_empty() {
            return Ok(false);
        }
        c.select(source, false)
            .await
            .map_err(|e| ctx(format!("imap select {source:?}"), e))?;
        let uids = c
            .uid_search(
                &format!("HEADER Message-ID {}", quote(message_id)),
                !message_id.is_ascii(),
            )
            .await
            .map_err(|e| ctx("imap search message-id".into(), e))?;
        if uids.is_empty() {
            return Ok(false);
        }
        Self::move_selected(c, &uids, target)
            .await
            .map_err(|e| ctx(format!("imap move to {target:?}"), e))?;
        Ok(true)
    }

    async fn do_fetch_message(c: &mut Conn<S>, folder: &str, uid: u32) -> Result<Vec<u8>> {
        let folder = match folder.trim() {
            "" => "INBOX",
            f => f,
        };
        c.select(folder, true)
            .await
            .map_err(|e| ctx(format!("imap select {folder:?}"), e))?;
        let reply = c
            .simple(&format!("UID FETCH {uid} (UID BODY.PEEK[])"))
            .await
            .map_err(|e| ctx(format!("imap fetch uid {uid}"), e))?;
        let all = fetches(&reply);
        let single = all.len() == 1;
        for fd in all {
            if (fd.uid == uid || single)
                && let Some(raw) = fd.body_section
                && !raw.is_empty()
            {
                return Ok(raw);
            }
        }
        Err(AppError::not_found())
    }

    async fn do_append_draft(c: &mut Conn<S>, folder: &str, raw: &[u8]) -> Result<u32> {
        let folder = match folder.trim() {
            "" => "Drafts",
            f => f,
        };
        let date = Utc::now().format("%d-%b-%Y %H:%M:%S +0000").to_string();
        let reply = c
            .exec(vec![
                Part::Text("APPEND ".into()),
                mailbox_arg(folder),
                Part::Text(format!(" (\\Draft \\Seen) \"{date}\" ")),
                Part::Literal(raw.to_vec()),
            ])
            .await
            .map_err(|e| ctx("imap append wait".into(), e))?;
        let uid = reply
            .code
            .as_deref()
            .and_then(|code| {
                let mut it = code.split_whitespace();
                match (it.next(), it.next(), it.next()) {
                    (Some(k), Some(_validity), Some(uid))
                        if k.eq_ignore_ascii_case("APPENDUID") =>
                    {
                        uid.parse::<u32>().ok()
                    }
                    _ => None,
                }
            })
            .unwrap_or(0);
        Ok(uid)
    }

    async fn do_fetch_folder(
        c: &mut Conn<S>,
        folder: &str,
        limit: i32,
    ) -> Result<Vec<MessageSummary>> {
        let folder = match folder.trim() {
            "" => "INBOX",
            f => f,
        };
        let sel = c
            .select(folder, true)
            .await
            .map_err(|e| ctx(format!("imap select {folder:?}"), e))?;
        if sel.num_messages == 0 {
            return Ok(Vec::new());
        }
        let limit = match limit {
            l if l <= 0 => 50,
            l => l.min(200) as usize,
        };
        let mut uids = c
            .uid_search("ALL", false)
            .await
            .map_err(|e| ctx(format!("imap search {folder:?}"), e))?;
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids.truncate(limit);
        Self::fetch_summaries(c, &uids, sel.uid_validity, true).await
    }

    async fn do_set_flags(
        c: &mut Conn<S>,
        folder: &str,
        uid: u32,
        seen: Option<bool>,
        flagged: Option<bool>,
    ) -> Result<()> {
        let folder = match folder.trim() {
            "" => "INBOX",
            f => f,
        };
        c.select(folder, false)
            .await
            .map_err(|e| ctx(format!("imap select {folder:?}"), e))?;
        let (mut add, mut del): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
        if let Some(s) = seen {
            if s {
                add.push("\\Seen")
            } else {
                del.push("\\Seen")
            }
        }
        if let Some(f) = flagged {
            if f {
                add.push("\\Flagged")
            } else {
                del.push("\\Flagged")
            }
        }
        if !add.is_empty() {
            c.simple(&format!(
                "UID STORE {uid} +FLAGS.SILENT ({})",
                add.join(" ")
            ))
            .await
            .map_err(|e| ctx("imap add flags".into(), e))?;
        }
        if !del.is_empty() {
            c.simple(&format!(
                "UID STORE {uid} -FLAGS.SILENT ({})",
                del.join(" ")
            ))
            .await
            .map_err(|e| ctx("imap del flags".into(), e))?;
        }
        Ok(())
    }
}

fn parse_status_items(v: &Val) -> (Option<u32>, Option<u32>) {
    let (mut messages, mut unseen) = (None, None);
    if let Some(l) = v.list() {
        for pair in l.chunks(2) {
            if let [k, n] = pair {
                match k.text().unwrap_or_default().to_ascii_uppercase().as_str() {
                    "MESSAGES" => messages = n.num().map(|n| n as u32),
                    "UNSEEN" => unseen = n.num().map(|n| n as u32),
                    _ => {}
                }
            }
        }
    }
    (messages, unseen)
}

impl<S> Client for ImapClient<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let Ok(mut c) = tokio::time::timeout(IMAP_CLOSE_TIMEOUT, self.conn.lock()).await else {
                return;
            };
            if c.poisoned || c.in_flight {
                return;
            }
            let _ = tokio::time::timeout(IMAP_CLOSE_TIMEOUT, async {
                let _ = c.simple("LOGOUT").await;
                let _ = c.stream.get_mut().shutdown().await;
            })
            .await;
            c.poisoned = true;
        })
    }

    fn test_connection(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { timed!(self, c, Self::do_test_connection(&mut c)) })
    }

    fn list_mailboxes(&self) -> BoxFuture<'_, Result<Vec<Mailbox>>> {
        Box::pin(async move { timed!(self, c, Self::do_list_mailboxes(&mut c)) })
    }

    fn create_mailbox<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let name = name.trim();
            if name.is_empty() {
                return Err(internal("mailbox name is required"));
            }
            timed!(self, c, Self::do_create(&mut c, name))
        })
    }

    fn rename_mailbox<'a>(
        &'a self,
        old_name: &'a str,
        new_name: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let (old, new) = (old_name.trim(), new_name.trim());
            if old.is_empty() || new.is_empty() {
                return Err(internal("both old and new mailbox names are required"));
            }
            timed!(self, c, Self::do_rename(&mut c, old, new))
        })
    }

    fn search<'a>(&'a self, q: &'a SearchQuery) -> BoxFuture<'a, Result<Vec<MessageSummary>>> {
        Box::pin(async move { timed!(self, c, Self::do_search(&mut c, q)) })
    }

    fn fetch_new_inbox(
        &self,
        last_uid_validity: u32,
        last_seen_uid: u32,
        limit: i32,
    ) -> BoxFuture<'_, Result<InboxFetchResult>> {
        Box::pin(async move {
            timed!(
                self,
                c,
                Self::do_fetch_new_inbox(&mut c, last_uid_validity, last_seen_uid, limit)
            )
        })
    }

    fn move_by_uid<'a>(
        &'a self,
        source_folder: &'a str,
        uids: &'a [u32],
        target_folder: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if uids.is_empty() {
                return Ok(());
            }
            timed!(
                self,
                c,
                Self::do_move_by_uid(&mut c, source_folder, uids, target_folder)
            )
        })
    }

    fn move_by_message_id<'a>(
        &'a self,
        source_folder: &'a str,
        message_id: &'a str,
        target_folder: &'a str,
    ) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            if message_id.trim().is_empty() {
                return Ok(false);
            }
            timed!(
                self,
                c,
                Self::do_move_by_message_id(&mut c, source_folder, message_id, target_folder)
            )
        })
    }

    fn fetch_message<'a>(&'a self, folder: &'a str, uid: u32) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(async move { timed!(self, c, Self::do_fetch_message(&mut c, folder, uid)) })
    }

    fn append_draft<'a>(&'a self, folder: &'a str, raw: &'a [u8]) -> BoxFuture<'a, Result<u32>> {
        Box::pin(async move { timed!(self, c, Self::do_append_draft(&mut c, folder, raw)) })
    }

    fn as_sync(&self) -> Option<&dyn SyncClient> {
        Some(self)
    }
}

impl<S> SyncClient for ImapClient<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    fn fetch_folder_messages<'a>(
        &'a self,
        folder: &'a str,
        limit: i32,
    ) -> BoxFuture<'a, Result<Vec<MessageSummary>>> {
        Box::pin(async move { timed!(self, c, Self::do_fetch_folder(&mut c, folder, limit)) })
    }

    fn set_message_flags<'a>(
        &'a self,
        folder: &'a str,
        uid: u32,
        seen: Option<bool>,
        flagged: Option<bool>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if seen.is_none() && flagged.is_none() {
                return Ok(());
            }
            timed!(
                self,
                c,
                Self::do_set_flags(&mut c, folder, uid, seen, flagged)
            )
        })
    }
}

/// Connects over TLS and authenticates with the account's credentials.
pub async fn dial_imap(creds: &AccountCredentials) -> Result<Arc<dyn Client>> {
    let host = match creds.imap_host.trim() {
        "" => DEFAULT_IMAP_HOST.to_string(),
        h => h.to_string(),
    };
    let port = if creds.imap_port <= 0 {
        DEFAULT_IMAP_PORT
    } else {
        creds.imap_port
    };
    let addr = format!("{host}:{port}");
    let port16 =
        u16::try_from(port).map_err(|_| internal(format!("imap dial {addr}: invalid port")))?;
    let tcp = tokio::time::timeout(
        IMAP_DIAL_TIMEOUT,
        TcpStream::connect((host.as_str(), port16)),
    )
    .await
    .map_err(|_| internal(format!("imap dial {addr}: timed out")))?
    .map_err(|e| internal(format!("imap dial {addr}: {e}")))?;
    let connector = TlsConnector::from(default_tls_config()?);
    let server_name = ServerName::try_from(host.clone())
        .map_err(|e| internal(format!("imap tls handshake: invalid server name: {e}")))?;
    let tls = tokio::time::timeout(IMAP_DIAL_TIMEOUT, connector.connect(server_name, tcp))
        .await
        .map_err(|_| internal("imap tls handshake: timed out"))?
        .map_err(|e| internal(format!("imap tls handshake: {e}")))?;
    let client = ImapClient::from_stream(tls).await?;
    if creds.auth_mode.trim().eq_ignore_ascii_case("oauth2") {
        client
            .authenticate_xoauth2(&creds.email, &creds.password)
            .await
            .map_err(|e| internal(format!("imap xoauth2 authenticate: {e}")))?;
    } else {
        client
            .login(&creds.email, &creds.password)
            .await
            .map_err(|e| internal(format!("imap login: {e}")))?;
    }
    Ok(Arc::new(client))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use tokio::io::duplex;

    /// Go `startStalledIMAPPipe`: greets, reads one command, then never replies.
    async fn stalled_client() -> (
        ImapClient<tokio::io::DuplexStream>,
        tokio::task::JoinHandle<()>,
    ) {
        let (client_side, mut server) = duplex(8192);
        let handle = tokio::spawn(async move {
            if server
                .write_all(b"* OK [CAPABILITY IMAP4rev1] stalled test server\r\n")
                .await
                .is_err()
            {
                return;
            }
            let mut buf = [0u8; 256];
            let _ = server.read(&mut buf).await;
            // Hold the stream open (never reply) until the client side drops.
            let mut sink = Vec::new();
            let _ = server.read_to_end(&mut sink).await;
        });
        let ic = ImapClient::from_stream(client_side)
            .await
            .expect("greeting");
        (ic, handle)
    }

    // Go TestIMAPClientUnblocksOnContextCancel / ...Deadline: a stalled server
    // must not block the caller past its own cancellation (dropping the
    // future), and the connection is then unusable instead of desynchronised.
    #[tokio::test]
    async fn client_unblocks_on_cancel_and_deadline() {
        let (ic, handle) = stalled_client().await;
        let start = Instant::now();
        let res = tokio::time::timeout(Duration::from_millis(80), ic.test_connection()).await;
        assert!(res.is_err(), "expected the stalled call to be cancelled");
        assert!(start.elapsed() < Duration::from_secs(2));
        // The abandoned command left the stream mid-exchange: refuse reuse.
        let again = tokio::time::timeout(Duration::from_secs(2), ic.test_connection())
            .await
            .expect("second call must not hang");
        assert!(again.is_err());
        drop(ic);
        let _ = handle.await;
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_operation_times_out_and_poisons_connection() {
        let (ic, handle) = stalled_client().await;
        let err = ic.test_connection().await.expect_err("must time out");
        assert!(err.to_string().contains("timed out"), "{err}");
        let again = ic.test_connection().await.expect_err("poisoned");
        assert!(again.to_string().contains("no longer usable"), "{again}");
        drop(ic);
        let _ = handle.await;
    }

    // Go TestIMAPExtraHeadersAndXOAUTH2.
    #[test]
    fn extra_headers_and_xoauth2() {
        let raw = [
            "List-Id: <weekly.example.com>",
            "List-Unsubscribe: <mailto:unsub@example.com>,",
            " <https://example.com/unsub?token=xyz>",
            "List-Unsubscribe-Post: List-Unsubscribe=One-Click",
            "In-Reply-To: <parent-1@example.com>",
            "To: Liam <liam@icloud.com>, Team <team@example.com>",
            "Cc: Alice <alice@example.com>",
        ]
        .join("\r\n");
        let mut msg = MessageSummary::default();
        parse_extra_headers(raw.as_bytes(), &mut msg);
        assert!(msg.list_unsubscribe);
        assert_eq!(
            msg.list_unsubscribe_url,
            "https://example.com/unsub?token=xyz"
        );
        assert_eq!(msg.list_unsubscribe_post, "List-Unsubscribe=One-Click");
        assert_eq!(msg.list_id, "<weekly.example.com>");
        assert_eq!(msg.in_reply_to, "<parent-1@example.com>");
        assert_eq!(msg.to_addrs, vec!["liam@icloud.com", "team@example.com"]);
        assert_eq!(msg.cc_addrs, vec!["alice@example.com"]);

        let ir = xoauth2_initial_response("user@gmail.com", "tok123");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(ir)
            .expect("base64");
        assert_eq!(
            String::from_utf8(decoded).expect("utf8"),
            "user=user@gmail.com\x01auth=Bearer tok123\x01\x01"
        );
    }
}
