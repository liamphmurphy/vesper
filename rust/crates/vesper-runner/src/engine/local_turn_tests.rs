//! Tests for the local-model helpers.

use chrono::Utc;
use uuid::Uuid;
use vesper_harness::local::{DiscoveredModel, KIND_OPENAI_COMPAT};

use super::*;

#[test]
fn clip_runes_cuts_on_characters() {
    assert_eq!(clip_runes("héllo", 2), "hé");
    assert_eq!(clip_runes("hé", 5), "hé");
    assert_eq!(clip_runes("", 0), "");
}

fn provider(kind: &str, models: Vec<DiscoveredModel>) -> Provider {
    Provider {
        id: Uuid::nil(),
        workspace_id: Uuid::nil(),
        name: String::new(),
        kind: kind.into(),
        base_url: String::new(),
        has_api_key: false,
        default_model: String::new(),
        fast_model: String::new(),
        deep_model: String::new(),
        enabled: true,
        auto_fallback: false,
        background_tasks_local: false,
        discovered_models: models,
        last_checked_at: None,
        last_status: String::new(),
        last_error: String::new(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

#[test]
fn context_window_comes_from_discovery_or_the_apple_default() {
    let m = |id: &str, w: i64| DiscoveredModel {
        id: id.into(),
        context_window: w,
        ..DiscoveredModel::default()
    };
    let p = provider(KIND_OPENAI_COMPAT, vec![m("a", 0), m("b", 32000)]);
    assert_eq!(local_model_context_window(&p, "b"), 32000);
    assert_eq!(local_model_context_window(&p, "a"), 0);
    let apple = provider(KIND_APPLE_FOUNDATION, vec![]);
    assert_eq!(local_model_context_window(&apple, "x"), 4096);
}
