//! Design components and token inspection (port of `server/internal/design/library.go`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::schema::{Doc, RE_TOKEN_NAME, pages, re_match, str_field, walk};

const TOKENS_GENERATED: &str =
    include_str!("../../../../../server/internal/design/tokens.generated.json");

/// `tokens_ref.source` of a set synced from `tokens.css`.
pub const TOKENS_SOURCE: &str = "web/styles/tokens.css";

static TOKENS_HASH: LazyLock<String> = LazyLock::new(|| {
    #[derive(Deserialize)]
    struct Gen {
        #[serde(default)]
        hash: String,
    }
    serde_json::from_str::<Gen>(TOKENS_GENERATED)
        .map(|g| g.hash)
        .unwrap_or_default()
});

/// `sha256:...` of the `tokens.css` this build was made from.
pub fn tokens_hash() -> &'static str {
    TOKENS_HASH.as_str()
}

/// One main component and its instances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Component {
    pub id: String,
    pub name: String,
    pub page: String,
    pub instances: Vec<String>,
}

/// Lists a design's main components with their instances' ids.
pub fn components(d: &Doc) -> Vec<Component> {
    let mut out: Vec<Component> = Vec::new();
    let mut inst: HashMap<String, Vec<String>> = HashMap::new();
    walk(d, |n, _, page, _| match str_field(n, "type") {
        "component" => {
            let name = str_field(n, "name");
            out.push(Component {
                id: str_field(n, "id").to_owned(),
                name: if name.is_empty() {
                    "Component".to_owned()
                } else {
                    name.to_owned()
                },
                page: str_field(page, "id").to_owned(),
                instances: Vec::new(),
            });
        }
        "instance" => {
            inst.entry(str_field(n, "component").to_owned())
                .or_default()
                .push(str_field(n, "id").to_owned());
        }
        _ => {}
    });
    for c in &mut out {
        if let Some(list) = inst.remove(&c.id) {
            c.instances = list;
        }
    }
    out
}

/// `design_tokens` answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    pub token_sets: Map<String, Value>,
    pub tokens_ref: Option<Map<String, Value>>,
    pub tokens_css_changed: bool,
    pub tokens_css_hash: String,
    pub used: Vec<String>,
}

/// Reads a design's tokens and which ones are referenced.
pub fn tokens_of(d: &Doc) -> Tokens {
    let sets = d
        .get("token_sets")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let ref_obj = d.get("tokens_ref").and_then(Value::as_object).cloned();
    let current_hash = tokens_hash().to_owned();
    let changed = ref_obj.as_ref().is_some_and(|r| {
        str_field(r, "source") == TOKENS_SOURCE && str_field(r, "hash") != current_hash
    });

    let mut used: HashSet<String> = HashSet::new();
    fn scan(v: &Value, used: &mut HashSet<String>) {
        match v {
            Value::String(s) => {
                if let Some(rest) = s.strip_prefix('$')
                    && re_match(&RE_TOKEN_NAME, rest)
                {
                    used.insert(rest.to_owned());
                }
            }
            Value::Object(m) => {
                for (k, e) in m {
                    if !matches!(
                        k.as_str(),
                        "children"
                            | "text"
                            | "label"
                            | "name"
                            | "alt"
                            | "id"
                            | "d"
                            | "author"
                            | "linked_tickets"
                            | "linked_paths"
                    ) {
                        scan(e, used);
                    }
                }
            }
            Value::Array(a) => {
                for e in a {
                    scan(e, used);
                }
            }
            _ => {}
        }
    }

    for p in pages(d) {
        if let Some(bg) = p.get("background") {
            scan(bg, &mut used);
        }
    }
    walk(d, |n, _, _, _| {
        for (k, e) in n {
            if !matches!(
                k.as_str(),
                "children"
                    | "text"
                    | "label"
                    | "name"
                    | "alt"
                    | "id"
                    | "d"
                    | "author"
                    | "linked_tickets"
                    | "linked_paths"
            ) {
                scan(e, &mut used);
            }
        }
    });
    let mut used_vec: Vec<String> = used.into_iter().collect();
    used_vec.sort();

    Tokens {
        token_sets: sets,
        tokens_ref: ref_obj,
        tokens_css_changed: changed,
        tokens_css_hash: current_hash,
        used: used_vec,
    }
}
