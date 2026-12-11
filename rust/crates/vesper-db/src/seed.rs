//! The first workspace on a fresh install, ported from the non-demo path of
//! `server/internal/seed` (`seed.Run` with `Demo: false`): one workspace, one
//! local user and that user's built-in "Assistant" persona. The Northwind
//! demo (`SEED=true`) arrives with Phase 2; asking for it here is an error.
//!
//! Password hashing lives in vesper-core, which this crate doesn't depend
//! on, so the caller passes the hash function in.

use rand::TryRng as _;
use rand::rngs::SysRng;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{Error, Result};

/// What to seed (Go's `seed.Options`, minus the demo's artifact service).
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `SEED=true`: the demo workspace, not ported yet.
    pub demo: bool,
    /// The local user's name; empty means "Local user", as in Go.
    pub user_name: String,
    /// The local user's email; empty means "me@localhost", as in Go.
    pub user_email: String,
}

/// Seeds only when the database has no workspace yet; returns whether it
/// created one. `hash_password` hashes the random password the user is
/// created with (nobody knows it: the owner picks a real one at setup).
pub async fn run<F, E>(pool: &PgPool, opts: &Options, hash_password: F) -> Result<bool>
where
    F: FnOnce(&str) -> std::result::Result<String, E>,
    E: std::fmt::Display,
{
    if crate::identity::count_workspaces(pool).await? > 0 {
        return Ok(false);
    }
    if opts.demo {
        return Err(Error::Seed(
            "the demo workspace (SEED=true) isn't in the Rust server yet: demo seed data arrives with Phase 2; unset SEED or use the Go server".to_owned(),
        ));
    }
    let name = if opts.user_name.is_empty() {
        "Local user"
    } else {
        &opts.user_name
    };
    let email = if opts.user_email.is_empty() {
        "me@localhost"
    } else {
        &opts.user_email
    };
    let mut secret = [0u8; 24];
    SysRng
        .try_fill_bytes(&mut secret)
        .map_err(|e| Error::Seed(format!("random password: {e}")))?;
    let hash = hash_password(&hex::encode(secret)).map_err(|e| Error::Seed(e.to_string()))?;

    let mut tx = pool.begin().await?;
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (name, slug) VALUES ('My workspace', 'default') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, email, initials, role_title, avatar_color, password_hash) \
         VALUES ($1, $2, $3, $4, '', NULL, $5) RETURNING id",
    )
    .bind(ws)
    .bind(name)
    .bind(email)
    .bind(initials(name))
    .bind(&hash)
    .fetch_one(&mut *tx)
    .await?;
    // personas.SeedDefault: every person starts with the built-in "Assistant".
    sqlx::query(
        "INSERT INTO personas (workspace_id, user_id, name, is_default, \
             can_code, can_generate_images, can_create_personas, can_create_svgs, \
             can_create_workflows, can_create_connectors) \
         VALUES ($1, $2, 'Assistant', true, true, true, true, true, true, true) \
         ON CONFLICT DO NOTHING",
    )
    .bind(ws)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// The first letter of each word, upper-cased, keeping the first and last
/// when there are more than two. Go slices bytes here; this takes whole
/// characters, which is the same for ASCII names and avoids splitting a
/// multi-byte first letter.
fn initials(name: &str) -> String {
    let letters: Vec<char> = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_uppercase)
        .collect();
    match letters.as_slice() {
        [first, .., last] if letters.len() > 2 => [*first, *last].iter().collect(),
        _ => letters.iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::initials;

    #[test]
    fn initials_match_go_for_ascii_names() {
        assert_eq!(initials("Local user"), "LU");
        assert_eq!(initials("Liam"), "L");
        assert_eq!(initials("ada augusta king lovelace"), "AL");
        assert_eq!(initials("  "), "");
    }
}
