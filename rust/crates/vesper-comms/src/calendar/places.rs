//! Saved places: a user's home, work, favorites, and dated stays.
//! Ported from `server/internal/calendar/places.go`.

use chrono::NaiveDate;
use serde::Deserialize;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::SavedPlace;

use super::service::{Service, db_err};

const PLACE_COLUMNS: &str = "id, workspace_id, user_id, label, kind, location_title, address, \
    lat, lng, active_from, active_to, notes, created_at, updated_at";

/// Creates or updates a saved place. `active_from`/`active_to` are `YYYY-MM-DD`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UpsertSavedPlaceInput {
    pub id: Option<Uuid>,
    pub label: String,
    pub kind: String,
    pub location_title: String,
    pub address: String,
    pub lat: f64,
    pub lng: f64,
    pub active_from: Option<String>,
    pub active_to: Option<String>,
    pub notes: String,
}

fn normalize_place_kind(kind: &str) -> Result<String, AppError> {
    let k = kind.trim().to_lowercase();
    if k.is_empty() {
        return Ok("saved".to_owned());
    }
    match k.as_str() {
        "home" | "work" | "saved" | "stay" => Ok(k),
        _ => Err(AppError::invalid(
            "kind",
            "must be one of home, work, saved, stay",
        )),
    }
}

fn parse_optional_date(field: &str, raw: Option<&str>) -> Result<Option<NaiveDate>, AppError> {
    let Some(raw) = raw else { return Ok(None) };
    let s = raw.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let bytes = s.as_bytes();
    let shaped = s.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    shaped
        .then(|| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .flatten()
        .map(Some)
        .ok_or_else(|| AppError::invalid(field, "must be YYYY-MM-DD"))
}

fn validate_coords(lat: f64, lng: f64) -> Result<(), AppError> {
    if !(-90.0..=90.0).contains(&lat) {
        return Err(AppError::invalid("lat", "must be between -90 and 90"));
    }
    if !(-180.0..=180.0).contains(&lng) {
        return Err(AppError::invalid("lng", "must be between -180 and 180"));
    }
    Ok(())
}

impl Service {
    /// Returns the user's saved places ordered by kind (home, work, stay,
    /// saved) then label; with `kind` set, only that kind.
    pub async fn list_saved_places(
        &self,
        ws: Uuid,
        user: Uuid,
        kind: &str,
    ) -> Result<Vec<SavedPlace>, AppError> {
        let k = kind.trim().to_lowercase();
        if !k.is_empty() {
            normalize_place_kind(&k)?;
            return sqlx::query_as::<_, SavedPlace>(sqlx::AssertSqlSafe(format!(
                "SELECT {PLACE_COLUMNS}
			FROM saved_places
			WHERE workspace_id = $1 AND user_id = $2 AND kind = $3
			ORDER BY active_from DESC NULLS LAST, label ASC"
            )))
            .bind(ws)
            .bind(user)
            .bind(k)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err);
        }
        sqlx::query_as::<_, SavedPlace>(sqlx::AssertSqlSafe(format!(
            "SELECT {PLACE_COLUMNS}
			FROM saved_places
			WHERE workspace_id = $1 AND user_id = $2
			ORDER BY
				CASE kind
					WHEN 'home' THEN 0
					WHEN 'work' THEN 1
					WHEN 'stay' THEN 2
					ELSE 3
				END,
				active_from DESC NULLS LAST,
				label ASC"
        )))
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }

    /// Creates or updates a saved place. For kind `home` without an explicit
    /// ID, it updates the existing home record if one exists so the user has a
    /// single Home anchor.
    pub async fn upsert_saved_place(
        &self,
        ws: Uuid,
        user: Uuid,
        input: UpsertSavedPlaceInput,
    ) -> Result<SavedPlace, AppError> {
        let mut label = input.label.trim().to_owned();
        let kind = normalize_place_kind(&input.kind)?;
        if label.is_empty() {
            match kind.as_str() {
                "home" => label = "Home".to_owned(),
                "work" => label = "Work".to_owned(),
                _ => return Err(AppError::invalid("label", "is required")),
            }
        }
        validate_coords(input.lat, input.lng)?;
        let active_from = parse_optional_date("active_from", input.active_from.as_deref())?;
        let active_to = parse_optional_date("active_to", input.active_to.as_deref())?;
        if let (Some(from), Some(to)) = (active_from, active_to)
            && to < from
        {
            return Err(AppError::invalid(
                "active_to",
                "must not be before active_from",
            ));
        }

        let loc_title = input.location_title.trim();
        let address = input.address.trim();
        let notes = input.notes.trim();

        let mut target_id = input.id.filter(|id| !id.is_nil());
        if target_id.is_none() && kind == "home" {
            target_id = sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM saved_places
			WHERE workspace_id = $1 AND user_id = $2 AND kind = 'home'
			ORDER BY created_at ASC LIMIT 1",
            )
            .bind(ws)
            .bind(user)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?;
        }

        if let Some(target) = target_id {
            return sqlx::query_as::<_, SavedPlace>(sqlx::AssertSqlSafe(format!(
                "UPDATE saved_places
			SET label = $4, kind = $5, location_title = $6, address = $7,
			    lat = $8, lng = $9, active_from = $10, active_to = $11,
			    notes = $12, updated_at = now()
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING {PLACE_COLUMNS}"
            )))
            .bind(target)
            .bind(ws)
            .bind(user)
            .bind(&label)
            .bind(&kind)
            .bind(loc_title)
            .bind(address)
            .bind(input.lat)
            .bind(input.lng)
            .bind(active_from)
            .bind(active_to)
            .bind(notes)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .ok_or(AppError::NotFound);
        }

        sqlx::query_as::<_, SavedPlace>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO saved_places (
			workspace_id, user_id, label, kind, location_title, address,
			lat, lng, active_from, active_to, notes
		) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
		RETURNING {PLACE_COLUMNS}"
        )))
        .bind(ws)
        .bind(user)
        .bind(&label)
        .bind(&kind)
        .bind(loc_title)
        .bind(address)
        .bind(input.lat)
        .bind(input.lng)
        .bind(active_from)
        .bind(active_to)
        .bind(notes)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
    }

    /// Removes a saved place by ID.
    pub async fn delete_saved_place(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let done = sqlx::query(
            "DELETE FROM saved_places
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        if done.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }
}
