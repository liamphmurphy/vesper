//! Re-seal imported credentials before the COPY transaction becomes visible.
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::secrets::SecretBox;

use super::{TransferError, key_fingerprint};

/// Only a key proven against the source fingerprint can bypass the same-key check.
#[derive(Debug)]
pub struct Handover {
    source: SecretBox,
    fingerprint: String,
}

impl Handover {
    pub fn new(key: &str, fingerprint: &str) -> Result<Self, TransferError> {
        let source = SecretBox::new(key)
            .ok()
            .flatten()
            .filter(|_| key_fingerprint(key) == fingerprint)
            .ok_or_else(|| TransferError::Message("invalid source key or fingerprint".into()))?;
        Ok(Self {
            source,
            fingerprint: fingerprint.into(),
        })
    }

    pub(super) fn matches(&self, fingerprint: &str) -> bool {
        self.fingerprint == fingerprint
    }
}

enum Storage {
    Pair(&'static str, &'static str),
    Packed(&'static str, &'static [u8]),
}

use Storage::{Packed, Pair};

// SQL expressions here are constants, never identifiers from the archive.
// Match the original SecretBox AAD and the two length-prefixed wire formats.
const FIELDS: &[(&str, &str, Storage, &str)] = &[
    (
        "secrets",
        "name",
        Pair("nonce", "ciphertext"),
        "DELETE FROM secrets",
    ),
    (
        "user_secrets",
        "'user-secret:' || id",
        Pair("nonce", "ciphertext"),
        "DELETE FROM user_secrets",
    ),
    (
        "apns_configs",
        "'apns_p8'::text",
        Pair("nonce", "ciphertext"),
        "DELETE FROM apns_configs",
    ),
    (
        "connectors",
        "'connector:' || id",
        Pair("cred_nonce", "cred_ciphertext"),
        "UPDATE connectors SET cred_nonce=NULL, cred_ciphertext=NULL",
    ),
    (
        "media_provider_configs",
        "'media-provider:' || provider_id",
        Pair("secret_nonce", "secret_ciphertext"),
        "UPDATE media_provider_configs SET secret_nonce=NULL, secret_ciphertext=NULL",
    ),
    (
        "db_studio_connections",
        "'db-conn:' || id",
        Pair("dsn_nonce", "dsn_ciphertext"),
        "UPDATE db_studio_connections SET dsn_nonce=NULL, dsn_ciphertext=NULL",
    ),
    (
        "mail_accounts",
        "'mail:account:' || user_id",
        Pair("password_nonce", "password_ciphertext"),
        "UPDATE mail_accounts SET enabled=false, password_nonce=''::bytea, password_ciphertext=''::bytea",
    ),
    (
        "calendar_sources",
        "'calendar:source:' || user_id",
        Packed("password_enc", &[1]),
        "UPDATE calendar_sources SET password_enc=NULL",
    ),
    (
        "local_model_providers",
        "'local_model_provider:' || id",
        Packed("api_key_enc", &[]),
        "UPDATE local_model_providers SET api_key_enc=NULL",
    ),
];

pub(super) async fn transform(
    conn: &mut PgConnection,
    imported: &[&super::Table],
    keys: Option<(&Handover, &SecretBox)>,
) -> Result<(), TransferError> {
    for &(table, scope, ref storage, clear) in FIELDS {
        if !imported.iter().any(|t| t.name == table) {
            continue;
        }
        let Some((handover, target)) = keys else {
            sqlx::query(clear).execute(&mut *conn).await?;
            continue;
        };
        let invalid = || TransferError::Message(format!("cannot re-encrypt {table} credentials"));
        let (columns, set) = match storage {
            Pair(n, c) => (format!("{n}, {c}"), format!("{n}=$2, {c}=$3")),
            Packed(col, _) => (format!("NULL::bytea, {col}"), format!("{col}=$2")),
        };
        // The importing transaction owns the tables exclusively. A ctid remains
        // valid until that row's UPDATE, including for composite primary keys.
        let select = format!("SELECT ctid::text, workspace_id, {scope}, {columns} FROM {table}");
        let update = format!("UPDATE {table} SET {set} WHERE ctid=$1::tid");
        type Row = (String, Uuid, String, Option<Vec<u8>>, Option<Vec<u8>>);
        let rows = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(select))
            .fetch_all(&mut *conn)
            .await?;
        for (id, ws, name, nonce, cipher) in rows {
            if nonce.is_none() && cipher.is_none() {
                continue;
            }
            let data = cipher.as_deref().ok_or_else(invalid)?;
            if data.is_empty() && nonce.as_deref().is_none_or(<[u8]>::is_empty) {
                continue;
            }
            let (n, c) = match storage {
                Pair(..) => (nonce.as_deref().ok_or_else(invalid)?, data),
                Packed(_, prefix) => {
                    let (&len, rest) = data
                        .strip_prefix(*prefix)
                        .and_then(|p| p.split_first())
                        .ok_or_else(invalid)?;
                    rest.split_at_checked(usize::from(len))
                        .ok_or_else(invalid)?
                }
            };
            let mut plain = handover
                .source
                .open(ws, &name, n, c)
                .map_err(|_| invalid())?;
            let sealed = target.seal(ws, &name, &plain);
            plain.fill(0);
            let sealed = sealed.map_err(|_| invalid())?;
            let query = sqlx::query(sqlx::AssertSqlSafe(update.as_str())).bind(id);
            let query = match storage {
                Pair(..) => query.bind(sealed.nonce).bind(sealed.ciphertext),
                Packed(_, prefix) => {
                    let mut bytes = prefix.to_vec();
                    bytes.push(u8::try_from(sealed.nonce.len()).map_err(|_| invalid())?);
                    bytes.extend(sealed.nonce);
                    bytes.extend(sealed.ciphertext);
                    query.bind(bytes)
                }
            };
            if query.execute(&mut *conn).await?.rows_affected() != 1 {
                return Err(invalid());
            }
        }
    }
    Ok(())
}
