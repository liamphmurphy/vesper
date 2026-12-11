//! The companion HTTPS listener's self-signed certificate: `cert.pem` and
//! `key.pem` (SEC1 `EC PRIVATE KEY`) in the companion directory, reused until
//! it is within 30 days of expiry, with a lowercase hex SHA-256 DER
//! fingerprint the iPhone pins.
//!
//! Go returns a `*tls.Config` (MinVersion TLS 1.2); here the HTTP layer builds
//! its rustls config from [`TlsMaterial`] (rustls supports only TLS 1.2+).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, NaiveDateTime, Utc};
use p256::SecretKey;
use p256::elliptic_curve::Generate;
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use rand::TryRng;
use rand::rngs::SysRng;
use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose, SanType, SerialNumber,
};
use sha2::{Digest, Sha256};

const CERT_FILE: &str = "cert.pem";
const KEY_FILE: &str = "key.pem";
const DEFAULT_HOST: &str = "vesper-mac";
const RENEW_BEFORE_DAYS: i64 = 30;
const VALIDITY_DAYS: i64 = 10 * 365;

#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("create companion cert dir: {0}")]
    CreateDir(std::io::Error),
    #[error("generate companion key: {0}")]
    GenerateKey(String),
    #[error("create companion cert: {0}")]
    CreateCert(#[from] rcgen::Error),
    #[error("write companion cert: {0}")]
    WriteCert(std::io::Error),
    #[error("write companion key: {0}")]
    WriteKey(std::io::Error),
    #[error("parse companion key pair: {0}")]
    Parse(String),
}

/// The certificate and key for the companion listener.
#[derive(Clone)]
pub struct TlsMaterial {
    /// Leaf certificate DER (the fingerprinted bytes).
    pub cert_der: Vec<u8>,
    /// The private key as PKCS#8 DER (what rustls' `PrivatePkcs8KeyDer` takes).
    pub key_pkcs8_der: Vec<u8>,
    /// Lowercase hex SHA-256 of `cert_der`.
    pub fingerprint_sha256: String,
}

impl std::fmt::Debug for TlsMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsMaterial")
            .field("fingerprint_sha256", &self.fingerprint_sha256)
            .finish_non_exhaustive()
    }
}

/// Loads the persisted certificate from `dir`, or generates a new ECDSA P-256
/// self-signed one if none exists, it doesn't parse or match its key, or it
/// expires within 30 days. Blocking file I/O: call from `spawn_blocking` in
/// async contexts.
pub fn load_or_create_cert(dir: &Path, host_name: &str) -> Result<TlsMaterial, TlsError> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(TlsError::CreateDir)?;
    let cert_path = dir.join(CERT_FILE);
    let key_path = dir.join(KEY_FILE);
    if let Some(mat) = try_load_cert(&cert_path, &key_path, Utc::now()) {
        return Ok(mat);
    }

    let secret = SecretKey::try_generate_from_rng(&mut SysRng)
        .map_err(|e| TlsError::GenerateKey(format!("key: {e}")))?;
    let pkcs8_pem = secret
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|e| TlsError::GenerateKey(e.to_string()))?;
    let key_pair = KeyPair::from_pem(&pkcs8_pem)?;
    let mut serial = [0_u8; 16];
    SysRng
        .try_fill_bytes(&mut serial)
        .map_err(|e| TlsError::GenerateKey(format!("serial: {e}")))?;

    let host_name = if host_name.is_empty() {
        DEFAULT_HOST
    } else {
        host_name
    };
    let now = time::OffsetDateTime::now_utc();
    let mut params = CertificateParams::default();
    params.serial_number = Some(SerialNumber::from_slice(&serial));
    let mut dn = DistinguishedName::new();
    dn.push(DnType::OrganizationName, "Vesper Companion");
    dn.push(DnType::CommonName, host_name);
    params.distinguished_name = dn;
    params.not_before = now - time::Duration::minutes(5);
    params.not_after = now + time::Duration::days(VALIDITY_DAYS);
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.is_ca = IsCa::ExplicitNoCa;
    params.subject_alt_names = vec![
        SanType::DnsName("localhost".try_into()?),
        SanType::DnsName(host_name.try_into()?),
        SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        SanType::IpAddress(IpAddr::V6(Ipv6Addr::LOCALHOST)),
    ];
    let cert = params.self_signed(&key_pair)?;

    let key_pem = secret
        .to_sec1_pem(LineEnding::LF)
        .map_err(|e| TlsError::GenerateKey(e.to_string()))?;
    write_file(&cert_path, cert.pem().as_bytes(), 0o644).map_err(TlsError::WriteCert)?;
    write_file(&key_path, key_pem.as_bytes(), 0o600).map_err(TlsError::WriteKey)?;

    let key_der = secret
        .to_pkcs8_der()
        .map_err(|e| TlsError::Parse(e.to_string()))?;
    Ok(build_material(
        cert.der().to_vec(),
        key_der.as_bytes().to_vec(),
    ))
}

fn write_file(path: &Path, contents: &[u8], mode: u32) -> std::io::Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(path)?;
    f.write_all(contents)
}

fn build_material(cert_der: Vec<u8>, key_pkcs8_der: Vec<u8>) -> TlsMaterial {
    let fingerprint_sha256 = Sha256::digest(&cert_der)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    TlsMaterial {
        cert_der,
        key_pkcs8_der,
        fingerprint_sha256,
    }
}

/// Go: `tls.LoadX509KeyPair` (which also checks the key matches the cert)
/// plus the 30-day expiry check.
fn try_load_cert(cert_path: &Path, key_path: &Path, now: DateTime<Utc>) -> Option<TlsMaterial> {
    let cert_pem = fs::read_to_string(cert_path).ok()?;
    let key_pem = fs::read_to_string(key_path).ok()?;
    let cert_der = pem_block(&cert_pem, "CERTIFICATE")?;
    let secret = if let Some(der) = pem_block(&key_pem, "EC PRIVATE KEY") {
        SecretKey::from_sec1_der(&der).ok()?
    } else {
        SecretKey::from_pkcs8_der(&pem_block(&key_pem, "PRIVATE KEY")?).ok()?
    };
    let leaf = parse_leaf(&cert_der)?;
    let point = secret.public_key().to_sec1_point(false);
    if leaf.public_key != point.as_bytes() {
        return None;
    }
    if leaf.not_after - now < chrono::Duration::days(RENEW_BEFORE_DAYS) {
        return None;
    }
    let key_der = secret.to_pkcs8_der().ok()?;
    Some(build_material(cert_der, key_der.as_bytes().to_vec()))
}

/// Decodes the first PEM block with `label`.
fn pem_block(pem: &str, label: &str) -> Option<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = pem.find(&begin)? + begin.len();
    let stop = start + pem[start..].find(&end)?;
    let body: String = pem[start..stop]
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    STANDARD.decode(body).ok()
}

struct Leaf<'a> {
    not_after: DateTime<Utc>,
    /// The SubjectPublicKeyInfo key bits (an uncompressed EC point).
    public_key: &'a [u8],
}

/// Reads one DER TLV, returning (tag, contents, rest).
fn tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        let len = rest[..n]
            .iter()
            .fold(0_usize, |acc, &b| (acc << 8) | usize::from(b));
        (len, &rest[n..])
    };
    if rest.len() < len {
        return None;
    }
    Some((tag, &rest[..len], &rest[len..]))
}

fn expect(input: &[u8], want: u8) -> Option<(&[u8], &[u8])> {
    let (tag, body, rest) = tlv(input)?;
    (tag == want).then_some((body, rest))
}

const SEQUENCE: u8 = 0x30;

/// Walks Certificate → TBSCertificate to the validity and the public key.
fn parse_leaf(der: &[u8]) -> Option<Leaf<'_>> {
    let (cert, _) = expect(der, SEQUENCE)?;
    let (mut tbs, _) = expect(cert, SEQUENCE)?;
    if tbs.first() == Some(&0xa0) {
        tbs = tlv(tbs)?.2; // [0] version
    }
    let (_, tbs) = expect(tbs, 0x02)?; // serialNumber
    let (_, tbs) = expect(tbs, SEQUENCE)?; // signature algorithm
    let (_, tbs) = expect(tbs, SEQUENCE)?; // issuer
    let (validity, tbs) = expect(tbs, SEQUENCE)?;
    let (_, _, after) = tlv(validity)?; // notBefore
    let (tag, not_after, _) = tlv(after)?;
    let not_after = parse_time(tag, not_after)?;
    let (_, tbs) = expect(tbs, SEQUENCE)?; // subject
    let (spki, _) = expect(tbs, SEQUENCE)?;
    let (_, spki) = expect(spki, SEQUENCE)?; // algorithm
    let (bits, _) = expect(spki, 0x03)?;
    let (_unused, public_key) = bits.split_first()?;
    Some(Leaf {
        not_after,
        public_key,
    })
}

fn parse_time(tag: u8, body: &[u8]) -> Option<DateTime<Utc>> {
    let s = std::str::from_utf8(body).ok()?.strip_suffix('Z')?;
    let full = match tag {
        // UTCTime: YY < 50 is 20YY (RFC 5280 §4.1.2.5.1).
        0x17 => {
            let yy: u32 = s.get(..2)?.parse().ok()?;
            format!("{}{s}", if yy < 50 { "20" } else { "19" })
        }
        0x18 => s.to_owned(),
        _ => return None,
    };
    let naive = NaiveDateTime::parse_from_str(&full, "%Y%m%d%H%M%S").ok()?;
    Some(naive.and_utc())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_or_create_cert_persists_and_keeps_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let first = load_or_create_cert(dir.path(), "liam-mbp").unwrap();
        assert_eq!(first.fingerprint_sha256.len(), 64);
        assert!(
            first
                .fingerprint_sha256
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        let second = load_or_create_cert(dir.path(), "liam-mbp").unwrap();
        assert_eq!(
            second.fingerprint_sha256, first.fingerprint_sha256,
            "fingerprint changed across reloads"
        );

        let key = fs::read_to_string(dir.path().join(KEY_FILE)).unwrap();
        assert!(key.starts_with("-----BEGIN EC PRIVATE KEY-----\n"));
        use std::os::unix::fs::PermissionsExt;
        let mode = |f: &str| {
            fs::metadata(dir.path().join(f))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(KEY_FILE), 0o600);
        assert_eq!(mode(CERT_FILE), 0o644);
    }

    #[test]
    fn generated_cert_has_ten_year_validity_and_matching_key() {
        let dir = tempfile::tempdir().unwrap();
        let mat = load_or_create_cert(dir.path(), "").unwrap();
        let leaf = parse_leaf(&mat.cert_der).unwrap();
        let days = (leaf.not_after - Utc::now()).num_days();
        assert!(
            (VALIDITY_DAYS - 1..=VALIDITY_DAYS).contains(&days),
            "validity {days}d"
        );
        let secret = SecretKey::from_pkcs8_der(&mat.key_pkcs8_der).unwrap();
        assert_eq!(
            leaf.public_key,
            secret.public_key().to_sec1_point(false).as_bytes()
        );
    }

    #[test]
    fn near_expiry_or_mismatched_key_is_regenerated() {
        let dir = tempfile::tempdir().unwrap();
        let first = load_or_create_cert(dir.path(), "h").unwrap();
        let cert = dir.path().join(CERT_FILE);
        let key = dir.path().join(KEY_FILE);
        // 10 years minus 29 days from now is inside the renewal window.
        let later = Utc::now() + chrono::Duration::days(VALIDITY_DAYS - 29);
        assert!(try_load_cert(&cert, &key, later).is_none());
        assert!(try_load_cert(&cert, &key, Utc::now()).is_some());

        // Swap in another key: the pair no longer matches, so it regenerates.
        let other = SecretKey::try_generate_from_rng(&mut SysRng)
            .unwrap()
            .to_sec1_pem(LineEnding::LF)
            .unwrap();
        fs::write(&key, other.as_bytes()).unwrap();
        let second = load_or_create_cert(dir.path(), "h").unwrap();
        assert_ne!(second.fingerprint_sha256, first.fingerprint_sha256);
    }

    #[test]
    fn loads_pkcs8_keys_too() {
        let dir = tempfile::tempdir().unwrap();
        let first = load_or_create_cert(dir.path(), "h").unwrap();
        let secret = SecretKey::from_pkcs8_der(&first.key_pkcs8_der).unwrap();
        fs::write(
            dir.path().join(KEY_FILE),
            secret.to_pkcs8_pem(LineEnding::LF).unwrap().as_bytes(),
        )
        .unwrap();
        let again = load_or_create_cert(dir.path(), "h").unwrap();
        assert_eq!(again.fingerprint_sha256, first.fingerprint_sha256);
    }

    #[test]
    fn parses_utc_and_generalized_time() {
        let t = parse_time(0x17, b"491231235959Z").unwrap();
        assert_eq!(t.to_rfc3339(), "2049-12-31T23:59:59+00:00");
        let t = parse_time(0x17, b"991231235959Z").unwrap();
        assert_eq!(t.to_rfc3339(), "1999-12-31T23:59:59+00:00");
        let t = parse_time(0x18, b"20500101000000Z").unwrap();
        assert_eq!(t.to_rfc3339(), "2050-01-01T00:00:00+00:00");
    }
}
