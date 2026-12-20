//! Wisp review, activity and runner settings share the same target syntax.
use serde_json::{Value, json};

pub fn list(v: &Value) -> String {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}
pub fn mode(p: &Value) -> &str {
    p["mode"].as_str().unwrap_or("automatic")
}

pub fn policy(mode: &str, targets: &str, host: bool) -> Result<Value, &'static str> {
    let targets: Vec<_> = targets
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if host && mode != "require" {
        return Err("Choose Require and a target for direct host access.");
    }
    if mode == "automatic" {
        return Ok(json!({"mode":mode,"targets":[]}));
    }
    if !matches!(mode, "require" | "prefer")
        || targets.is_empty()
        || targets.len() > 16
        || targets.iter().any(|t| {
            !t.split_once(':')
                .is_some_and(|(k, v)| matches!(k, "label" | "node") && !v.is_empty())
        })
    {
        return Err(
            "Choose Prefer or Require and enter up to 16 targets such as label:always-on or node:gke-0.",
        );
    }
    Ok(json!({"mode":mode,"targets":targets}))
}
pub fn summary(p: &Value) -> String {
    let targets = list(&p["targets"]);
    match mode(p) {
        "prefer" => format!("Prefer {targets} · Allow eligible fallback"),
        "require" => format!("Require {targets} · Wait if unavailable"),
        _ => "Automatic".into(),
    }
}
pub fn execution(d: &Value) -> String {
    if d["updates_goal_id"].is_string() && d["placement"].is_null() {
        return "Unchanged".into();
    }
    let p = &d["placement"];
    let mut text = summary(p);
    if mode(p) == "automatic" {
        let default = if d["effective_placement"].is_object() {
            &d["effective_placement"]
        } else {
            &d["placement_default"]
        };
        if mode(default) != "automatic" {
            text.push_str(&format!(" · {}", summary(default)));
        }
    }
    text.push_str(if d["allow_host"] == true {
        " · Direct host access on every check, including files and tools outside the sandbox"
    } else {
        " · microVM"
    });
    text
}
pub fn runner(n: &Value) -> String {
    let mut fields = Vec::new();
    for k in ["name", "id", "os", "arch", "isolation"] {
        if let Some(v) = n[k].as_str().filter(|v| !v.is_empty())
            && !fields.contains(&v)
        {
            fields.push(v);
        }
    }
    let tags = list(&n["labels"]);
    if !tags.is_empty() {
        fields.push(&tags);
    }
    fields.join(" · ")
}
pub fn waiting(w: &Value) -> String {
    let p = &w["effective_placement"];
    if mode(p) == "require" {
        format!("Waiting for a runner matching {}", list(&p["targets"]))
    } else {
        "Waiting for an eligible runner".into()
    }
}

pub fn modes() -> Vec<(String, String)> {
    vec![
        ("automatic".into(), "Automatic".into()),
        ("prefer".into(), "Prefer".into()),
        ("require".into(), "Require".into()),
    ]
}

pub fn executions() -> Vec<(String, String)> {
    vec![
        ("microvm".into(), "Isolated microVM".into()),
        ("host".into(), "Direct host access".into()),
    ]
}

pub fn controls(
    sheet: super::hub::Sheet,
    p: &Value,
    host: Option<bool>,
    w: &mut gpui::Window,
    cx: &mut gpui::Context<super::Workspace>,
) -> super::hub::Sheet {
    let sheet = sheet
        .choices("Placement", modes(), vec![mode(p).into()], false)
        .line(
            "Ordered targets · label:always-on, node:gke-0",
            list(&p["targets"]),
            w,
            cx,
        );
    if let Some(allow) = host {
        let execution = if allow { "host" } else { "microvm" };
        sheet.choices("Execution", executions(), vec![execution.into()], false)
    } else {
        sheet
    }
}
