//! Identity crypto, ported from `server/internal/auth`: password hashing
//! (`password.go`), the browser-session secret helpers (`browser.go`) and
//! the person's email-address rules (`emails.go`).
//!
//! The sign-in code and session queries themselves (`NewSignInCode`,
//! `RedeemSignInCode`, `NewSession`, `ValidSession`, `RevokeOtherSessions`)
//! live with the store in `vesper-db`; they build on [`hash_secret`] and
//! [`random_secret`] here, so stored hashes stay identical.

use std::collections::HashSet;
use std::net::IpAddr;
use std::time::Duration;

use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::alphabet;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use rand::TryRng;
use rand::rngs::{SysError, SysRng};
use sha2::{Digest, Sha256};

use crate::error::{AppError, go_quote};

/// The cookie that holds a browser's session token.
pub const SESSION_COOKIE: &str = "vesper_session";

/// How long a sign-in link works: long enough to copy it from a terminal,
/// short enough that one left in scrollback or a log goes stale.
pub const SIGN_IN_CODE_TTL: Duration = Duration::from_secs(15 * 60);

/// How long a browser stays signed in.
pub const SESSION_TTL: Duration = Duration::from_secs(365 * 24 * 60 * 60);

// OWASP-recommended argon2id parameters (m=19MiB, t=2, p=1), as in Go.
const ARGON_TIME: u32 = 2;
const ARGON_MEMORY: u32 = 19 * 1024;
const ARGON_THREADS: u32 = 1;
const ARGON_KEY_LEN: usize = 32;
const SALT_LEN: usize = 16;
/// Argon2 version 1.3, written as `v=19` in PHC strings.
const ARGON_VERSION: u32 = 0x13;

/// Go's `base64.RawStdEncoding` decoder: no padding, non-zero trailing bits
/// tolerated.
const GO_RAW_STD_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::RequireNone),
);

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("auth: malformed password hash")]
    BadHash,
    #[error("auth: read random bytes: {0}")]
    Random(#[from] SysError),
    #[error("auth: hash password: {0}")]
    Hash(argon2::Error),
}

/// Returns a PHC-format argon2id hash
/// (`$argon2id$v=19$m=19456,t=2,p=1$<salt>$<key>`), the same format Go writes.
pub fn hash_password(password: &str) -> Result<String, AuthError> {
    let mut salt = [0u8; SALT_LEN];
    SysRng.try_fill_bytes(&mut salt)?;
    let key = argon2id(
        password.as_bytes(),
        &salt,
        ARGON_TIME,
        ARGON_MEMORY,
        ARGON_THREADS,
        ARGON_KEY_LEN,
    )
    .map_err(AuthError::Hash)?;
    Ok(format!(
        "$argon2id$v={ARGON_VERSION}$m={ARGON_MEMORY},t={ARGON_TIME},p={ARGON_THREADS}${}${}",
        GO_RAW_STD_BASE64.encode(salt),
        GO_RAW_STD_BASE64.encode(key)
    ))
}

/// Reports whether `password` matches a hash from [`hash_password`] (or Go's
/// `HashPassword`). The comparison is constant-time.
///
/// Parsing follows Go's `fmt.Sscanf`: leading spaces before a number and a
/// `+` on the version are accepted, and text after the last number in a
/// field is ignored. Parameters Go would panic on (zero time or threads, an
/// empty key) and ones the argon2 crate refuses (a salt under 8 bytes, a key
/// under 4 bytes, memory under 8 KiB per thread, which Go silently raises)
/// are [`AuthError::BadHash`]. Hashes this package writes never hit those.
pub fn check_password(hash: &str, password: &str) -> Result<bool, AuthError> {
    let parts: Vec<&str> = hash.split('$').collect();
    if parts.len() != 6 || parts[1] != "argon2id" {
        return Err(AuthError::BadHash);
    }
    let version = Scan::new(parts[2])
        .literal("v=")
        .and_then(Scan::int)
        .map(|(_, v)| v)
        .ok_or(AuthError::BadHash)?;
    if version != i64::from(ARGON_VERSION) {
        return Err(AuthError::BadHash);
    }
    let (m, t, p) = parse_params(parts[3]).ok_or(AuthError::BadHash)?;
    let salt = GO_RAW_STD_BASE64
        .decode(strip_line_breaks(parts[4]))
        .map_err(|_| AuthError::BadHash)?;
    let want = GO_RAW_STD_BASE64
        .decode(strip_line_breaks(parts[5]))
        .map_err(|_| AuthError::BadHash)?;
    if t == 0 || p == 0 || want.is_empty() {
        return Err(AuthError::BadHash);
    }
    let got = argon2id(password.as_bytes(), &salt, t, m, u32::from(p), want.len())
        .map_err(|_| AuthError::BadHash)?;
    Ok(constant_time_eq(&got, &want))
}

/// Parses `m=%d,t=%d,p=%d` with Go's types (uint32, uint32, uint8).
fn parse_params(field: &str) -> Option<(u32, u32, u8)> {
    let (scan, m) = Scan::new(field).literal("m=")?.uint()?;
    let (scan, t) = scan.literal(",t=")?.uint()?;
    let (_, p) = scan.literal(",p=")?.uint()?;
    Some((
        u32::try_from(m).ok()?,
        u32::try_from(t).ok()?,
        u8::try_from(p).ok()?,
    ))
}

/// The subset of Go's `fmt.Sscanf` that `CheckPassword`'s formats use:
/// literals match exactly, `%d` skips leading spaces, and whatever follows
/// the last verb is ignored.
#[derive(Clone, Copy)]
struct Scan<'a>(&'a str);

impl<'a> Scan<'a> {
    fn new(s: &'a str) -> Self {
        Self(s)
    }

    fn literal(self, lit: &str) -> Option<Self> {
        self.0.strip_prefix(lit).map(Self)
    }

    fn digits(s: &str) -> (&str, &str) {
        let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        s.split_at(end)
    }

    /// A signed decimal (Go `%d` into an int).
    fn int(self) -> Option<(Self, i64)> {
        let s = self.0.trim_start_matches(' ');
        let (neg, s) = match s.as_bytes().first() {
            Some(b'+') => (false, &s[1..]),
            Some(b'-') => (true, &s[1..]),
            _ => (false, s),
        };
        let (num, rest) = Self::digits(s);
        let n: i64 = num.parse().ok()?;
        Some((Self(rest), if neg { -n } else { n }))
    }

    /// An unsigned decimal (Go `%d` into a uint; no sign accepted).
    fn uint(self) -> Option<(Self, u64)> {
        let (num, rest) = Self::digits(self.0.trim_start_matches(' '));
        Some((Self(rest), num.parse().ok()?))
    }
}

fn strip_line_breaks(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '\r' | '\n')).collect()
}

fn argon2id(
    password: &[u8],
    salt: &[u8],
    time: u32,
    memory: u32,
    threads: u32,
    key_len: usize,
) -> Result<Vec<u8>, argon2::Error> {
    let params = Params::new(memory, time, threads, Some(key_len))?;
    let mut out = vec![0u8; key_len];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password, salt, &mut out)?;
    Ok(out)
}

/// Compares two byte strings in time that depends only on their lengths
/// (Go `subtle.ConstantTimeCompare`).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

/// The SHA-256 of a sign-in code or session token: only this is stored.
pub fn hash_secret(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

/// A fresh sign-in code or session token: 32 random bytes, unpadded
/// URL-safe base64.
pub fn random_secret() -> Result<String, AuthError> {
    let mut buf = [0u8; 32];
    SysRng.try_fill_bytes(&mut buf)?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

// A person's email addresses: users.email is the primary (and the unique
// account address), users.extra_emails the rest in the order they listed them.

/// The most addresses a person may list.
pub const MAX_EMAILS: usize = 10;
const MAX_EMAIL_LENGTH: usize = 254;

/// The email fields of a user row (`store.User.Email`, `ExtraEmails`).
#[derive(Debug, Clone, Copy)]
pub struct UserEmails<'a> {
    pub email: &'a str,
    pub extra_emails: &'a [String],
}

impl<'a> UserEmails<'a> {
    /// Every address, primary first.
    pub fn all(&self) -> impl Iterator<Item = &'a str> {
        std::iter::once(self.email).chain(self.extra_emails.iter().map(String::as_str))
    }

    /// The address matching `addr`, ignoring case and surrounding space, in
    /// the form the person saved it.
    pub fn own(&self, addr: &str) -> Option<&'a str> {
        let addr = addr.trim();
        self.all().find(|e| equal_fold(e, addr))
    }

    /// The address a coding chat's commits are authored as: the one picked
    /// for the chat while it is still one of the person's, else the primary.
    pub fn commit_email(&self, picked: Option<&str>) -> &'a str {
        picked.and_then(|p| self.own(p)).unwrap_or(self.email)
    }
}

/// Trims a replacement address list and checks each is a bare address (no
/// display name) appearing once, ignoring case.
pub fn normalize_emails(input: &[String]) -> Result<Vec<String>, AppError> {
    if input.is_empty() {
        return Err(AppError::invalid("emails", "add at least one email"));
    }
    if input.len() > MAX_EMAILS {
        return Err(AppError::invalid(
            "emails",
            format!("at most {MAX_EMAILS} emails"),
        ));
    }
    let mut out = Vec::with_capacity(input.len());
    let mut seen = HashSet::new();
    for e in input {
        let e = e.trim();
        if e.len() > MAX_EMAIL_LENGTH {
            return Err(AppError::invalid(
                "emails",
                format!(
                    "{} is longer than {MAX_EMAIL_LENGTH} characters",
                    go_quote(e)
                ),
            ));
        }
        if !is_bare_addr_spec(e) {
            return Err(AppError::invalid(
                "emails",
                format!("{} isn't an email address", go_quote(e)),
            ));
        }
        if !seen.insert(e.to_lowercase()) {
            return Err(AppError::invalid("emails", format!("{e} is listed twice")));
        }
        out.push(e.to_owned());
    }
    Ok(out)
}

/// Reports whether Go's `mail.ParseAddress(s)` would succeed with an
/// `Address` equal to `s` and no display name. That holds exactly for an
/// RFC 5322 dot-atom local part, `@`, and a dot-atom domain or an IP
/// domain-literal, with nothing around them: quoted local parts come back
/// unquoted, and comments or angle brackets add text, so neither round-trips.
fn is_bare_addr_spec(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    if !is_dot_atom(local) {
        return false;
    }
    if let Some(literal) = domain.strip_prefix('[').and_then(|d| d.strip_suffix(']')) {
        return literal.chars().all(is_dtext) && literal.parse::<IpAddr>().is_ok();
    }
    is_dot_atom(domain)
}

fn is_dot_atom(s: &str) -> bool {
    !s.is_empty()
        && s.split('.')
            .all(|atom| !atom.is_empty() && atom.chars().all(is_atext))
}

/// RFC 5322 atext as Go's `net/mail` defines it (multi-byte runes allowed,
/// per RFC 6532).
fn is_atext(c: char) -> bool {
    !matches!(
        c,
        '(' | ')' | '<' | '>' | '[' | ']' | ':' | ';' | '@' | '\\' | ',' | '"' | '.'
    ) && is_vchar(c)
}

fn is_dtext(c: char) -> bool {
    !matches!(c, '[' | ']' | '\\') && is_vchar(c)
}

fn is_vchar(c: char) -> bool {
    ('!'..='~').contains(&c) || !c.is_ascii()
}

/// Go's `strings.EqualFold`, compared rune by rune under simple case folding.
fn equal_fold(a: &str, b: &str) -> bool {
    fn fold(c: char) -> char {
        let mut lower = c.to_lowercase();
        match (lower.next(), lower.next()) {
            (Some(l), None) => l,
            _ => c,
        }
    }
    a.chars().count() == b.chars().count()
        && a.chars().zip(b.chars()).all(|(x, y)| fold(x) == fold(y))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Written by Go's `auth.HashPassword("correct horse battery staple")`.
    const GO_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$FfA+ABJjmNnoBmARr5FH9Q$mNO67LEY8Rkj1XmoMHzZFN9M/wCKh/6rzh08kzPCcmM";

    #[test]
    fn verifies_go_hash() {
        assert!(check_password(GO_HASH, "correct horse battery staple").expect("check"));
        assert!(!check_password(GO_HASH, "correct horse battery stapler").expect("check"));
    }

    #[test]
    fn password_round_trip() {
        let h = hash_password("correct horse").expect("hash");
        assert!(h.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"), "{h}");
        let parts: Vec<&str> = h.split('$').collect();
        assert_eq!(parts[4].len(), 22, "16-byte salt, unpadded");
        assert_eq!(parts[5].len(), 43, "32-byte key, unpadded");
        assert!(check_password(&h, "correct horse").expect("check"));
        assert!(!check_password(&h, "wrong").expect("check"));
        assert_ne!(h, hash_password("correct horse").expect("hash"), "salted");
    }

    #[test]
    fn malformed_hashes_match_go() {
        // Each case was run through Go's CheckPassword with password "x".
        let mismatch = [
            "$argon2id$v=19junk$m=8,t=1,p=1$c2FsdHNhbHRzYWx0$AAAAAAAAAAAAAAAAAAAAAA",
            "$argon2id$v=+19$m=8,t=1,p=1junk$c2FsdHNhbHRzYWx0$AAAAAAAAAAAAAAAAAAAAAA",
            "$argon2id$v=19$m= 8,t=1,p=1$c2FsdHNhbHRzYWx0$AAAAAAAAAAAAAAAAAAAAAA",
            "$argon2id$v=19$m=8,t=1,p=1$c2FsdHNhbHRzYWx1$AAAAAAAAAAAAAAAAAAAAAB",
        ];
        for h in mismatch {
            assert!(!check_password(h, "x").expect(h), "{h}");
        }
        let malformed = [
            "$bcrypt$nope",
            "$argon2i$v=19$m=8,t=1,p=1$c2FsdHNhbHRzYWx0$AAAAAAAAAAAAAAAAAAAAAA",
            "$argon2id$v=18$m=8,t=1,p=1$c2FsdHNhbHRzYWx0$AAAAAAAAAAAAAAAAAAAAAA",
            "$argon2id$v=19$m=8,t=1,p=300$c2FsdHNhbHRzYWx0$AAAAAAAAAAAAAAAAAAAAAA",
            "$argon2id$v=19$m=8,t=1,p=1$c2FsdHNhbHRzYWx0=$AAAAAAAAAAAAAAAAAAAAAA",
            "$argon2id$v=19$m=-8,t=1,p=1$c2FsdHNhbHRzYWx0$AAAAAAAAAAAAAAAAAAAAAA",
            "$argon2id$v=19$t=1,m=8,p=1$c2FsdHNhbHRzYWx0$AAAAAAAAAAAAAAAAAAAAAA",
            // Go panics on these; Rust refuses them.
            "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$",
            "$argon2id$v=19$m=8,t=0,p=1$c2FsdHNhbHRzYWx0$AAAAAAAAAAAAAAAAAAAAAA",
        ];
        for h in malformed {
            assert!(
                matches!(check_password(h, "x"), Err(AuthError::BadHash)),
                "{h}"
            );
        }
    }

    #[test]
    fn secrets_and_cookie() {
        assert_eq!(SESSION_COOKIE, "vesper_session");
        assert_eq!(SIGN_IN_CODE_TTL, Duration::from_secs(900));
        assert_eq!(SESSION_TTL, Duration::from_secs(31_536_000));
        let a = random_secret().expect("random");
        assert_eq!(a.len(), 43);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
        assert_ne!(a, random_secret().expect("random"));
        // sha256("abc")
        let h = hash_secret("abc");
        assert_eq!(&h[..4], &[0xba, 0x78, 0x16, 0xbf]);
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn normalize_emails_accepts_bare_addresses() {
        let got = normalize_emails(&strings(&[
            " ada@example.com ",
            "Ada@Work.example",
            "me@localhost",
            "x@[127.0.0.1]",
            "ü@bücher.example",
        ]))
        .expect("valid");
        assert_eq!(
            got,
            strings(&[
                "ada@example.com",
                "Ada@Work.example",
                "me@localhost",
                "x@[127.0.0.1]",
                "ü@bücher.example"
            ])
        );
    }

    #[test]
    fn normalize_emails_rejects() {
        let long = format!("{}@x.io", "a".repeat(250));
        let too_many = vec!["x".to_owned(); MAX_EMAILS + 1];
        let cases: Vec<Vec<String>> = vec![
            vec![],
            strings(&["not an email"]),
            strings(&["Ada <ada@example.com>"]),
            strings(&["<ada@example.com>"]),
            strings(&["ada@example.com", "ADA@example.com"]),
            strings(&[&long]),
            too_many,
            strings(&["\"quoted\"@example.com"]),
            strings(&["ada@example.com (work)"]),
            strings(&["a..b@example.com"]),
            strings(&[".a@example.com"]),
            strings(&["a@example."]),
            strings(&["a@[not-an-ip]"]),
            strings(&["a@b@c"]),
        ];
        for bad in cases {
            match normalize_emails(&bad) {
                Err(AppError::Invalid { field, .. }) => assert_eq!(field, "emails"),
                other => panic!("normalize_emails({bad:?}) = {other:?}"),
            }
        }
        let err = normalize_emails(&strings(&["not an email"])).expect_err("invalid");
        assert_eq!(
            err.to_string(),
            "emails: \"not an email\" isn't an email address"
        );
        let err = normalize_emails(&strings(&["a@x.io", "A@x.io"])).expect_err("dup");
        assert_eq!(err.to_string(), "emails: A@x.io is listed twice");
    }

    #[test]
    fn commit_email() {
        let extra = strings(&["Ada@Work.example"]);
        let u = UserEmails {
            email: "ada@example.com",
            extra_emails: &extra,
        };
        assert_eq!(
            u.all().collect::<Vec<_>>(),
            ["ada@example.com", "Ada@Work.example"]
        );
        for (picked, want) in [
            (None, "ada@example.com"),
            (Some("ada@work.example"), "Ada@Work.example"),
            (Some(" ada@example.com "), "ada@example.com"),
            // No longer one of theirs: back to the primary.
            (Some("old@example.com"), "ada@example.com"),
        ] {
            assert_eq!(u.commit_email(picked), want, "{picked:?}");
        }
    }
}
