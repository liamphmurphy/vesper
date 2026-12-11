//! RFC 5322 message rendering and outbound SMTP submission (STARTTLS on 587,
//! implicit TLS on 465, AUTH PLAIN). Ported from `server/internal/mail/smtp.go`.
//!
//! Go used `net/smtp`; this is a hand-rolled minimal client over tokio and
//! tokio-rustls. The SMTP dialogue is generic over the stream so it can be
//! driven by a scripted in-memory server in tests.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use uuid::Uuid;

use super::address::{parse_address, q_encode_word};
use super::types::{AccountCredentials, Result, email_domain, internal};

pub const DEFAULT_SMTP_HOST: &str = "smtp.mail.me.com";
pub const DEFAULT_SMTP_PORT: i32 = 587;
const SMTP_DIAL_TIMEOUT: Duration = Duration::from_secs(20);
const SMTP_IO_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REPLY_LINE: usize = 4096;

/// Fields needed to render an RFC 5322 email message.
#[derive(Debug, Clone, Default)]
pub struct DraftMessage {
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body_text: String,
    pub in_reply_to: String,
    pub references: String,
    pub message_id: String,
    /// `None` is Go's zero time (use now).
    pub date: Option<DateTime<Utc>>,
}

/// Maps common IMAP hosts to their SMTP submission host and port.
pub fn default_smtp_for_imap(imap_host: &str) -> (String, i32) {
    let h = imap_host.trim().to_lowercase();
    match h.as_str() {
        "" | "imap.mail.me.com" => return ("smtp.mail.me.com".into(), 587),
        "imap.gmail.com" => return ("smtp.gmail.com".into(), 587),
        "imap.fastmail.com" => return ("smtp.fastmail.com".into(), 465),
        "imap.outlook.com" | "outlook.office365.com" => {
            return ("smtp.office365.com".into(), 587);
        }
        _ => {}
    }
    if let Some(rest) = h.strip_prefix("imap.")
        && !rest.is_empty()
    {
        return (format!("smtp.{rest}"), 587);
    }
    (h, 587)
}

fn sanitize_header_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
        .replace('\0', "")
        .trim()
        .to_string()
}

/// Returns `(formatted, bare address)`; rejects control characters.
pub(crate) fn validate_address(raw: &str) -> std::result::Result<(String, String), String> {
    if raw.contains(['\r', '\n', '\0']) {
        return Err(format!(
            "invalid email address {raw:?}: contains control characters"
        ));
    }
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("empty email address".to_string());
    }
    let parsed = parse_address(raw).map_err(|e| format!("invalid email address {raw:?}: {e}"))?;
    let addr = parsed.address.trim().to_string();
    if addr.is_empty() || !addr.contains('@') || addr.contains(['\r', '\n', '\0']) {
        return Err(format!("invalid email address {raw:?}"));
    }
    Ok((parsed.to_header_string(), addr))
}

/// Returns `(formatted, envelope)` lists, skipping blank entries.
pub(crate) fn validate_address_list(
    addrs: &[String],
) -> std::result::Result<(Vec<String>, Vec<String>), String> {
    let mut formatted = Vec::new();
    let mut envelope = Vec::new();
    for raw in addrs {
        if raw.trim().is_empty() {
            continue;
        }
        let (f, env) = validate_address(raw)?;
        formatted.push(f);
        envelope.push(env);
    }
    Ok((formatted, envelope))
}

fn encode_header_utf8(val: &str) -> String {
    let val = sanitize_header_line(val);
    if val.is_empty() {
        return String::new();
    }
    q_encode_word(&val)
}

/// Renders a clean RFC 5322 text/plain UTF-8 email while strictly preventing
/// CRLF header injection. Bcc is intentionally excluded from the emitted
/// headers (it belongs only on the SMTP envelope).
pub fn build_rfc822(from: &str, draft: &DraftMessage) -> Result<Vec<u8>> {
    let (from_formatted, from_addr) =
        validate_address(from).map_err(|e| internal(format!("from: {e}")))?;
    let (to_formatted, _) =
        validate_address_list(&draft.to).map_err(|e| internal(format!("to: {e}")))?;
    let (cc_formatted, _) =
        validate_address_list(&draft.cc).map_err(|e| internal(format!("cc: {e}")))?;
    validate_address_list(&draft.bcc).map_err(|e| internal(format!("bcc: {e}")))?;

    let date = draft.date.unwrap_or_else(Utc::now);

    let mut msg_id = sanitize_header_line(&draft.message_id);
    if msg_id.is_empty() {
        let mut domain = email_domain(&from_addr);
        if domain.is_empty() {
            domain = "vesper.local".to_string();
        }
        msg_id = format!("<{}@{domain}>", Uuid::new_v4());
    }

    let in_reply_to = sanitize_header_line(&draft.in_reply_to);
    let references = sanitize_header_line(&draft.references);
    let subject = encode_header_utf8(&draft.subject);

    let mut buf = String::new();
    let mut hdr = |k: &str, v: &str| {
        buf.push_str(k);
        buf.push_str(": ");
        buf.push_str(v);
        buf.push_str("\r\n");
    };
    hdr("From", &from_formatted);
    if !to_formatted.is_empty() {
        hdr("To", &to_formatted.join(", "));
    }
    if !cc_formatted.is_empty() {
        hdr("Cc", &cc_formatted.join(", "));
    }
    hdr("Subject", &subject);
    hdr("Date", &date.format("%a, %d %b %Y %H:%M:%S %z").to_string());
    hdr("Message-ID", &msg_id);
    if !in_reply_to.is_empty() {
        hdr("In-Reply-To", &in_reply_to);
    }
    if !references.is_empty() {
        hdr("References", &references);
    }
    hdr("MIME-Version", "1.0");
    hdr("Content-Type", "text/plain; charset=utf-8");
    buf.push_str("\r\n");

    // Normalize body line endings to CRLF.
    let body = draft
        .body_text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n");
    buf.push_str(&body);
    if !body.ends_with("\r\n") {
        buf.push_str("\r\n");
    }
    Ok(buf.into_bytes())
}

/// Abstracts outbound SMTP submission so `Service` is testable without a
/// live mail server.
pub trait Sender: Send + Sync {
    fn send<'a>(
        &'a self,
        creds: &'a AccountCredentials,
        from: &'a str,
        recipients: &'a [String],
        raw: &'a [u8],
    ) -> BoxFuture<'a, Result<()>>;
}

/// Sends RFC 5322 messages over STARTTLS (port 587) or implicit TLS (port 465)
/// using PLAIN authentication.
#[derive(Default, Clone)]
pub struct SmtpSender {
    /// Optionally overrides the default TLS configuration (for tests).
    pub tls_config: Option<Arc<rustls::ClientConfig>>,
}

/// TLS client config trusting the webpki root set, TLS 1.2+, using aws-lc-rs
/// so TLS 1.3 negotiates hybrid post-quantum X25519MLKEM768 key exchange.
pub(crate) fn default_tls_config() -> Result<Arc<rustls::ClientConfig>> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
    .map_err(|e| internal(format!("tls config: {e}")))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(Arc::new(cfg))
}

impl Sender for SmtpSender {
    fn send<'a>(
        &'a self,
        creds: &'a AccountCredentials,
        from: &'a str,
        recipients: &'a [String],
        raw: &'a [u8],
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { self.send_inner(creds, from, recipients, raw).await })
    }
}

impl SmtpSender {
    async fn send_inner(
        &self,
        creds: &AccountCredentials,
        from: &str,
        recipients: &[String],
        raw: &[u8],
    ) -> Result<()> {
        let (_, from_addr) =
            validate_address(from).map_err(|e| internal(format!("smtp from: {e}")))?;
        let (_, env_rcpts) = validate_address_list(recipients)
            .map_err(|e| internal(format!("smtp recipients: {e}")))?;
        if env_rcpts.is_empty() {
            return Err(internal("smtp: at least one recipient is required"));
        }

        let mut host = creds.smtp_host.trim().to_string();
        let mut port = creds.smtp_port;
        if host.is_empty() {
            let (def_host, def_port) = default_smtp_for_imap(&creds.imap_host);
            host = def_host;
            if port <= 0 {
                port = def_port;
            }
        }
        if port <= 0 {
            port = DEFAULT_SMTP_PORT;
        }

        let tls_cfg = match &self.tls_config {
            Some(c) => c.clone(),
            None => default_tls_config()?,
        };
        let connector = TlsConnector::from(tls_cfg);
        let server_name = ServerName::try_from(host.clone())
            .map_err(|e| internal(format!("smtp server name {host:?}: {e}")))?;

        let addr = format!("{host}:{port}");
        let tcp = tokio::time::timeout(
            SMTP_DIAL_TIMEOUT,
            TcpStream::connect((host.as_str(), port as u16)),
        )
        .await
        .map_err(|_| internal(format!("smtp dial {addr}: timed out")))?
        .map_err(|e| internal(format!("smtp dial {addr}: {e}")))?;

        let implicit_tls = port == 465;
        let session = async {
            if implicit_tls {
                let tls = connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|e| internal(format!("smtp tls handshake: {e}")))?;
                let mut conn = BufReader::new(tls);
                read_greeting(&mut conn).await?;
                let _ = ehlo(&mut conn).await?;
                transact(&mut conn, creds, &from_addr, &env_rcpts, raw).await
            } else {
                let mut conn = BufReader::new(tcp);
                read_greeting(&mut conn).await?;
                let exts = ehlo(&mut conn).await?;
                if !exts
                    .iter()
                    .any(|l| l.to_uppercase().starts_with("STARTTLS"))
                {
                    return Err(internal(format!(
                        "smtp server {addr} does not advertise STARTTLS"
                    )));
                }
                command(&mut conn, "STARTTLS", &[220])
                    .await
                    .map_err(|e| internal(format!("smtp starttls: {e}")))?;
                let tcp = conn.into_inner();
                let tls = connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|e| internal(format!("smtp starttls: {e}")))?;
                let mut conn = BufReader::new(tls);
                let _ = ehlo(&mut conn).await?;
                transact(&mut conn, creds, &from_addr, &env_rcpts, raw).await
            }
        };
        tokio::time::timeout(SMTP_IO_TIMEOUT, session)
            .await
            .map_err(|_| internal("smtp: timed out"))?
    }
}

/// Reads one (possibly multi-line) reply: `(code, lines-without-code)`.
async fn read_reply<S>(conn: &mut BufReader<S>) -> Result<(u16, Vec<String>)>
where
    S: AsyncRead + Unpin,
{
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        let n = conn
            .read_line(&mut line)
            .await
            .map_err(|e| internal(e.to_string()))?;
        if n == 0 {
            return Err(internal("unexpected EOF"));
        }
        if line.len() > MAX_REPLY_LINE {
            return Err(internal("smtp reply line too long"));
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.len() < 3 {
            return Err(internal(format!("malformed smtp reply {line:?}")));
        }
        let code: u16 = line[..3]
            .parse()
            .map_err(|_| internal(format!("malformed smtp reply {line:?}")))?;
        let more = line.as_bytes().get(3) == Some(&b'-');
        lines.push(line.get(4..).unwrap_or("").to_string());
        if !more {
            return Ok((code, lines));
        }
    }
}

fn reply_err(code: u16, lines: &[String]) -> vesper_core::error::AppError {
    internal(format!("{code} {}", lines.join(" ")))
}

async fn read_greeting<S>(conn: &mut BufReader<S>) -> Result<()>
where
    S: AsyncRead + Unpin,
{
    let (code, lines) = read_reply(conn)
        .await
        .map_err(|e| internal(format!("smtp client init: {e}")))?;
    if code != 220 {
        return Err(internal(format!(
            "smtp client init: {}",
            reply_err(code, &lines)
        )));
    }
    Ok(())
}

async fn command<S>(conn: &mut BufReader<S>, line: &str, ok: &[u16]) -> Result<(u16, Vec<String>)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    conn.get_mut()
        .write_all(format!("{line}\r\n").as_bytes())
        .await
        .map_err(|e| internal(e.to_string()))?;
    conn.get_mut()
        .flush()
        .await
        .map_err(|e| internal(e.to_string()))?;
    let (code, lines) = read_reply(conn).await?;
    if !ok.contains(&code) {
        return Err(reply_err(code, &lines));
    }
    Ok((code, lines))
}

/// Sends EHLO and returns the extension lines.
async fn ehlo<S>(conn: &mut BufReader<S>) -> Result<Vec<String>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    match command(conn, "EHLO localhost", &[250]).await {
        Ok((_, lines)) => Ok(lines),
        Err(_) => {
            // Fall back to HELO like net/smtp.
            let (_, lines) = command(conn, "HELO localhost", &[250])
                .await
                .map_err(|e| internal(format!("smtp hello: {e}")))?;
            Ok(lines)
        }
    }
}

/// AUTH PLAIN, MAIL FROM, RCPT TO (deduped), DATA, QUIT over an already
/// encrypted connection.
pub(crate) async fn transact<S>(
    conn: &mut BufReader<S>,
    creds: &AccountCredentials,
    from_addr: &str,
    env_rcpts: &[String],
    raw: &[u8],
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut plain = Vec::new();
    plain.push(0u8);
    plain.extend_from_slice(creds.email.as_bytes());
    plain.push(0u8);
    plain.extend_from_slice(creds.password.as_bytes());
    let enc = base64::engine::general_purpose::STANDARD.encode(plain);
    command(conn, &format!("AUTH PLAIN {enc}"), &[235])
        .await
        .map_err(|e| internal(format!("smtp auth: {e}")))?;
    command(conn, &format!("MAIL FROM:<{from_addr}>"), &[250])
        .await
        .map_err(|e| internal(format!("smtp MAIL FROM: {e}")))?;
    let mut seen = std::collections::HashSet::new();
    for rcpt in env_rcpts {
        if !seen.insert(rcpt.to_lowercase()) {
            continue;
        }
        command(conn, &format!("RCPT TO:<{rcpt}>"), &[250, 251])
            .await
            .map_err(|e| internal(format!("smtp RCPT TO {rcpt}: {e}")))?;
    }
    command(conn, "DATA", &[354])
        .await
        .map_err(|e| internal(format!("smtp DATA: {e}")))?;
    let payload = dot_stuff(raw);
    conn.get_mut()
        .write_all(&payload)
        .await
        .map_err(|e| internal(format!("smtp write body: {e}")))?;
    conn.get_mut()
        .flush()
        .await
        .map_err(|e| internal(format!("smtp write body: {e}")))?;
    let (code, lines) = read_reply(conn)
        .await
        .map_err(|e| internal(format!("smtp close data: {e}")))?;
    if code != 250 {
        return Err(internal(format!(
            "smtp close data: {}",
            reply_err(code, &lines)
        )));
    }
    command(conn, "QUIT", &[221])
        .await
        .map_err(|e| internal(format!("smtp quit: {e}")))?;
    Ok(())
}

/// Dot-stuffs lines, normalizes bare LF to CRLF and appends `.CRLF`.
fn dot_stuff(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 8);
    let mut at_line_start = true;
    let mut i = 0;
    while i < raw.len() {
        let b = raw[i];
        if at_line_start && b == b'.' {
            out.push(b'.');
        }
        match b {
            b'\r' if raw.get(i + 1) == Some(&b'\n') => {
                out.extend_from_slice(b"\r\n");
                i += 2;
                at_line_start = true;
                continue;
            }
            b'\n' => {
                out.extend_from_slice(b"\r\n");
                at_line_start = true;
            }
            _ => {
                out.push(b);
                at_line_start = false;
            }
        }
        i += 1;
    }
    if !at_line_start {
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b".\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, duplex};

    #[test]
    fn default_smtp_for_imap_maps_hosts() {
        let cases = [
            ("", "smtp.mail.me.com", 587),
            ("imap.mail.me.com", "smtp.mail.me.com", 587),
            ("imap.gmail.com", "smtp.gmail.com", 587),
            ("imap.fastmail.com", "smtp.fastmail.com", 465),
            ("outlook.office365.com", "smtp.office365.com", 587),
            ("imap.example.org", "smtp.example.org", 587),
            ("mail.example.org", "mail.example.org", 587),
        ];
        for (imap, host, port) in cases {
            assert_eq!(
                default_smtp_for_imap(imap),
                (host.to_string(), port),
                "{imap}"
            );
        }
    }

    #[test]
    fn build_rfc822_threading_and_crlf_injection_prevention() {
        let raw = build_rfc822(
            "liam@icloud.com",
            &DraftMessage {
                to: vec!["Alice <alice@example.com>".into()],
                cc: vec!["bob@example.com".into()],
                bcc: vec!["secret@example.com".into()],
                subject: "Re: Project update\r\nBcc: attacker@evil.test".into(),
                body_text: "Looks great!\nSee you Monday.".into(),
                in_reply_to: "<orig-1@example.com>\r\nX-Injected: bad".into(),
                references: "<root@example.com> <orig-1@example.com>".into(),
                date: Some(Utc.with_ymd_and_hms(2026, 3, 2, 15, 0, 0).unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
        let text = String::from_utf8(raw).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let lines: Vec<&str> = head.split("\r\n").collect();
        assert!(!lines.iter().any(|l| l.to_lowercase().starts_with("bcc:")));
        assert!(!lines.iter().any(|l| l.starts_with("X-Injected")));
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("In-Reply-To: <orig-1@example.com>"))
        );
        assert!(lines.contains(&"References: <root@example.com> <orig-1@example.com>"));
        assert!(lines.iter().any(|l| l.starts_with("Message-ID: <")));
        assert!(lines.contains(&"Date: Mon, 02 Mar 2026 15:00:00 +0000"));
        assert!(lines.contains(&"To: Alice <alice@example.com>"));
        assert_eq!(body, "Looks great!\r\nSee you Monday.\r\n");

        assert!(
            build_rfc822(
                "liam@icloud.com\r\nBcc: evil@test",
                &DraftMessage {
                    to: vec!["alice@example.com".into()],
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            build_rfc822(
                "liam@icloud.com",
                &DraftMessage {
                    to: vec!["alice@example.com\r\nBcc: evil@test".into()],
                    ..Default::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn dot_stuffing() {
        assert_eq!(
            dot_stuff(b"a\n.b\r\n..c"),
            b"a\r\n..b\r\n...c\r\n.\r\n".to_vec()
        );
    }

    /// Scripted server speaking just enough SMTP for [`transact`].
    async fn scripted_server(server: tokio::io::DuplexStream, reject_rcpt: bool) -> Vec<String> {
        let mut conn = BufReader::new(server);
        let mut seen = Vec::new();
        let mut in_data = false;
        let mut data = String::new();
        loop {
            let mut line = String::new();
            if conn.read_line(&mut line).await.unwrap_or(0) == 0 {
                break;
            }
            let l = line.trim_end().to_string();
            if in_data {
                if l == "." {
                    in_data = false;
                    seen.push(format!("DATA-BODY:{data}"));
                    let _ = conn.get_mut().write_all(b"250 queued\r\n").await;
                } else {
                    data.push_str(&l);
                    data.push('|');
                }
                continue;
            }
            seen.push(l.clone());
            let reply: &[u8] = if l.starts_with("AUTH PLAIN") {
                b"235 ok\r\n"
            } else if l.starts_with("MAIL FROM") {
                b"250 ok\r\n"
            } else if l.starts_with("RCPT TO") {
                if reject_rcpt {
                    b"550 no such user\r\n"
                } else {
                    b"250 ok\r\n"
                }
            } else if l == "DATA" {
                in_data = true;
                b"354 go\r\n"
            } else if l == "QUIT" {
                let _ = conn.get_mut().write_all(b"221 bye\r\n").await;
                break;
            } else {
                b"500 what\r\n"
            };
            let _ = conn.get_mut().write_all(reply).await;
        }
        seen
    }

    fn creds() -> AccountCredentials {
        AccountCredentials {
            email: "liam@icloud.com".into(),
            password: "app-pass".into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn transact_runs_the_full_dialogue() {
        let (client, server) = duplex(8192);
        let srv = tokio::spawn(scripted_server(server, false));
        let mut conn = BufReader::new(client);
        transact(
            &mut conn,
            &creds(),
            "liam@icloud.com",
            &[
                "a@example.com".into(),
                "A@Example.com".into(),
                "b@example.com".into(),
            ],
            b"Subject: hi\r\n\r\n.dot line\r\n",
        )
        .await
        .unwrap();
        let seen = srv.await.unwrap();
        let plain =
            base64::engine::general_purpose::STANDARD.encode(b"\0liam@icloud.com\0app-pass");
        assert_eq!(seen[0], format!("AUTH PLAIN {plain}"));
        assert_eq!(seen[1], "MAIL FROM:<liam@icloud.com>");
        assert_eq!(
            seen.iter().filter(|l| l.starts_with("RCPT TO")).count(),
            2,
            "{seen:?}"
        );
        assert!(
            seen.iter()
                .any(|l| l == "DATA-BODY:Subject: hi||..dot line|"),
            "{seen:?}"
        );
        assert_eq!(seen.last().map(String::as_str), Some("QUIT"));
    }

    #[tokio::test]
    async fn transact_reports_rcpt_rejection() {
        let (client, server) = duplex(8192);
        let srv = tokio::spawn(scripted_server(server, true));
        let mut conn = BufReader::new(client);
        let err = transact(
            &mut conn,
            &creds(),
            "l@x.com",
            &["a@example.com".into()],
            b"x\r\n",
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("smtp RCPT TO a@example.com: 550"),
            "{err}"
        );
        drop(conn);
        let _ = srv.await;
    }

    #[tokio::test]
    async fn greeting_and_ehlo_parse_multiline_replies() {
        let (client, mut server) = duplex(8192);
        let srv = tokio::spawn(async move {
            server.write_all(b"220 hi\r\n").await.unwrap();
            let mut buf = [0u8; 64];
            let n = server.read(&mut buf).await.unwrap();
            assert!(buf[..n].starts_with(b"EHLO"));
            server
                .write_all(b"250-smtp.example\r\n250-SIZE 100\r\n250 STARTTLS\r\n")
                .await
                .unwrap();
        });
        let mut conn = BufReader::new(client);
        read_greeting(&mut conn).await.unwrap();
        let exts = ehlo(&mut conn).await.unwrap();
        assert_eq!(exts, vec!["smtp.example", "SIZE 100", "STARTTLS"]);
        srv.await.unwrap();
    }

    // Go TestSMTPSenderSTARTTLSConversation: a real TCP + STARTTLS exchange
    // against a mock server using a self-signed certificate.
    #[tokio::test]
    async fn sender_starttls_conversation() {
        use tokio::net::TcpListener;
        use tokio_rustls::TlsAcceptor;

        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).expect("cert");
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server_cfg = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
            )
            .expect("server cert");
        let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.der().clone()).expect("root");
        let client_cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_root_certificates(roots)
            .with_no_client_auth();

        let ln = TcpListener::bind("127.0.0.1:0").await.expect("listen");
        let port = ln.local_addr().expect("addr").port();

        #[derive(Default)]
        struct Seen {
            starttls: bool,
            auth: bool,
            from: String,
            rcpts: Vec<String>,
            body: String,
        }

        async fn session<S>(
            conn: &mut BufReader<S>,
            seen: &mut Seen,
            tls_done: bool,
        ) -> Option<bool>
        where
            S: AsyncRead + AsyncWrite + Unpin,
        {
            // Returns Some(true) when STARTTLS was requested, Some(false) on
            // QUIT, None on EOF.
            let mut in_data = false;
            loop {
                let mut line = String::new();
                if conn.read_line(&mut line).await.ok()? == 0 {
                    return None;
                }
                let t = line.trim_end_matches(['\r', '\n']).to_string();
                if in_data {
                    if t == "." {
                        in_data = false;
                        conn.get_mut().write_all(b"250 2.0.0 OK\r\n").await.ok()?;
                    } else {
                        seen.body.push_str(&t);
                        seen.body.push('\n');
                    }
                    continue;
                }
                let upper = t.to_uppercase();
                let w = conn.get_mut();
                if upper.starts_with("EHLO") {
                    let mut r = String::from("250-mock-smtp\r\n");
                    if !tls_done {
                        r.push_str("250-STARTTLS\r\n");
                    }
                    r.push_str("250 AUTH PLAIN\r\n");
                    w.write_all(r.as_bytes()).await.ok()?;
                } else if upper == "STARTTLS" {
                    seen.starttls = true;
                    w.write_all(b"220 Ready to start TLS\r\n").await.ok()?;
                    return Some(true);
                } else if upper.starts_with("AUTH PLAIN") {
                    seen.auth = true;
                    w.write_all(b"235 2.7.0 Authentication successful\r\n")
                        .await
                        .ok()?;
                } else if upper.starts_with("MAIL FROM:") {
                    seen.from = t.clone();
                    w.write_all(b"250 OK\r\n").await.ok()?;
                } else if upper.starts_with("RCPT TO:") {
                    seen.rcpts.push(t.clone());
                    w.write_all(b"250 OK\r\n").await.ok()?;
                } else if upper == "DATA" {
                    in_data = true;
                    w.write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                        .await
                        .ok()?;
                } else if upper == "QUIT" {
                    w.write_all(b"221 Bye\r\n").await.ok()?;
                    return Some(false);
                } else {
                    w.write_all(b"500 Unknown command\r\n").await.ok()?;
                }
            }
        }

        let srv = tokio::spawn(async move {
            let mut seen = Seen::default();
            let (tcp, _) = ln.accept().await.expect("accept");
            let mut conn = BufReader::new(tcp);
            conn.get_mut()
                .write_all(b"220 mock-smtp ESMTP ready\r\n")
                .await
                .expect("greet");
            if session(&mut conn, &mut seen, false).await == Some(true) {
                let tls = acceptor
                    .accept(conn.into_inner())
                    .await
                    .expect("tls accept");
                assert_eq!(
                    tls.get_ref()
                        .1
                        .negotiated_key_exchange_group()
                        .map(|g| g.name()),
                    Some(rustls::NamedGroup::X25519MLKEM768),
                    "STARTTLS should negotiate hybrid post-quantum X25519MLKEM768"
                );
                let mut conn = BufReader::new(tls);
                session(&mut conn, &mut seen, true).await;
            }
            seen
        });

        let raw = build_rfc822(
            "liam@icloud.com",
            &DraftMessage {
                to: vec!["alice@example.com".into()],
                subject: "Hello via STARTTLS".into(),
                body_text: "Testing SMTP sender.".into(),
                ..Default::default()
            },
        )
        .expect("build");
        let sender = SmtpSender {
            tls_config: Some(Arc::new(client_cfg)),
        };
        sender
            .send(
                &AccountCredentials {
                    email: "liam@icloud.com".into(),
                    password: "app-password".into(),
                    smtp_host: "127.0.0.1".into(),
                    smtp_port: i32::from(port),
                    ..Default::default()
                },
                "liam@icloud.com",
                &["alice@example.com".into(), "bob@example.com".into()],
                &raw,
            )
            .await
            .expect("send");
        let seen = srv.await.expect("server");
        assert!(seen.starttls && seen.auth);
        assert!(seen.from.contains("liam@icloud.com"), "{}", seen.from);
        assert_eq!(seen.rcpts.len(), 2, "{:?}", seen.rcpts);
        assert!(seen.body.contains("Testing SMTP sender."), "{}", seen.body);
    }

    #[test]
    fn default_tls_config_prefers_x25519_mlkem768() {
        let cfg = default_tls_config().expect("default tls config");
        let groups: Vec<rustls::NamedGroup> = cfg
            .crypto_provider()
            .kx_groups
            .iter()
            .map(|g| g.name())
            .collect();
        assert_eq!(
            groups.first().copied(),
            Some(rustls::NamedGroup::X25519MLKEM768),
            "expected X25519MLKEM768 as preferred key exchange group, got {groups:?}"
        );
    }
}
