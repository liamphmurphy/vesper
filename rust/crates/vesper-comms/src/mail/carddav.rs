//! CardDAV contact sync (Apple Contacts / iCloud).
//! Ported from `server/internal/mail/carddav.go`.
//!
//! Go used `emersion/go-webdav` + `go-vcard`; this issues the same WebDAV
//! requests (principal discovery, address-book home set, address-book
//! collections, `addressbook-query` REPORT) with `reqwest`, parses the
//! multistatus XML with `quick-xml`, and extracts `FN` / `EMAIL` from vCards
//! with a small hand-rolled parser. The HTTP layer is behind a seam
//! ([`DavHttp`]) so the flow can be tested with canned responses.
//!
//! Credentials are attached only to the configured CardDAV host (or
//! `*.icloud.com` when it is an iCloud host). Redirects are followed by hand
//! so the host check is re-evaluated on every hop and credentials can never
//! leak to another host.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::future::BoxFuture;
use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::Method;
use url::Url;

use super::types::{
    AccountCredentials, Contact, ContactsFetcher, DEFAULT_CARDDAV_URL, Result, internal,
    normalize_email,
};

const CARDDAV_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;
const MAX_RESPONSE_BYTES: usize = 32 << 20;

/// Syncs contact email addresses from iCloud CardDAV using the user's
/// app-specific password.
#[derive(Debug, Default, Clone, Copy)]
pub struct CardDavFetcher;

/// Whether Basic Auth may be sent to `host` (Go `hostAllowed`).
pub fn host_allowed(allowed_host: &str, host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    if host == allowed_host {
        return true;
    }
    if allowed_host.ends_with(".icloud.com") || allowed_host == "icloud.com" {
        return host == "icloud.com" || host.ends_with(".icloud.com");
    }
    false
}

/// One WebDAV exchange result.
pub(crate) struct DavResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// The HTTP seam: performs one WebDAV request and returns the final response.
pub(crate) trait DavHttp: Send + Sync {
    fn request<'a>(
        &'a self,
        method: &'a str,
        url: &'a Url,
        depth: &'a str,
        body: &'a str,
    ) -> BoxFuture<'a, Result<DavResponse>>;
}

/// reqwest-backed transport with scoped Basic Auth and manual redirects.
struct ReqwestDav {
    client: reqwest::Client,
    allowed_host: String,
    username: String,
    password: String,
}

impl DavHttp for ReqwestDav {
    fn request<'a>(
        &'a self,
        method: &'a str,
        url: &'a Url,
        depth: &'a str,
        body: &'a str,
    ) -> BoxFuture<'a, Result<DavResponse>> {
        Box::pin(async move {
            let method = Method::from_bytes(method.as_bytes())
                .map_err(|e| internal(format!("carddav method: {e}")))?;
            let mut current = url.clone();
            for _ in 0..=MAX_REDIRECTS {
                let host = current.host_str().unwrap_or("").to_lowercase();
                let mut req = self
                    .client
                    .request(method.clone(), current.clone())
                    .header("Depth", depth)
                    .header("Content-Type", "application/xml; charset=utf-8")
                    .body(body.to_string());
                if host_allowed(&self.allowed_host, &host) {
                    req = req.basic_auth(&self.username, Some(&self.password));
                }
                let mut resp = req
                    .send()
                    .await
                    .map_err(|e| internal(format!("carddav request: {e}")))?;
                let status = resp.status();
                if status.is_redirection()
                    && let Some(loc) = resp
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                {
                    let next = current
                        .join(loc)
                        .map_err(|e| internal(format!("carddav redirect: {e}")))?;
                    if next.scheme() != "https" {
                        return Err(internal("carddav: refusing non-https redirect"));
                    }
                    current = next;
                    continue;
                }
                let mut data = Vec::new();
                while let Some(chunk) = resp
                    .chunk()
                    .await
                    .map_err(|e| internal(format!("carddav read: {e}")))?
                {
                    data.extend_from_slice(&chunk);
                    if data.len() > MAX_RESPONSE_BYTES {
                        return Err(internal("carddav: response too large"));
                    }
                }
                return Ok(DavResponse {
                    status: status.as_u16(),
                    body: data,
                });
            }
            Err(internal("carddav: too many redirects"))
        })
    }
}

impl ContactsFetcher for CardDavFetcher {
    fn fetch_contacts<'a>(
        &'a self,
        creds: &'a AccountCredentials,
    ) -> BoxFuture<'a, Result<Vec<Contact>>> {
        Box::pin(async move {
            let mut endpoint = creds.carddav_url.trim().to_string();
            if endpoint.is_empty() {
                endpoint = DEFAULT_CARDDAV_URL.to_string();
            }
            let parsed = match Url::parse(&endpoint) {
                Ok(u) if u.scheme() == "https" && u.host_str().is_some() => u,
                _ => return Err(internal(format!("carddav: invalid https URL {endpoint:?}"))),
            };
            let client = reqwest::Client::builder()
                .timeout(CARDDAV_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| internal(format!("carddav client: {e}")))?;
            let http = ReqwestDav {
                client,
                allowed_host: parsed.host_str().unwrap_or("").to_lowercase(),
                username: creds.email.clone(),
                password: creds.password.clone(),
            };
            fetch_contacts_with(&http, &parsed).await
        })
    }
}

const PROPFIND_PRINCIPAL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:current-user-principal/></d:prop></d:propfind>"#;
const PROPFIND_HOME_SET: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:propfind xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:prop><card:addressbook-home-set/></d:prop></d:propfind>"#;
const PROPFIND_BOOKS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:displayname/></d:prop></d:propfind>"#;
const REPORT_QUERY: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<card:addressbook-query xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav"><d:prop><card:address-data><card:prop name="FN"/><card:prop name="EMAIL"/></card:address-data></d:prop></card:addressbook-query>"#;

/// The discovery + query flow over an injectable HTTP transport.
pub(crate) async fn fetch_contacts_with(
    http: &dyn DavHttp,
    endpoint: &Url,
) -> Result<Vec<Contact>> {
    let principal = {
        let resp = propfind(http, endpoint, "0", PROPFIND_PRINCIPAL)
            .await
            .map_err(|e| internal(format!("carddav principal discovery: {e}")))?;
        resp.iter()
            .find_map(|r| r.principal.clone())
            .ok_or_else(|| internal("carddav principal discovery: no current-user-principal"))?
    };
    let principal_url = join(endpoint, &principal)?;

    let home_set = {
        let resp = propfind(http, &principal_url, "0", PROPFIND_HOME_SET)
            .await
            .map_err(|e| internal(format!("carddav addressbook home discovery: {e}")))?;
        resp.iter()
            .find_map(|r| r.home_set.clone())
            .ok_or_else(|| {
                internal("carddav addressbook home discovery: no addressbook-home-set")
            })?
    };
    let home_url = join(&principal_url, &home_set)?;

    let books: Vec<Url> = {
        let resp = propfind(http, &home_url, "1", PROPFIND_BOOKS)
            .await
            .map_err(|e| internal(format!("carddav find addressbooks: {e}")))?;
        let mut out = Vec::new();
        for r in resp.iter().filter(|r| r.is_addressbook) {
            out.push(join(&home_url, &r.href)?);
        }
        out
    };

    let mut seen: HashMap<String, Contact> = HashMap::new();
    for book in &books {
        let resp = http
            .request("REPORT", book, "1", REPORT_QUERY)
            .await
            .map_err(|e| internal(format!("carddav query {:?}: {e}", book.path())))?;
        if !(200..300).contains(&resp.status) {
            return Err(internal(format!(
                "carddav query {:?}: HTTP {}",
                book.path(),
                resp.status
            )));
        }
        for r in parse_multistatus(&resp.body)? {
            let Some(data) = r.address_data else { continue };
            let (name, emails) = parse_vcard(&data);
            for email in emails {
                let addr = normalize_email(&email);
                if addr.is_empty() || !addr.contains('@') {
                    continue;
                }
                match seen.get(&addr) {
                    Some(existing) if !(existing.display_name.is_empty() && !name.is_empty()) => {}
                    _ => {
                        seen.insert(
                            addr.clone(),
                            Contact {
                                email: addr,
                                display_name: name.clone(),
                            },
                        );
                    }
                }
            }
        }
    }
    let mut out: Vec<Contact> = seen.into_values().collect();
    out.sort_by(|a, b| a.email.cmp(&b.email));
    Ok(out)
}

fn join(base: &Url, href: &str) -> Result<Url> {
    base.join(href)
        .map_err(|e| internal(format!("carddav: bad href {href:?}: {e}")))
}

async fn propfind(http: &dyn DavHttp, url: &Url, depth: &str, body: &str) -> Result<Vec<DavItem>> {
    let resp = http.request("PROPFIND", url, depth, body).await?;
    if !(200..300).contains(&resp.status) {
        return Err(internal(format!("HTTP {}", resp.status)));
    }
    parse_multistatus(&resp.body)
}

/// One `<response>` of a multistatus document.
#[derive(Debug, Default, Clone)]
pub(crate) struct DavItem {
    pub href: String,
    pub principal: Option<String>,
    pub home_set: Option<String>,
    pub is_addressbook: bool,
    pub address_data: Option<String>,
}

pub(crate) fn parse_multistatus(xml: &[u8]) -> Result<Vec<DavItem>> {
    let text = std::str::from_utf8(xml).map_err(|e| internal(format!("carddav xml: {e}")))?;
    let mut reader = Reader::from_str(text);
    let mut items: Vec<DavItem> = Vec::new();
    let mut cur: Option<DavItem> = None;
    let mut stack: Vec<String> = Vec::new();
    loop {
        match reader
            .read_event()
            .map_err(|e| internal(format!("carddav xml: {e}")))?
        {
            Event::Start(e) => {
                let name = e.local_name().as_ref().to_lowercase();
                if name == "response" {
                    cur = Some(DavItem::default());
                }
                if name == "addressbook"
                    && stack.last().is_some_and(|p| p == "resourcetype")
                    && let Some(c) = cur.as_mut()
                {
                    c.is_addressbook = true;
                }
                stack.push(name);
            }
            Event::Empty(e) => {
                let name = e.local_name().as_ref().to_lowercase();
                if name == "addressbook"
                    && stack.last().is_some_and(|p| p == "resourcetype")
                    && let Some(c) = cur.as_mut()
                {
                    c.is_addressbook = true;
                }
            }
            Event::End(e) => {
                let name = e.local_name().as_ref().to_lowercase();
                stack.pop();
                if name == "response"
                    && let Some(c) = cur.take()
                {
                    items.push(c);
                }
            }
            Event::Text(t) => {
                let s = t.into_inner().into_owned();
                assign_text(&mut cur, &stack, s);
            }
            Event::CData(t) => {
                let s = t.into_inner().into_owned();
                assign_text(&mut cur, &stack, s);
            }
            Event::GeneralRef(r) => {
                // Predefined entities inside text, e.g. `&amp;`.
                let ch = match r.as_ref() {
                    "amp" => "&",
                    "lt" => "<",
                    "gt" => ">",
                    "quot" => "\"",
                    "apos" => "'",
                    _ => "",
                };
                if !ch.is_empty() {
                    assign_text(&mut cur, &stack, ch.to_string());
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(items)
}

fn assign_text(cur: &mut Option<DavItem>, stack: &[String], s: String) {
    let Some(c) = cur.as_mut() else { return };
    let n = stack.len();
    let last = stack.last().map(String::as_str).unwrap_or("");
    let parent = if n >= 2 { stack[n - 2].as_str() } else { "" };
    match (last, parent) {
        ("href", "response") => c.href.push_str(s.trim()),
        ("href", "current-user-principal") => {
            c.principal
                .get_or_insert_with(String::new)
                .push_str(s.trim());
        }
        ("href", "addressbook-home-set") => {
            c.home_set
                .get_or_insert_with(String::new)
                .push_str(s.trim());
        }
        ("address-data", _) => c.address_data.get_or_insert_with(String::new).push_str(&s),
        _ => {}
    }
}

/// Extracts the preferred `FN` and every `EMAIL` value from a vCard.
pub(crate) fn parse_vcard(data: &str) -> (String, Vec<String>) {
    // Unfold continuation lines.
    let mut lines: Vec<String> = Vec::new();
    for raw in data.replace("\r\n", "\n").split('\n') {
        if (raw.starts_with(' ') || raw.starts_with('\t')) && !lines.is_empty() {
            if let Some(last) = lines.last_mut() {
                last.push_str(&raw[1..]);
            }
        } else {
            lines.push(raw.to_string());
        }
    }
    let mut fn_first: Option<String> = None;
    let mut fn_pref: Option<String> = None;
    let mut emails = Vec::new();
    for line in lines {
        let Some(colon) = line.find(':') else {
            continue;
        };
        let (head, value) = (&line[..colon], &line[colon + 1..]);
        let mut parts = head.split(';');
        let name_full = parts.next().unwrap_or("");
        // Strip an `item1.` group prefix.
        let name = name_full
            .rsplit('.')
            .next()
            .unwrap_or(name_full)
            .to_uppercase();
        let params: Vec<String> = parts.map(|p| p.to_uppercase()).collect();
        let val = unescape_vcard(value);
        match name.as_str() {
            "FN" => {
                let v = val.trim().to_string();
                if fn_first.is_none() {
                    fn_first = Some(v.clone());
                }
                if fn_pref.is_none()
                    && params
                        .iter()
                        .any(|p| p.starts_with("PREF") || p.contains("TYPE=PREF"))
                {
                    fn_pref = Some(v);
                }
            }
            "EMAIL" => emails.push(val),
            _ => {}
        }
    }
    (fn_pref.or(fn_first).unwrap_or_default(), emails)
}

fn unescape_vcard(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn scoped_basic_auth_host_lockdown() {
        assert!(host_allowed("contacts.icloud.com", "contacts.icloud.com"));
        assert!(host_allowed(
            "contacts.icloud.com",
            "p01-contacts.icloud.com"
        ));
        assert!(host_allowed("contacts.icloud.com", "icloud.com"));
        assert!(!host_allowed("contacts.icloud.com", "icloud.com.evil.test"));
        assert!(!host_allowed("contacts.icloud.com", "evil.test"));
        assert!(!host_allowed("contacts.icloud.com", ""));
        assert!(host_allowed("carddav.fastmail.com", "carddav.fastmail.com"));
        // A non-iCloud allowed host never extends to subdomains or iCloud.
        assert!(!host_allowed("carddav.fastmail.com", "icloud.com"));
        assert!(!host_allowed("carddav.fastmail.com", "x.fastmail.com"));
    }

    #[test]
    fn vcard_fn_and_emails() {
        let (name, emails) = parse_vcard(
            "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Jane \\\"Doe\\\"\r\nitem1.EMAIL;TYPE=INTERNET:Jane@Example.com\r\nEMAIL;TYPE=HOME:\r\n j2@example.com\r\nEND:VCARD\r\n",
        );
        assert_eq!(name, "Jane \"Doe\"");
        assert_eq!(emails, vec!["Jane@Example.com", "j2@example.com"]);
    }

    struct Canned {
        calls: Mutex<Vec<(String, String, String)>>,
    }

    const PRINCIPAL: &str = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>/</d:href><d:propstat><d:prop><d:current-user-principal><d:href>/123/principal/</d:href></d:current-user-principal></d:prop></d:propstat></d:response></d:multistatus>"#;
    const HOME: &str = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/123/principal/</d:href><d:propstat><d:prop><c:addressbook-home-set><d:href>https://p01-contacts.icloud.com/123/carddavhome/</d:href></c:addressbook-home-set></d:prop></d:propstat></d:response></d:multistatus>"#;
    const BOOKS: &str = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/123/carddavhome/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response><d:response><d:href>/123/carddavhome/card/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><c:addressbook/></d:resourcetype></d:prop></d:propstat></d:response></d:multistatus>"#;
    const CARDS: &str = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/123/carddavhome/card/a.vcf</d:href><d:propstat><d:prop><c:address-data>BEGIN:VCARD
FN:Alice &amp; Co
EMAIL:alice@example.com
EMAIL:nope
END:VCARD</c:address-data></d:prop></d:propstat></d:response><d:response><d:href>/b.vcf</d:href><d:propstat><d:prop><c:address-data>BEGIN:VCARD
EMAIL:ALICE@example.com
EMAIL:bob@example.com
FN:
END:VCARD</c:address-data></d:prop></d:propstat></d:response></d:multistatus>"#;

    impl DavHttp for Canned {
        fn request<'a>(
            &'a self,
            method: &'a str,
            url: &'a Url,
            depth: &'a str,
            _body: &'a str,
        ) -> BoxFuture<'a, Result<DavResponse>> {
            Box::pin(async move {
                if let Ok(mut c) = self.calls.lock() {
                    c.push((method.to_string(), url.to_string(), depth.to_string()));
                }
                let body = match (method, url.path()) {
                    ("PROPFIND", "/") => PRINCIPAL,
                    ("PROPFIND", "/123/principal/") => HOME,
                    ("PROPFIND", "/123/carddavhome/") => BOOKS,
                    ("REPORT", "/123/carddavhome/card/") => CARDS,
                    _ => {
                        return Ok(DavResponse {
                            status: 404,
                            body: Vec::new(),
                        });
                    }
                };
                Ok(DavResponse {
                    status: 207,
                    body: body.as_bytes().to_vec(),
                })
            })
        }
    }

    #[tokio::test]
    async fn discovery_and_query_flow() {
        let http = Canned {
            calls: Mutex::new(Vec::new()),
        };
        let endpoint = Url::parse("https://contacts.icloud.com/").unwrap();
        let contacts = fetch_contacts_with(&http, &endpoint).await.unwrap();
        assert_eq!(
            contacts,
            vec![
                Contact {
                    email: "alice@example.com".into(),
                    display_name: "Alice & Co".into()
                },
                Contact {
                    email: "bob@example.com".into(),
                    display_name: String::new()
                },
            ]
        );
        let calls = http.calls.lock().unwrap();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[3].0, "REPORT");
        // The home set is absolute and is resolved on its own host.
        assert_eq!(
            calls[2].1,
            "https://p01-contacts.icloud.com/123/carddavhome/"
        );
    }

    #[tokio::test]
    async fn discovery_failure_is_reported() {
        struct Fail;
        impl DavHttp for Fail {
            fn request<'a>(
                &'a self,
                _: &'a str,
                _: &'a Url,
                _: &'a str,
                _: &'a str,
            ) -> BoxFuture<'a, Result<DavResponse>> {
                Box::pin(async {
                    Ok(DavResponse {
                        status: 401,
                        body: Vec::new(),
                    })
                })
            }
        }
        let err = fetch_contacts_with(&Fail, &Url::parse("https://x.example/").unwrap())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("carddav principal discovery"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn rejects_non_https_endpoint() {
        let creds = AccountCredentials {
            carddav_url: "http://contacts.example.com/".into(),
            ..Default::default()
        };
        let err = CardDavFetcher.fetch_contacts(&creds).await.unwrap_err();
        assert!(err.to_string().contains("invalid https URL"), "{err}");
    }
}
