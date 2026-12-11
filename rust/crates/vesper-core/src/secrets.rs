//! Secret encryption at rest, ported from `server/internal/secrets`.
//!
//! Only [`SecretBox`] (Go `secrets.Box`) and the "no key" error are ported in
//! Phase 0. The DB-backed `Service` (`Set`, `Replace`, `Reveal`, SSH key
//! normalization) needs the store and lands with `vesper-db`.
//!
//! Ciphertexts are byte-compatible with Go: AES-256-GCM with a random 12-byte
//! nonce, the 16-byte tag appended to the ciphertext, and additional data
//! `"<workspace uuid>|workspace|<name>"`, so a value sealed by either binary
//! opens in the other.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use rand::TryRng;
use rand::rngs::{SysError, SysRng};
use uuid::Uuid;

/// AES-GCM's standard nonce length, the only one Go's `cipher.NewGCM` uses.
const NONCE_LEN: usize = 12;

/// Go's `base64.StdEncoding` decoder: padding required, non-zero trailing
/// bits tolerated.
const GO_STD_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
);

#[derive(Debug, thiserror::Error)]
pub enum SecretsError {
    /// `SECRETS_KEY` isn't configured, so secrets can't be stored or read.
    #[error("secrets: SECRETS_KEY is not set")]
    NoKey,
    #[error("secrets: SECRETS_KEY must be 32 bytes, base64 (openssl rand -base64 32)")]
    BadKey,
    /// Wrong key, wrong identity, or a tampered row. The value's name is
    /// safe to report; the value is not.
    #[error("secrets: {name} can't be decrypted (wrong SECRETS_KEY, or the row was tampered with)")]
    Decrypt { name: String },
    #[error("secrets: encrypt {name}")]
    Encrypt { name: String },
    #[error("secrets: read random nonce: {0}")]
    Random(#[from] SysError),
}

/// Seals values with one AES-256-GCM key (Go `secrets.Box`).
pub struct SecretBox {
    aead: Aes256Gcm,
}

impl std::fmt::Debug for SecretBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretBox { .. }")
    }
}

/// A sealed value as stored in the database (`nonce`, `ciphertext` columns).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    pub nonce: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

impl SecretBox {
    /// Parses a base64 32-byte key (`openssl rand -base64 32`). A blank key
    /// returns `Ok(None)`: storing secrets is then refused with
    /// [`SecretsError::NoKey`].
    pub fn new(b64: &str) -> Result<Option<Self>, SecretsError> {
        let trimmed = b64.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        // Go's decoder skips line breaks anywhere in the input.
        let compact: String = trimmed
            .chars()
            .filter(|c| !matches!(c, '\r' | '\n'))
            .collect();
        let key = GO_STD_BASE64
            .decode(compact)
            .map_err(|_| SecretsError::BadKey)?;
        let aead = Aes256Gcm::new_from_slice(&key).map_err(|_| SecretsError::BadKey)?;
        Ok(Some(Self { aead }))
    }

    /// Encrypts `plaintext` bound to `scope` in workspace `ws`, for tables
    /// that hold their own ciphertext (Go `Box.Seal`).
    pub fn seal(&self, ws: Uuid, scope: &str, plaintext: &[u8]) -> Result<Sealed, SecretsError> {
        let mut nonce = [0u8; NONCE_LEN];
        SysRng.try_fill_bytes(&mut nonce)?;
        let aad = aad(ws, scope);
        let ciphertext = self
            .aead
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: &aad,
                },
            )
            .map_err(|_| SecretsError::Encrypt {
                name: scope.to_owned(),
            })?;
        Ok(Sealed {
            nonce: nonce.to_vec(),
            ciphertext,
        })
    }

    /// Decrypts what [`SecretBox::seal`] (or Go's `Box.Seal`) produced for
    /// the same workspace and scope.
    pub fn open(
        &self,
        ws: Uuid,
        scope: &str,
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, SecretsError> {
        let err = || SecretsError::Decrypt {
            name: scope.to_owned(),
        };
        // Go's GCM panics on a wrong-length nonce; a tampered row is a
        // decryption failure here instead.
        if nonce.len() != NONCE_LEN {
            return Err(err());
        }
        let nonce = Nonce::try_from(nonce).map_err(|_| err())?;
        let aad = aad(ws, scope);
        self.aead
            .decrypt(
                &nonce,
                Payload {
                    msg: ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| err())
    }
}

/// Binds a ciphertext to the secret's identity, so a value can't be moved to
/// another name or workspace by editing rows in the database.
fn aad(ws: Uuid, name: &str) -> Vec<u8> {
    format!("{}|workspace|{name}", ws.hyphenated()).into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random_key() -> String {
        let mut key = [0u8; 32];
        SysRng.try_fill_bytes(&mut key).unwrap();
        base64::engine::general_purpose::STANDARD.encode(key)
    }

    fn b64(s: &str) -> Vec<u8> {
        base64::engine::general_purpose::STANDARD
            .decode(s)
            .unwrap_or_default()
    }

    fn some_box(key: &str) -> SecretBox {
        match SecretBox::new(key) {
            Ok(Some(b)) => b,
            other => panic!("SecretBox::new: {other:?}"),
        }
    }

    // Produced by Go's secrets.Box.Seal with this key, workspace and scope.
    const GO_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";
    const GO_WS: &str = "0192f3a4-5b6c-7d8e-9f01-23456789abcd";
    const GO_SCOPE: &str = "github:oauth";
    const GO_NONCE: &str = "Eto61CedV6GxG9vp";
    const GO_CT: &str = "0kh+drp2O32xUoBXXeexvGd2dOUTR7BVJz50w1h3P9I=";

    #[test]
    fn opens_ciphertext_sealed_by_go() {
        let b = some_box(GO_KEY);
        let ws = Uuid::parse_str(GO_WS).unwrap_or_default();
        let pt = b.open(ws, GO_SCOPE, &b64(GO_NONCE), &b64(GO_CT));
        assert_eq!(pt.ok().as_deref(), Some(&b"ghp_golden-token"[..]));
    }

    #[test]
    fn sealing_with_go_nonce_reproduces_go_ciphertext() {
        // Same key, nonce, AAD and plaintext must give Go's exact bytes.
        let b = some_box(GO_KEY);
        let ws = Uuid::parse_str(GO_WS).unwrap_or_default();
        let aad = aad(ws, GO_SCOPE);
        let nonce = Nonce::try_from(b64(GO_NONCE).as_slice()).unwrap();
        let ct = b.aead.encrypt(
            &nonce,
            Payload {
                msg: b"ghp_golden-token",
                aad: &aad,
            },
        );
        assert_eq!(ct.ok(), Some(b64(GO_CT)));
    }

    #[test]
    fn box_binds_identity() {
        let b = some_box(&random_key());
        let (ws, other_ws) = (Uuid::new_v4(), Uuid::new_v4());
        let sealed = match b.seal(ws, "git:pat", b"ghp_secret") {
            Ok(s) => s,
            Err(e) => panic!("seal: {e}"),
        };
        let open = |b: &SecretBox, ws, name| b.open(ws, name, &sealed.nonce, &sealed.ciphertext);
        assert_eq!(
            open(&b, ws, "git:pat").ok().as_deref(),
            Some(&b"ghp_secret"[..])
        );
        assert!(
            open(&b, ws, "deploy:staging").is_err(),
            "moved to another name"
        );
        assert!(
            open(&b, other_ws, "git:pat").is_err(),
            "moved to another workspace"
        );
        assert!(
            open(&some_box(&random_key()), ws, "git:pat").is_err(),
            "wrong key"
        );
        match open(&b, ws, "deploy:staging") {
            Err(e) => assert_eq!(
                e.to_string(),
                "secrets: deploy:staging can't be decrypted (wrong SECRETS_KEY, or the row was tampered with)"
            ),
            Ok(_) => panic!("decrypted"),
        }
    }

    #[test]
    fn tampered_nonce_length_is_an_error_not_a_panic() {
        let b = some_box(GO_KEY);
        let ws = Uuid::parse_str(GO_WS).unwrap_or_default();
        assert!(b.open(ws, GO_SCOPE, b"short", &b64(GO_CT)).is_err());
        assert!(b.open(ws, GO_SCOPE, &b64(GO_NONCE), b"tiny").is_err());
    }

    #[test]
    fn key_parsing() {
        assert!(matches!(
            SecretBox::new("dG9vIHNob3J0"),
            Err(SecretsError::BadKey)
        ));
        assert!(matches!(
            SecretBox::new("not base64!"),
            Err(SecretsError::BadKey)
        ));
        // Unpadded: Go's StdEncoding requires padding.
        assert!(matches!(
            SecretBox::new(GO_KEY.trim_end_matches('=')),
            Err(SecretsError::BadKey)
        ));
        assert!(matches!(SecretBox::new(""), Ok(None)));
        assert!(matches!(SecretBox::new("  \n"), Ok(None)));
        assert!(matches!(
            SecretBox::new(&format!(" {GO_KEY}\n")),
            Ok(Some(_))
        ));
    }
}
