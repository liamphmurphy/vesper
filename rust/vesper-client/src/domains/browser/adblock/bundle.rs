//! Embedded offline starter filter lists shipped inside `vesper-client`.

use serde::{Deserialize, Serialize};

use super::models::{AdBlockCategory, BrAdBlockCategory};

pub const ADS_LIST: &str = include_str!("lists/ads.txt");
pub const TRACKERS_LIST: &str = include_str!("lists/trackers.txt");
pub const ANNOYANCES_LIST: &str = include_str!("lists/annoyances.txt");
pub const SCRIPTLETS_LIST: &str = include_str!("lists/scriptlets.txt");

pub const fn bundled_list_text(category: AdBlockCategory) -> &'static str {
    match category {
        AdBlockCategory::Ads => ADS_LIST,
        AdBlockCategory::Trackers => TRACKERS_LIST,
        AdBlockCategory::Annoyances => ANNOYANCES_LIST,
        AdBlockCategory::Scriptlets => SCRIPTLETS_LIST,
    }
}

#[uniffi::export]
pub fn br_adblock_bundled_list_text(category: BrAdBlockCategory) -> String {
    bundled_list_text(category.into()).to_string()
}

pub fn all_bundled_lists() -> [(AdBlockCategory, &'static str); 4] {
    [
        (AdBlockCategory::Ads, ADS_LIST),
        (AdBlockCategory::Trackers, TRACKERS_LIST),
        (AdBlockCategory::Annoyances, ANNOYANCES_LIST),
        (AdBlockCategory::Scriptlets, SCRIPTLETS_LIST),
    ]
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListTextReq {
    category: AdBlockCategory,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListTextResp<'a> {
    text: &'a str,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "bundle.list_text" => {
            let req: ListTextReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let resp = ListTextResp {
                text: bundled_list_text(req.category),
            };
            serde_json::to_string(&resp).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown bundle op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_starter_lists_are_non_empty() {
        for category in AdBlockCategory::ALL {
            let text = bundled_list_text(category);
            assert!(
                !text.trim().is_empty(),
                "starter list for {} must not be empty",
                category.as_str()
            );
        }
    }
}
