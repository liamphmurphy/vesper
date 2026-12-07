//! SHA-256 certificate pinning helpers for the Mac companion's self-signed TLS listener.

use sha2::{Digest, Sha256};
use std::fmt::Write as _;

/// Returns the lowercase 64-character hex SHA-256 digest of a DER-encoded X.509 certificate.
#[uniffi::export]
pub fn api_sha256_fingerprint_hex(der_bytes: Vec<u8>) -> String {
    let digest = Sha256::digest(&der_bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Constant-time comparison between a certificate's DER bytes and an expected hex SHA-256 pin.
#[uniffi::export]
pub fn api_tls_pin_matches(der_bytes: Vec<u8>, expected_hex: String) -> bool {
    let normalized = expected_hex.trim().to_ascii_lowercase();
    if normalized.len() != 64 {
        return false;
    }
    let actual = api_sha256_fingerprint_hex(der_bytes);
    let a = actual.as_bytes();
    let b = normalized.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vector_and_constant_time_pin_matching() {
        // Empty input SHA-256 standard vector
        assert_eq!(
            api_sha256_fingerprint_hex(Vec::new()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let der = b"vesper-test-cert-der".to_vec();
        let fp = api_sha256_fingerprint_hex(der.clone());
        assert_eq!(fp.len(), 64);
        assert!(api_tls_pin_matches(der.clone(), fp.clone()));
        assert!(api_tls_pin_matches(
            der.clone(),
            format!("  {} \n", fp.to_ascii_uppercase())
        ));
        assert!(!api_tls_pin_matches(b"other".to_vec(), fp.clone()));
        assert!(!api_tls_pin_matches(der.clone(), "short".to_string()));
        assert!(!api_tls_pin_matches(der, String::new()));
    }
}
