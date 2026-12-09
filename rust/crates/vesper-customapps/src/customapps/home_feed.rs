//! Declarative native Home Screen feed evaluation for Custom Apps, ported
//! from `server/internal/customapps/home_feed.go`.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;
use vesper_core::error::AppError;

use crate::customapps::manifest::HomeFeedSpec;
use crate::customapps::service::{AppSummary, Service};

fn is_empty_str(s: &str) -> bool {
    s.is_empty()
}

/// One bullet/row inside a declarative native Home card.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeFeedItem {
    pub label: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<bool>,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub tone: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub href: String,
}

/// Optional native button on a Home card.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeFeedAction {
    pub label: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub href: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub kind: String,
}

/// Declarative native SwiftUI payload produced by a Custom App's `manifest.home_feed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HomeFeedCard {
    pub id: String,
    pub app_id: Uuid,
    pub slug: String,
    pub app_name: String,
    pub category: String,
    pub kind: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub subtitle: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub metric_value: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub metric_delta: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<HomeFeedItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sparkline: Vec<f64>,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub accent: String,
    pub href: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<HomeFeedAction>,
    pub priority: i32,
    pub updated_at: DateTime<Utc>,
}

impl Service {
    /// Evaluates every enabled Custom App's declarative `home_feed` spec.
    pub async fn evaluate_home_feed(
        &self,
        ws: Uuid,
        user_id: Uuid,
    ) -> Result<(Vec<HomeFeedCard>, Vec<AppSummary>), AppError> {
        let apps = self.list(ws, user_id).await?;
        let mut enabled = Vec::new();
        let mut cards = Vec::new();
        for app in apps {
            let Some(hf) = app.manifest.home_feed.clone() else {
                continue;
            };
            if !hf.enabled {
                continue;
            }
            let card = self.evaluate_app_home_card(ws, user_id, &app, &hf).await;
            enabled.push(app);
            cards.push(card);
        }
        Ok((cards, enabled))
    }

    async fn evaluate_app_home_card(
        &self,
        ws: Uuid,
        user_id: Uuid,
        app: &AppSummary,
        hf: &HomeFeedSpec,
    ) -> HomeFeedCard {
        let title = if hf.title.trim().is_empty() {
            app.name.clone()
        } else {
            hf.title.trim().to_string()
        };
        let subtitle = if hf.subtitle.trim().is_empty() {
            app.description.clone()
        } else {
            hf.subtitle.trim().to_string()
        };
        let category = if hf.category.is_empty() {
            "general".to_string()
        } else {
            hf.category.clone()
        };
        let kind = if hf.kind.is_empty() {
            "list".to_string()
        } else {
            hf.kind.clone()
        };
        let priority = if hf.priority == 0 { 50 } else { hf.priority };

        let mut card = HomeFeedCard {
            id: format!("app:{}", app.slug),
            app_id: app.id,
            slug: app.slug.clone(),
            app_name: app.name.clone(),
            category,
            kind,
            title,
            subtitle,
            metric_value: String::new(),
            metric_delta: String::new(),
            items: Vec::new(),
            sparkline: Vec::new(),
            accent: hf.accent.clone(),
            href: format!("/apps/{}", app.slug),
            actions: Vec::new(),
            priority,
            updated_at: app.updated_at,
        };

        if hf.query.trim().is_empty() {
            return card;
        }

        let qres = tokio::time::timeout(
            Duration::from_millis(1500),
            self.query_sql(ws, user_id, &app.slug, &hf.query, &[]),
        )
        .await;

        let res = match qres {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                card.subtitle = format!("Home feed query unavailable: {e}");
                return card;
            }
            Err(_) => {
                card.subtitle = "Home feed query unavailable: timeout".to_string();
                return card;
            }
        };

        if res.rows.is_empty() {
            return card;
        }

        let mut col_names: HashMap<String, String> = HashMap::with_capacity(res.columns.len());
        for col in &res.columns {
            col_names.insert(col.trim().to_ascii_lowercase(), col.clone());
        }
        let has_col = |names: &[&str]| names.iter().any(|n| col_names.contains_key(*n));

        // Single-row summary result with explicit card fields.
        if res.rows.len() == 1
            && !has_col(&["label"])
            && has_col(&[
                "metric",
                "metric_value",
                "value",
                "items_json",
                "items",
                "sparkline",
                "sparkline_json",
                "title",
            ])
        {
            let row = &res.rows[0];
            let v = cell_str(&col_names, row, &["title"]);
            if !v.is_empty() {
                card.title = v;
            }
            let v = cell_str(&col_names, row, &["subtitle", "detail"]);
            if !v.is_empty() {
                card.subtitle = v;
            }
            let v = cell_str(&col_names, row, &["metric_value", "metric", "value"]);
            if !v.is_empty() {
                card.metric_value = v;
            }
            let v = cell_str(&col_names, row, &["metric_delta", "delta"]);
            if !v.is_empty() {
                card.metric_delta = v;
            }
            let v = cell_str(&col_names, row, &["href"]);
            if v.starts_with('/') {
                card.href = v;
            }
            let v = cell_str(&col_names, row, &["accent"]);
            if !v.is_empty() {
                card.accent = v;
            }
            let v = cell_str(&col_names, row, &["sparkline_json", "sparkline"]);
            if !v.is_empty() {
                card.sparkline = parse_sparkline(&v);
            }
            let v = cell_str(&col_names, row, &["items_json", "items"]);
            if !v.is_empty()
                && let Ok(mut parsed) = serde_json::from_str::<Vec<HomeFeedItem>>(&v)
                && !parsed.is_empty()
            {
                parsed.truncate(5);
                card.items = parsed;
            }
            return card;
        }

        // Multi-row (or label/detail) result: map up to 5 rows into items.
        let max_rows = res.rows.len().min(5);
        let mut items = Vec::with_capacity(max_rows);
        for row in res.rows.iter().take(max_rows) {
            let mut label = cell_str(&col_names, row, &["label", "title", "name"]);
            if label.is_empty()
                && let Some(first_col) = res.columns.first()
                && let Some(v) = row.get(first_col)
                && !v.is_null()
            {
                label = format_val(v);
            }
            if label.is_empty() {
                continue;
            }
            let mut detail = cell_str(&col_names, row, &["detail", "subtitle", "meta", "value"]);
            if detail.is_empty()
                && !has_col(&["label", "title", "name"])
                && let Some(second_col) = res.columns.get(1)
                && let Some(v) = row.get(second_col)
                && !v.is_null()
            {
                detail = format_val(v);
            }
            let mut href = cell_str(&col_names, row, &["href"]);
            if !href.is_empty() && !href.starts_with('/') {
                href.clear();
            }
            items.push(HomeFeedItem {
                label,
                detail,
                done: cell_bool(&col_names, row, &["done", "completed"]),
                tone: cell_str(&col_names, row, &["tone"]),
                href,
            });
        }
        card.items = items;
        card
    }
}

fn cell_val<'a>(
    col_names: &HashMap<String, String>,
    row: &'a Map<String, Value>,
    names: &[&str],
) -> Option<&'a Value> {
    for &n in names {
        if let Some(orig) = col_names.get(n)
            && let Some(v) = row.get(orig)
            && !v.is_null()
        {
            return Some(v);
        }
    }
    None
}

fn format_val(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        other => other.to_string().trim().to_string(),
    }
}

fn cell_str(
    col_names: &HashMap<String, String>,
    row: &Map<String, Value>,
    names: &[&str],
) -> String {
    cell_val(col_names, row, names)
        .map(format_val)
        .unwrap_or_default()
}

fn cell_bool(
    col_names: &HashMap<String, String>,
    row: &Map<String, Value>,
    names: &[&str],
) -> Option<bool> {
    let v = cell_val(col_names, row, names)?;
    match v {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n
            .as_i64()
            .map(|i| i != 0)
            .or_else(|| n.as_f64().map(|f| f != 0.0)),
        Value::String(s) => Some(s.eq_ignore_ascii_case("true") || s == "1"),
        _ => None,
    }
}

pub(crate) fn parse_sparkline(raw: &str) -> Vec<f64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Vec::new();
    }
    if raw.starts_with('[')
        && let Ok(mut out) = serde_json::from_str::<Vec<f64>>(raw)
        && !out.is_empty()
    {
        if out.len() > 24 {
            out = out.split_off(out.len() - 24);
        }
        return out;
    }
    let mut out = Vec::new();
    for part in raw.split(',') {
        if let Ok(f) = part.trim().parse::<f64>() {
            out.push(f);
        }
    }
    if out.len() > 24 {
        out = out.split_off(out.len() - 24);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sparkline_json_and_csv() {
        assert_eq!(parse_sparkline("[1, 2.5, 3]"), vec![1.0, 2.5, 3.0]);
        assert_eq!(parse_sparkline("10, 20, 30"), vec![10.0, 20.0, 30.0]);
        assert!(parse_sparkline("").is_empty());
    }
}
