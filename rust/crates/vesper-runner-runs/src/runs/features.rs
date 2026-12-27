//! A workspace's optional features (Settings → Workspace → Features): which are on, and
//! turning one on or off. The catalog and what "off" removes are in
//! [`vesper_harness::agentdef::OptionalFeature`]; a chat learns the
//! workspace's choice through [`super::chat::ChatCaps::features_off`] on its
//! next message.

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::OptionalFeature;

use super::Service;
use crate::store::runner::{set_workspace_feature_enabled, workspace_enabled_features};

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// The stored keys as features, in catalog order. A key this build doesn't
/// know (a newer Vesper's) is skipped.
fn from_keys(keys: &[String]) -> Vec<OptionalFeature> {
    OptionalFeature::ALL
        .into_iter()
        .filter(|f| keys.iter().any(|k| k == f.key()))
        .collect()
}

/// The optional features workspace `ws` has off, for a chat's capabilities.
pub(crate) async fn workspace_features_off(
    conn: &mut PgConnection,
    ws: Uuid,
) -> Result<Vec<OptionalFeature>, AppError> {
    let keys = workspace_enabled_features(&mut *conn, ws)
        .await
        .map_err(db)?
        .unwrap_or_default();
    let on = from_keys(&keys);
    Ok(OptionalFeature::ALL
        .into_iter()
        .filter(|f| !on.contains(f))
        .collect())
}

impl Service {
    /// The optional features workspace `ws` has on.
    pub async fn workspace_features(&self, ws: Uuid) -> Result<Vec<OptionalFeature>, AppError> {
        let keys = workspace_enabled_features(&self.pool, ws)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        Ok(from_keys(&keys))
    }

    /// Turns feature `key` on or off for workspace `ws` and returns what is
    /// on now. An unknown key is not found: it names no feature.
    pub async fn set_workspace_feature(
        &self,
        ws: Uuid,
        key: &str,
        enabled: bool,
    ) -> Result<Vec<OptionalFeature>, AppError> {
        let feature = OptionalFeature::parse(key).ok_or_else(AppError::not_found)?;
        let keys = set_workspace_feature_enabled(&self.pool, ws, feature.key(), enabled)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        Ok(from_keys(&keys))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_keys_read_in_catalog_order_and_skip_unknown_ones() {
        let keys = ["evals", "slides", "reader"].map(String::from);
        assert_eq!(
            from_keys(&keys),
            [OptionalFeature::Reader, OptionalFeature::Evals]
        );
    }
}
