//! Extra CA roots for TLS-inspecting proxies.
//!
//! Ported from `server/internal/runner/microvm_trust.go`. A TLS-inspecting
//! proxy (Zscaler, Netskope and the like) re-signs every HTTPS connection with
//! the company's own root. The host trusts that root through its keychain, but
//! the VM's connections leave through the host with the guest's trust store,
//! which is the image's, so they fail verification. `MicroVM.ExtraCACerts` adds
//! those roots to every VM it boots. The `MicroVM` type is not ported, so the
//! methods are free functions over the extra bundle and the guest client.
//!
//! Go validates each certificate with `x509.ParseCertificate`; without an X.509
//! crate here, [`parse_certificate_der`] checks the DER structure of a
//! certificate (outer SEQUENCE of tbsCertificate, signatureAlgorithm and
//! signatureValue, with the tbsCertificate's leading fields) and not its
//! contents.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use vesper_guest_proto::{Client, Dial, FileWrite};

/// The Debian system bundle: OpenSSL (curl, git, Python's ssl), Go, Nix and
/// dockerd read it.
pub const GUEST_CA_BUNDLE_PATH: &str = "/etc/ssl/certs/ca-certificates.crt";
/// Holds the extra roots alone, for `NODE_EXTRA_CA_CERTS`, which adds to
/// Node's built-in roots rather than replacing them.
pub const GUEST_EXTRA_CA_PATH: &str = "/etc/ssl/certs/vesper-extra-ca.pem";
/// Bounds one file a person points us at; a corporate bundle is a few KB.
pub const MAX_EXTRA_CA_FILE_BYTES: usize = 1 << 20;
/// Bounds the combined re-encoded PEM across all files.
pub const MAX_EXTRA_CA_BUNDLE_BYTES: usize = 4 << 20;
/// Bounds what the host reads back from a guest; the image's bundle is about
/// 200 KB.
pub const MAX_GUEST_CA_BUNDLE_BYTES: usize = 8 << 20;

fn err(msg: String) -> io::Error {
    io::Error::other(msg)
}

/// One decoded PEM block.
struct PemBlock {
    kind: String,
    bytes: Vec<u8>,
}

/// Finds the next PEM block in `data` at or after `from` (Go's `pem.Decode`):
/// text between blocks is ignored and a malformed block is skipped. Returns the
/// block and where to resume.
fn pem_decode(data: &[u8], from: usize) -> Option<(PemBlock, usize)> {
    const BEGIN: &[u8] = b"-----BEGIN ";
    const DASHES: &[u8] = b"-----";
    let mut pos = from;
    while let Some(start) = find_line_start(data, BEGIN, pos) {
        let line_end = start + data[start..].iter().position(|b| *b == b'\n')?;
        let line = data[start..line_end].trim_ascii_end();
        let Some(kind) = line
            .strip_prefix(BEGIN)
            .and_then(|l| l.strip_suffix(DASHES))
        else {
            pos = start + 1;
            continue;
        };
        let end_marker = [b"-----END ".as_slice(), kind, DASHES].concat();
        let Some(end) = find(data, &end_marker, line_end + 1) else {
            pos = line_end + 1;
            continue;
        };
        let resume = data[end..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(data.len(), |i| end + i + 1);
        let body: Vec<u8> = data[line_end + 1..end]
            .iter()
            .copied()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        if let Ok(bytes) = STANDARD.decode(&body) {
            return Some((
                PemBlock {
                    kind: String::from_utf8_lossy(kind).into_owned(),
                    bytes,
                },
                resume,
            ));
        }
        pos = resume;
    }
    None
}

fn find(data: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from > data.len() {
        return None;
    }
    data[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| from + i)
}

/// The first occurrence of `needle` at or after `from` that begins a line.
fn find_line_start(data: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let mut at = from;
    while let Some(i) = find(data, needle, at) {
        if i == 0 || data[i - 1] == b'\n' {
            return Some(i);
        }
        at = i + 1;
    }
    None
}

/// Encodes one PEM block (Go's `pem.Encode`: 64-column base64 lines).
fn pem_encode(kind: &str, der: &[u8]) -> Vec<u8> {
    let b64 = STANDARD.encode(der);
    let mut out = format!("-----BEGIN {kind}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    out.push_str(&format!("-----END {kind}-----\n"));
    out.into_bytes()
}

/// One DER element: (tag, header length, content length).
fn der_element(b: &[u8]) -> Option<(u8, usize, usize)> {
    let tag = *b.first()?;
    let l0 = *b.get(1)?;
    let (hdr, len) = if l0 < 0x80 {
        (2, usize::from(l0))
    } else {
        let n = usize::from(l0 & 0x7f);
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | usize::from(*b.get(2 + i)?);
        }
        (2 + n, len)
    };
    (hdr.checked_add(len)? <= b.len()).then_some((tag, hdr, len))
}

const MALFORMED: &str = "x509: malformed certificate";

/// Checks the DER structure of one certificate at the start of `data` and
/// returns its length: SEQUENCE { tbsCertificate SEQUENCE, signatureAlgorithm
/// SEQUENCE, signatureValue BIT STRING }, the tbsCertificate holding an
/// optional `[0]` version, the INTEGER serial and five SEQUENCEs.
pub fn parse_certificate_der(data: &[u8]) -> Result<usize, &'static str> {
    let (tag, hdr, len) = der_element(data).ok_or(MALFORMED)?;
    if tag != 0x30 {
        return Err(MALFORMED);
    }
    let body = &data[hdr..hdr + len];
    let (t, h, l) = der_element(body).ok_or(MALFORMED)?;
    if t != 0x30 {
        return Err(MALFORMED);
    }
    let tbs = &body[h..h + l];
    let rest = &body[h + l..];
    let (t, h2, l2) = der_element(rest).ok_or(MALFORMED)?;
    if t != 0x30 {
        return Err(MALFORMED);
    }
    let rest = &rest[h2 + l2..];
    let (t, h3, l3) = der_element(rest).ok_or(MALFORMED)?;
    if t != 0x03 || h3 + l3 != rest.len() {
        return Err(MALFORMED);
    }
    // tbsCertificate: [0] version?, serial, signature, issuer, validity, subject, spki.
    let mut fields = tbs;
    let mut tags = Vec::new();
    while !fields.is_empty() {
        let (t, h, l) = der_element(fields).ok_or(MALFORMED)?;
        tags.push(t);
        fields = &fields[h + l..];
    }
    let tags = tags.strip_prefix(&[0xa0]).unwrap_or(&tags);
    if tags.len() < 6 || tags[0] != 0x02 || tags[1..6].iter().any(|t| *t != 0x30) {
        return Err(MALFORMED);
    }
    Ok(hdr + len)
}

/// Parses concatenated binary DER certificates (Go's `x509.ParseCertificates`).
fn parse_certificates_der(mut data: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
    let mut out = Vec::new();
    while !data.is_empty() {
        let n = parse_certificate_der(data)?;
        out.push(data[..n].to_vec());
        data = &data[n..];
    }
    Ok(out)
}

/// Reads PEM or binary DER certificates from one or more files for the
/// MicroVM's `ExtraCACerts`. It refuses any file with no certificate, or with
/// any non-certificate PEM block (such as a private key exported by mistake),
/// deduplicates identical certificates in order, and returns them re-encoded as
/// PEM so nothing else in the files reaches a VM. `None` for no paths.
pub fn load_extra_ca_certs(paths: &[&Path]) -> io::Result<Option<Vec<u8>>> {
    if paths.is_empty() {
        return Ok(None);
    }
    let mut out: Vec<u8> = Vec::new();
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    for path in paths {
        for der in load_extra_ca_cert_file(path)? {
            if !seen.insert(der.clone()) {
                continue;
            }
            out.extend(pem_encode("CERTIFICATE", &der));
            if out.len() > MAX_EXTRA_CA_BUNDLE_BYTES {
                return Err(err(format!(
                    "extra CA certificates: combined bundle is larger than {MAX_EXTRA_CA_BUNDLE_BYTES} bytes"
                )));
            }
        }
    }
    Ok(Some(out))
}

fn load_extra_ca_cert_file(path: &Path) -> io::Result<Vec<Vec<u8>>> {
    let shown = path.display();
    let f = std::fs::File::open(path).map_err(|e| err(format!("extra CA certificates: {e}")))?;
    let mut raw = Vec::new();
    f.take(MAX_EXTRA_CA_FILE_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|e| err(format!("extra CA certificates: read {shown}: {e}")))?;
    if raw.len() > MAX_EXTRA_CA_FILE_BYTES {
        return Err(err(format!(
            "extra CA certificates: {shown} is larger than {MAX_EXTRA_CA_FILE_BYTES} bytes"
        )));
    }
    let mut ders = Vec::new();
    let mut pos = 0;
    while let Some((block, resume)) = pem_decode(&raw, pos) {
        pos = resume;
        if block.kind != "CERTIFICATE" {
            return Err(err(format!(
                "extra CA certificates: {shown} has a {:?} block; it may hold only certificates",
                block.kind
            )));
        }
        if let Err(e) = parse_certificate_der(&block.bytes) {
            return Err(err(format!("extra CA certificates: {shown}: {e}")));
        }
        ders.push(block.bytes);
    }
    if !ders.is_empty() {
        return Ok(ders);
    }
    // Fall back to binary DER (.cer/.crt), single or concatenated.
    match parse_certificates_der(&raw) {
        Ok(certs) if !certs.is_empty() => Ok(certs),
        _ => Err(err(format!(
            "extra CA certificates: {shown} has no PEM or DER certificate"
        ))),
    }
}

/// The writes that put `extra` in a guest whose current system bundle is
/// `bundle`: the extra roots alone (for Node), and the system bundle with them
/// appended unless it already has them, so a repeat is harmless.
pub fn extra_ca_writes(bundle: &[u8], extra: &[u8]) -> Vec<FileWrite> {
    let mut writes = vec![FileWrite {
        path: GUEST_EXTRA_CA_PATH.to_string(),
        data: extra.to_vec(),
        mode: 0o644,
        ..FileWrite::default()
    }];
    if find(bundle, extra, 0).is_none() {
        let mut merged = Vec::with_capacity(bundle.len() + 1 + extra.len());
        merged.extend_from_slice(bundle);
        if merged.last().is_some_and(|b| *b != b'\n') {
            merged.push(b'\n');
        }
        merged.extend_from_slice(extra);
        writes.push(FileWrite {
            path: GUEST_CA_BUNDLE_PATH.to_string(),
            data: merged,
            mode: 0o644,
            ..FileWrite::default()
        });
    }
    writes
}

/// Appends `extra` to a freshly booted VM's system bundle and writes it alone
/// for Node. The guest's root is a tmpfs overlay that starts from the image on
/// every boot, so this runs once per boot; it skips the append when the bundle
/// already has them. Nothing happens when `extra` is empty.
pub async fn install_extra_ca_certs<D: Dial>(
    client: Option<&Client<D>>,
    extra: &[u8],
) -> io::Result<()> {
    if extra.is_empty() {
        return Ok(());
    }
    let Some(client) = client else {
        return Err(err("extra CA certificates: no guest client".to_string()));
    };
    let bundle = client
        .read_file(GUEST_CA_BUNDLE_PATH, MAX_GUEST_CA_BUNDLE_BYTES as i64 + 1)
        .await
        .map_err(|e| err(format!("extra CA certificates: read guest bundle: {e}")))?;
    if bundle.len() > MAX_GUEST_CA_BUNDLE_BYTES {
        return Err(err(format!(
            "extra CA certificates: guest bundle is larger than {MAX_GUEST_CA_BUNDLE_BYTES} bytes"
        )));
    }
    client
        .write_files(extra_ca_writes(&bundle, extra))
        .await
        .map_err(|e| err(format!("extra CA certificates: write guest bundle: {e}")))
}

/// Points tools that ignore the system bundle (or ship their own) at the extra
/// roots: Node (Claude Code, npm) at the extra roots alone, which it adds to
/// its own; Codex, Python requests (certifi), OpenSSL/Go/Rust/agy, Nix, curl,
/// and git at the merged system bundle.
pub fn apply_trust_env(extra_ca_certs: &[u8], env: &mut HashMap<String, String>) {
    if extra_ca_certs.is_empty() {
        return;
    }
    env.insert("NODE_EXTRA_CA_CERTS".into(), GUEST_EXTRA_CA_PATH.into());
    for k in [
        "CODEX_CA_CERTIFICATE",
        "REQUESTS_CA_BUNDLE",
        "SSL_CERT_FILE",
        "NIX_SSL_CERT_FILE",
        "CURL_CA_BUNDLE",
        "GIT_SSL_CAINFO",
    ] {
        env.insert(k.into(), GUEST_CA_BUNDLE_PATH.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_guest::{GuestFs, client};
    use std::sync::Arc;

    /// A structurally valid certificate: the DER shape `parse_certificate_der`
    /// checks, with `cn` in the subject so two differ.
    fn test_cert_der(cn: &str) -> Vec<u8> {
        fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
            let mut v = vec![tag];
            if body.len() < 0x80 {
                v.push(body.len() as u8);
            } else {
                v.extend([0x82, (body.len() >> 8) as u8, body.len() as u8]);
            }
            v.extend(body);
            v
        }
        let name = tlv(0x30, &tlv(0x31, &tlv(0x30, cn.as_bytes())));
        let mut tbs = tlv(0xa0, &tlv(0x02, &[2]));
        tbs.extend(tlv(0x02, &[1]));
        tbs.extend(tlv(0x30, &tlv(0x06, &[1, 2, 3])));
        tbs.extend(&name);
        tbs.extend(tlv(0x30, &tlv(0x17, b"250101000000Z")));
        tbs.extend(&name);
        tbs.extend(tlv(0x30, &tlv(0x03, &[0, 1, 2, 3])));
        let mut cert = tlv(0x30, &tbs);
        cert.extend(tlv(0x30, &tlv(0x06, &[1, 2, 3])));
        cert.extend(tlv(0x03, &[0, 9, 9, 9]));
        tlv(0x30, &cert)
    }

    fn pem(der: &[u8]) -> Vec<u8> {
        pem_encode("CERTIFICATE", der)
    }

    fn load_one(name: &str, file: &[u8]) -> io::Result<Option<Vec<u8>>> {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join(name);
        std::fs::write(&p, file).expect("write");
        load_extra_ca_certs(&[p.as_path()])
    }

    #[test]
    fn load_extra_ca_certs_cases() {
        let root_der = test_cert_der("Zscaler Root CA");
        let int_der = test_cert_der("Zscaler Intermediate");
        let root = pem(&root_der);
        let intermediate = pem(&int_der);
        let key = pem_encode("PRIVATE KEY", b"not really a key");
        let bad = pem_encode("CERTIFICATE", b"garbage");
        let cat = |parts: &[&[u8]]| parts.concat();

        let ok: Vec<(&str, &str, Vec<u8>, Vec<u8>)> = vec![
            (
                "bundle with comments",
                "ca.pem",
                cat(&[
                    b"# exported from Keychain\n",
                    &root,
                    b"\nsubject= Zscaler Intermediate\n",
                    &intermediate,
                ]),
                cat(&[&root, &intermediate]),
            ),
            (
                "PEM with CRLF",
                "ca.crt",
                String::from_utf8(root.clone())
                    .expect("utf8")
                    .replace('\n', "\r\n")
                    .into_bytes(),
                root.clone(),
            ),
            (
                "single DER certificate",
                "ca.cer",
                root_der.clone(),
                root.clone(),
            ),
            (
                "concatenated DER certificates",
                "ca.crt",
                cat(&[&root_der, &int_der]),
                cat(&[&root, &intermediate]),
            ),
        ];
        for (name, file_name, file, want) in ok {
            let got = load_one(file_name, &file).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(got.as_deref(), Some(want.as_slice()), "{name}");
        }
        let bad_cases: Vec<(&str, &str, Vec<u8>, &str)> = vec![
            (
                "private key PEM refused",
                "ca.pem",
                cat(&[&root, &key]),
                "\"PRIVATE KEY\" block",
            ),
            (
                "private key DER refused",
                "ca.cer",
                vec![0x30, 0x05, 0x02, 0x01, 0x00, 0x04, 0x00],
                "no PEM or DER certificate",
            ),
            (
                "no certificate",
                "ca.pem",
                b"not a pem file\n".to_vec(),
                "no PEM or DER certificate",
            ),
            ("unparsable certificate", "ca.pem", bad, "x509"),
        ];
        for (name, file_name, file, want) in bad_cases {
            let e = load_one(file_name, &file)
                .err()
                .unwrap_or_else(|| panic!("{name}: accepted"));
            assert!(e.to_string().contains(want), "{name}: {e}");
        }
        assert!(load_extra_ca_certs(&[Path::new("/nonexistent/missing.pem")]).is_err());
        assert_eq!(load_extra_ca_certs(&[]).expect("empty"), None);
    }

    #[test]
    fn load_extra_ca_certs_multiple_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (root, int, corp) = (
            test_cert_der("Zscaler Root CA"),
            test_cert_der("Zscaler Intermediate"),
            test_cert_der("Corp Root CA"),
        );
        let (pem_path, cer_path, crt_path) = (
            dir.path().join("zscaler.pem"),
            dir.path().join("intermediate.cer"),
            dir.path().join("corp.crt"),
        );
        std::fs::write(&pem_path, pem(&root)).expect("write");
        std::fs::write(&cer_path, &int).expect("write");
        // Duplicate root in the third file alongside a new DER cert; root appears once.
        std::fs::write(&crt_path, [root.clone(), corp.clone()].concat()).expect("write");
        let got = load_extra_ca_certs(&[&pem_path, &cer_path, &crt_path])
            .expect("load")
            .expect("some");
        assert_eq!(got, [pem(&root), pem(&int), pem(&corp)].concat());
        let bad = dir.path().join("bad.cer");
        std::fs::write(&bad, b"not a cert").expect("write");
        assert!(load_extra_ca_certs(&[&pem_path, &bad]).is_err());
    }

    const IMAGE_BUNDLE: &str = "-----BEGIN CERTIFICATE-----\nIMAGEROOT\n-----END CERTIFICATE-----"; // no trailing newline, on purpose

    #[tokio::test]
    async fn install_appends_once_and_writes_node_roots() {
        let extra = pem(&test_cert_der("Corp Root CA"));
        let fs = Arc::new(GuestFs::default());
        fs.files.lock().expect("lock").insert(
            GUEST_CA_BUNDLE_PATH.to_string(),
            IMAGE_BUNDLE.as_bytes().to_vec(),
        );
        let c = client(fs.clone());
        install_extra_ca_certs(Some(&c), &extra)
            .await
            .expect("install");
        let merged = fs.file(GUEST_CA_BUNDLE_PATH).expect("bundle");
        assert_eq!(merged, [IMAGE_BUNDLE.as_bytes(), b"\n", &extra].concat());
        assert_eq!(fs.file(GUEST_EXTRA_CA_PATH).expect("extra"), extra);
        // A repeat leaves the system bundle alone.
        install_extra_ca_certs(Some(&c), &extra)
            .await
            .expect("again");
        assert_eq!(fs.file(GUEST_CA_BUNDLE_PATH).expect("bundle"), merged);
        let writes = fs.writes.lock().expect("lock").clone();
        assert_eq!(writes[0].len(), 2);
        assert_eq!(writes[1], vec![GUEST_EXTRA_CA_PATH.to_string()]);
    }

    #[tokio::test]
    async fn install_reports_failures_and_skips_without_certs() {
        let fs = Arc::new(GuestFs::default());
        let c = client(fs.clone());
        install_extra_ca_certs(Some(&c), b"")
            .await
            .expect("no certs is a no-op");
        assert!(fs.writes.lock().expect("lock").is_empty());
        let e = install_extra_ca_certs(Some(&c), b"x")
            .await
            .expect_err("missing bundle");
        assert!(
            e.to_string()
                .starts_with("extra CA certificates: read guest bundle:"),
            "{e}"
        );
        let none = install_extra_ca_certs::<
            fn() -> std::future::Ready<io::Result<tokio::io::DuplexStream>>,
        >(None, b"x")
        .await;
        assert_eq!(
            none.expect_err("no client").to_string(),
            "extra CA certificates: no guest client"
        );
    }

    #[test]
    fn trust_env_points_tools_at_the_bundles() {
        let mut env = HashMap::new();
        apply_trust_env(b"", &mut env);
        assert!(env.is_empty(), "without extra roots the env is left alone");
        apply_trust_env(b"x", &mut env);
        assert_eq!(env["NODE_EXTRA_CA_CERTS"], GUEST_EXTRA_CA_PATH);
        for k in [
            "CODEX_CA_CERTIFICATE",
            "REQUESTS_CA_BUNDLE",
            "SSL_CERT_FILE",
            "NIX_SSL_CERT_FILE",
            "CURL_CA_BUNDLE",
            "GIT_SSL_CAINFO",
        ] {
            assert_eq!(env[k], GUEST_CA_BUNDLE_PATH, "{k}");
        }
        assert_eq!(env.len(), 7);
    }
}
