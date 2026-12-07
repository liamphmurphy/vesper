//! Native `adblock::Engine` wrapper exposing Brave's Rust adblock engine
//! (network URL checking, cosmetic resource lookup, and Apple content-blocking conversion)
//! for cross-platform shells and unit verification against the embedded starter lists.

use std::sync::OnceLock;

use adblock::Engine;
use adblock::content_blocking::CbRule;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use serde::{Deserialize, Serialize};

use super::bundle::all_bundled_lists;

static EMBEDDED_ENGINE: OnceLock<Engine> = OnceLock::new();

fn embedded_engine() -> &'static Engine {
    EMBEDDED_ENGINE.get_or_init(|| {
        let mut filter_set = FilterSet::new(false);
        for (_, text) in all_bundled_lists() {
            filter_set.add_filter_list(text.to_string(), ParseOptions::default());
        }
        Engine::new_with_filter_set(filter_set)
    })
}

fn build_filter_set(lists: &[String], use_embedded_lists: bool, debug: bool) -> FilterSet {
    let mut filter_set = FilterSet::new(debug);
    if use_embedded_lists {
        for (_, text) in all_bundled_lists() {
            filter_set.add_filter_list(text.to_string(), ParseOptions::default());
        }
    }
    for list in lists {
        if !list.trim().is_empty() {
            filter_set.add_filter_list(list.clone(), ParseOptions::default());
        }
    }
    filter_set
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckNetworkUrlReq {
    url: String,
    source_url: String,
    request_type: String,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    lists: Vec<String>,
    #[serde(default)]
    use_embedded_lists: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CheckNetworkUrlResp {
    matched: bool,
    important: bool,
    redirect: Option<String>,
    rewritten_url: Option<String>,
    has_filter: bool,
    has_exception: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UrlCosmeticReq {
    url: String,
    #[serde(default)]
    lists: Vec<String>,
    #[serde(default)]
    use_embedded_lists: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UrlCosmeticResp {
    hide_selectors: Vec<String>,
    procedural_actions: Vec<String>,
    exceptions: Vec<String>,
    injected_script: String,
    generichide: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConvertContentBlockingReq {
    #[serde(default)]
    lists: Vec<String>,
    #[serde(default)]
    use_embedded_lists: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConvertContentBlockingResp {
    rules: Vec<CbRule>,
    converted_count: usize,
    used_filters_count: usize,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "engine.check_network_url" => {
            let req: CheckNetworkUrlReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let use_embedded = req.use_embedded_lists.unwrap_or(req.lists.is_empty());
            let method = req.method.as_deref().unwrap_or("get");
            let request = Request::new(&req.url, &req.source_url, &req.request_type, method)
                .map_err(|e| e.to_string())?;

            let res = if use_embedded && req.lists.is_empty() {
                embedded_engine().check_network_request(&request)
            } else {
                let engine =
                    Engine::new_with_filter_set(build_filter_set(&req.lists, use_embedded, false));
                engine.check_network_request(&request)
            };

            let resp = CheckNetworkUrlResp {
                matched: res.should_block(),
                important: res.important,
                redirect: res.redirect,
                rewritten_url: res.rewritten_url,
                has_filter: res.filter.is_some(),
                has_exception: res.exception.is_some(),
            };
            serde_json::to_string(&resp).map_err(|e| e.to_string())
        }
        "engine.url_cosmetic_resources" => {
            let req: UrlCosmeticReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let use_embedded = req.use_embedded_lists.unwrap_or(req.lists.is_empty());

            let resources = if use_embedded && req.lists.is_empty() {
                embedded_engine().url_cosmetic_resources(&req.url)
            } else {
                let engine =
                    Engine::new_with_filter_set(build_filter_set(&req.lists, use_embedded, false));
                engine.url_cosmetic_resources(&req.url)
            };

            let mut hide_selectors: Vec<String> = resources.hide_selectors.into_iter().collect();
            hide_selectors.sort();
            let mut procedural_actions: Vec<String> =
                resources.procedural_actions.into_iter().collect();
            procedural_actions.sort();
            let mut exceptions: Vec<String> = resources.exceptions.into_iter().collect();
            exceptions.sort();

            let resp = UrlCosmeticResp {
                hide_selectors,
                procedural_actions,
                exceptions,
                injected_script: resources.injected_script,
                generichide: resources.generichide,
            };
            serde_json::to_string(&resp).map_err(|e| e.to_string())
        }
        "engine.convert_content_blocking" => {
            let req: ConvertContentBlockingReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let use_embedded = req.use_embedded_lists.unwrap_or(req.lists.is_empty());
            let filter_set = build_filter_set(&req.lists, use_embedded, true);
            let (rules, used_filters) = filter_set
                .into_content_blocking()
                .map_err(|()| "content blocking conversion failed".to_string())?;
            let converted_count = rules.len();
            let used_filters_count = used_filters.len();
            let resp = ConvertContentBlockingResp {
                rules,
                converted_count,
                used_filters_count,
            };
            serde_json::to_string(&resp).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown engine op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_engine_blocks_known_ad_domains_and_allows_normal_sites() {
        let ad_resp = dispatch(
            "engine.check_network_url",
            r#"{"url":"https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js","sourceUrl":"https://example.com/","requestType":"script"}"#,
        )
        .unwrap();
        let ad_val: serde_json::Value = serde_json::from_str(&ad_resp).unwrap();
        assert_eq!(ad_val["matched"], true);

        let safe_resp = dispatch(
            "engine.check_network_url",
            r#"{"url":"https://example.com/app.js","sourceUrl":"https://example.com/","requestType":"script"}"#,
        )
        .unwrap();
        let safe_val: serde_json::Value = serde_json::from_str(&safe_resp).unwrap();
        assert_eq!(safe_val["matched"], false);
    }

    #[test]
    fn engine_looks_up_cosmetic_resources_and_converts_content_blocking() {
        let cos_resp = dispatch(
            "engine.url_cosmetic_resources",
            r#"{"url":"https://example.com/article","lists":["example.com##.promo-banner"]}"#,
        )
        .unwrap();
        let cos_val: serde_json::Value = serde_json::from_str(&cos_resp).unwrap();
        assert_eq!(
            cos_val["hideSelectors"],
            serde_json::json!([".promo-banner"])
        );

        let cb_resp = dispatch(
            "engine.convert_content_blocking",
            r#"{"lists":["||ads.example.com^$script","example.com##.banner"]}"#,
        )
        .unwrap();
        let cb_val: serde_json::Value = serde_json::from_str(&cb_resp).unwrap();
        assert!(cb_val["convertedCount"].as_u64().unwrap() >= 2);
    }
}
