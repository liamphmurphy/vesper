//! Owner-passphrase envelope that carries the source `SECRETS_KEY` to a target.
//!
//! The target publishes an ephemeral X25519 public key when a migration
//! session begins and keeps the private half in memory for that session only.
//! The source seals its key to it:
//!
//! ```text
//! shared  = X25519(source_ephemeral_secret, target_public)
//! pw      = Argon2id(passphrase, salt)            (64 MiB, t=3, p=1, 32 bytes)
//! key     = HKDF-SHA256(salt, ikm = shared || pw,
//!                       info = LABEL || source_public || target_public)
//! sealed  = AES-256-GCM(key, nonce, SECRETS_KEY,
//!                       aad = LABEL || source_public || target_public || fingerprint)
//! ```
//!
//! Opening needs the target's private key *and* the passphrase, so neither a
//! captured envelope nor a captured passphrase alone reveals the key. The
//! Argon2 parameters are fixed here rather than carried on the wire so a
//! tampered envelope can't downgrade them.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use hkdf::Hkdf;
use rand::TryRng;
use rand::rngs::SysRng;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use super::TransferError;
use super::handover::Handover;

/// Shortest owner passphrase either side accepts (in characters).
pub const MIN_PASSPHRASE_CHARS: usize = 12;

const VERSION: u8 = 1;
const LABEL: &[u8] = b"vesper migrate secrets envelope v1";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
/// Upper bound on the sealed key; a real `SECRETS_KEY` is 44 base64 chars.
const MAX_PLAINTEXT_BYTES: usize = 1024;
const ARGON_MEMORY_KIB: u32 = 64 * 1024;
const ARGON_TIME: u32 = 3;
const ARGON_THREADS: u32 = 1;

/// Why an envelope couldn't be sealed or opened. Opening deliberately doesn't
/// say whether the passphrase, the target key or the bytes were wrong.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EnvelopeError {
    #[error("the migration passphrase must be at least {MIN_PASSPHRASE_CHARS} characters")]
    PassphraseTooShort,
    #[error("malformed secrets envelope")]
    Malformed,
    #[error(
        "the secrets envelope could not be opened: wrong passphrase, wrong target key or tampered data"
    )]
    Open,
    #[error("secrets envelope: {0}")]
    Crypto(&'static str),
}

impl From<EnvelopeError> for TransferError {
    fn from(err: EnvelopeError) -> Self {
        TransferError::Message(err.to_string())
    }
}

/// Wire form sent from the source to the target. All fields are lowercase hex.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverEnvelope {
    pub version: u8,
    pub ephemeral_public_key_hex: String,
    pub salt_hex: String,
    pub nonce_hex: String,
    pub ciphertext_hex: String,
}

impl std::fmt::Debug for HandoverEnvelope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HandoverEnvelope { .. }")
    }
}

/// The target half of one migration session. Dropping it zeroizes the private
/// key.
pub struct EnvelopeKeypair {
    secret: StaticSecret,
    public: PublicKey,
}

impl std::fmt::Debug for EnvelopeKeypair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EnvelopeKeypair { .. }")
    }
}

fn random<const N: usize>() -> Result<[u8; N], EnvelopeError> {
    let mut out = [0u8; N];
    SysRng
        .try_fill_bytes(&mut out)
        .map_err(|_| EnvelopeError::Crypto("random source unavailable"))?;
    Ok(out)
}

fn check_passphrase(passphrase: &str) -> Result<&str, EnvelopeError> {
    let trimmed = passphrase.trim();
    if trimmed.chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(EnvelopeError::PassphraseTooShort);
    }
    Ok(trimmed)
}

fn derive_cipher(
    shared: &[u8; 32],
    passphrase: &str,
    salt: &[u8; SALT_LEN],
    source_public: &[u8; 32],
    target_public: &[u8; 32],
) -> Result<Aes256Gcm, EnvelopeError> {
    let params = Params::new(ARGON_MEMORY_KIB, ARGON_TIME, ARGON_THREADS, Some(KEY_LEN))
        .map_err(|_| EnvelopeError::Crypto("invalid kdf parameters"))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut ikm = Zeroizing::new([0u8; 64]);
    ikm[..32].copy_from_slice(shared);
    argon
        .hash_password_into(passphrase.as_bytes(), salt, &mut ikm[32..])
        .map_err(|_| EnvelopeError::Crypto("passphrase derivation failed"))?;
    let mut info = Vec::with_capacity(LABEL.len() + 64);
    info.extend_from_slice(LABEL);
    info.extend_from_slice(source_public);
    info.extend_from_slice(target_public);
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    Hkdf::<Sha256>::new(Some(salt), ikm.as_slice())
        .expand(&info, key.as_mut_slice())
        .map_err(|_| EnvelopeError::Crypto("key expansion failed"))?;
    Aes256Gcm::new_from_slice(key.as_slice())
        .map_err(|_| EnvelopeError::Crypto("invalid derived key"))
}

fn associated_data(
    source_public: &[u8; 32],
    target_public: &[u8; 32],
    fingerprint: &str,
) -> Vec<u8> {
    let mut aad = Vec::with_capacity(LABEL.len() + 64 + fingerprint.len());
    aad.extend_from_slice(LABEL);
    aad.extend_from_slice(source_public);
    aad.extend_from_slice(target_public);
    aad.extend_from_slice(fingerprint.as_bytes());
    aad
}

fn decode_array<const N: usize>(hex_str: &str) -> Result<[u8; N], EnvelopeError> {
    hex::decode(hex_str)
        .ok()
        .and_then(|v| <[u8; N]>::try_from(v).ok())
        .ok_or(EnvelopeError::Malformed)
}

/// Seals `secrets_key` to the target's published key and the owner passphrase.
/// `fingerprint` is bound into the ciphertext so it can't be swapped in transit.
pub fn seal(
    target_public_key_hex: &str,
    passphrase: &str,
    secrets_key: &str,
    fingerprint: &str,
) -> Result<HandoverEnvelope, EnvelopeError> {
    let passphrase = check_passphrase(passphrase)?;
    let target_bytes: [u8; 32] = decode_array(target_public_key_hex)?;
    let source_secret = StaticSecret::from(random::<32>()?);
    let source_bytes = PublicKey::from(&source_secret).to_bytes();
    let shared = source_secret.diffie_hellman(&PublicKey::from(target_bytes));
    if !shared.was_contributory() {
        return Err(EnvelopeError::Malformed);
    }
    let salt = random::<SALT_LEN>()?;
    let nonce = random::<NONCE_LEN>()?;
    let cipher = derive_cipher(
        shared.as_bytes(),
        passphrase,
        &salt,
        &source_bytes,
        &target_bytes,
    )?;
    let ciphertext = cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: secrets_key.trim().as_bytes(),
                aad: &associated_data(&source_bytes, &target_bytes, fingerprint),
            },
        )
        .map_err(|_| EnvelopeError::Crypto("encryption failed"))?;
    Ok(HandoverEnvelope {
        version: VERSION,
        ephemeral_public_key_hex: hex::encode(source_bytes),
        salt_hex: hex::encode(salt),
        nonce_hex: hex::encode(nonce),
        ciphertext_hex: hex::encode(ciphertext),
    })
}

impl EnvelopeKeypair {
    pub fn generate() -> Result<Self, EnvelopeError> {
        let secret = StaticSecret::from(random::<32>()?);
        let public = PublicKey::from(&secret);
        Ok(Self { secret, public })
    }

    pub fn public_key_hex(&self) -> String {
        hex::encode(self.public.as_bytes())
    }

    /// Opens `envelope` and proves the key against `fingerprint`.
    pub fn open(
        &self,
        envelope: &HandoverEnvelope,
        passphrase: &str,
        fingerprint: &str,
    ) -> Result<Handover, EnvelopeError> {
        let passphrase = check_passphrase(passphrase)?;
        if envelope.version != VERSION || envelope.ciphertext_hex.len() > MAX_PLAINTEXT_BYTES * 4 {
            return Err(EnvelopeError::Malformed);
        }
        let source_bytes: [u8; 32] = decode_array(&envelope.ephemeral_public_key_hex)?;
        let salt: [u8; SALT_LEN] = decode_array(&envelope.salt_hex)?;
        let nonce: [u8; NONCE_LEN] = decode_array(&envelope.nonce_hex)?;
        let ciphertext =
            hex::decode(&envelope.ciphertext_hex).map_err(|_| EnvelopeError::Malformed)?;
        let shared = self.secret.diffie_hellman(&PublicKey::from(source_bytes));
        if !shared.was_contributory() {
            return Err(EnvelopeError::Open);
        }
        let target_bytes = self.public.to_bytes();
        let cipher = derive_cipher(
            shared.as_bytes(),
            passphrase,
            &salt,
            &source_bytes,
            &target_bytes,
        )?;
        let plain = Zeroizing::new(
            cipher
                .decrypt(
                    &Nonce::from(nonce),
                    Payload {
                        msg: &ciphertext,
                        aad: &associated_data(&source_bytes, &target_bytes, fingerprint),
                    },
                )
                .map_err(|_| EnvelopeError::Open)?,
        );
        let key = std::str::from_utf8(&plain).map_err(|_| EnvelopeError::Open)?;
        Handover::new(key, fingerprint).map_err(|_| EnvelopeError::Open)
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    use super::*;
    use crate::transfer::key_fingerprint;

    const PASS: &str = "correct horse battery";

    fn source_key() -> String {
        STANDARD.encode([7u8; 32])
    }

    #[test]
    fn round_trip_proves_the_key_against_the_fingerprint() {
        let key = source_key();
        let fp = key_fingerprint(&key);
        let target = EnvelopeKeypair::generate().unwrap();
        let env = seal(&target.public_key_hex(), PASS, &key, &fp).unwrap();
        let handover = target.open(&env, PASS, &fp).unwrap();
        assert!(handover.matches(&fp));
        assert!(!format!("{env:?}{handover:?}").contains(&key));
    }

    #[test]
    fn wrong_or_short_passphrase_fails_closed() {
        let key = source_key();
        let fp = key_fingerprint(&key);
        let target = EnvelopeKeypair::generate().unwrap();
        let env = seal(&target.public_key_hex(), PASS, &key, &fp).unwrap();
        assert_eq!(
            target
                .open(&env, "another long passphrase", &fp)
                .unwrap_err(),
            EnvelopeError::Open
        );
        assert_eq!(
            target.open(&env, "short", &fp).unwrap_err(),
            EnvelopeError::PassphraseTooShort
        );
        assert_eq!(
            seal(&target.public_key_hex(), "short", &key, &fp).unwrap_err(),
            EnvelopeError::PassphraseTooShort
        );
    }

    #[test]
    fn tampering_with_any_field_or_the_fingerprint_is_rejected() {
        let key = source_key();
        let fp = key_fingerprint(&key);
        let target = EnvelopeKeypair::generate().unwrap();
        let env = seal(&target.public_key_hex(), PASS, &key, &fp).unwrap();

        let flip = |s: &str| {
            let mut b = hex::decode(s).unwrap();
            b[0] ^= 1;
            hex::encode(b)
        };
        let mut bad = env.clone();
        bad.ciphertext_hex = flip(&env.ciphertext_hex);
        assert_eq!(
            target.open(&bad, PASS, &fp).unwrap_err(),
            EnvelopeError::Open
        );
        let mut bad = env.clone();
        bad.salt_hex = flip(&env.salt_hex);
        assert_eq!(
            target.open(&bad, PASS, &fp).unwrap_err(),
            EnvelopeError::Open
        );
        let mut bad = env.clone();
        bad.nonce_hex = flip(&env.nonce_hex);
        assert_eq!(
            target.open(&bad, PASS, &fp).unwrap_err(),
            EnvelopeError::Open
        );
        let mut bad = env.clone();
        bad.ephemeral_public_key_hex = flip(&env.ephemeral_public_key_hex);
        assert_eq!(
            target.open(&bad, PASS, &fp).unwrap_err(),
            EnvelopeError::Open
        );
        let mut bad = env.clone();
        bad.ciphertext_hex.truncate(8);
        assert_eq!(
            target.open(&bad, PASS, &fp).unwrap_err(),
            EnvelopeError::Open
        );
        let mut bad = env.clone();
        bad.ciphertext_hex.push('z');
        assert_eq!(
            target.open(&bad, PASS, &fp).unwrap_err(),
            EnvelopeError::Malformed
        );
        let mut bad = env.clone();
        bad.version = 2;
        assert_eq!(
            target.open(&bad, PASS, &fp).unwrap_err(),
            EnvelopeError::Malformed
        );
        assert_eq!(
            target
                .open(&env, PASS, "0".repeat(32).as_str())
                .unwrap_err(),
            EnvelopeError::Open
        );
    }

    #[test]
    fn another_targets_keypair_cannot_open_the_envelope() {
        let key = source_key();
        let fp = key_fingerprint(&key);
        let target = EnvelopeKeypair::generate().unwrap();
        let other = EnvelopeKeypair::generate().unwrap();
        let env = seal(&target.public_key_hex(), PASS, &key, &fp).unwrap();
        assert_eq!(
            other.open(&env, PASS, &fp).unwrap_err(),
            EnvelopeError::Open
        );
    }

    #[test]
    fn a_key_that_does_not_match_the_fingerprint_is_refused() {
        let key = source_key();
        let target = EnvelopeKeypair::generate().unwrap();
        let wrong_fp = key_fingerprint(&STANDARD.encode([9u8; 32]));
        let env = seal(&target.public_key_hex(), PASS, &key, &wrong_fp).unwrap();
        assert_eq!(
            target.open(&env, PASS, &wrong_fp).unwrap_err(),
            EnvelopeError::Open
        );
    }

    #[test]
    fn low_order_public_keys_are_rejected() {
        let key = source_key();
        let fp = key_fingerprint(&key);
        let zero = hex::encode([0u8; 32]);
        assert_eq!(
            seal(&zero, PASS, &key, &fp).unwrap_err(),
            EnvelopeError::Malformed
        );
    }
}
