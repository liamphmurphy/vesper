//! Inline edits never replace the proposal used for the preflight read.
use super::*;
use serde_json::json;

pub(super) struct Editor {
    pub source: Ticket,
    inputs: Vec<(&'static str, &'static str, Entity<InputState>)>,
    prompt: Entity<TextareaState>,
    criteria: Entity<TextareaState>,
    paths: Entity<TextareaState>,
    pub error: Option<&'static str>,
}
const FIELDS: &[(&str, &str, &str)] = &[
    ("title", "Goal title", ""),
    ("max_iterations", "Iterations", "8"),
    ("max_tokens", "Token limit", "4000000"),
    ("max_spend_usd", "Spend limit ($)", "25"),
    ("max_wall_clock_sec", "Time limit (seconds)", "21600"),
    ("auto_continue_sec", "Auto-continue (seconds)", "30"),
    ("persona_id", "Verifier persona ID", ""),
    ("harness", "Verifier harness", ""),
    ("model", "Verifier model", ""),
    ("effort", "Verifier effort", "high"),
];

pub(super) fn set_field(d: &mut Value, k: &str, text: &str) -> Result<(), &'static str> {
    let s = text.trim();
    let value = match k {
        "title" if s.is_empty() => return Err("Give the goal a title."),
        "title" => json!(s),
        "max_iterations" => json!(
            s.parse::<i32>()
                .ok()
                .filter(|n| (1..=100).contains(n))
                .ok_or("Use 1–100 iterations.")?
        ),
        "max_tokens" => json!(
            s.parse::<i64>()
                .ok()
                .filter(|n| *n >= 10000)
                .ok_or("Set a limit of at least 10,000 tokens.")?
        ),
        "max_spend_usd" => json!(
            s.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n > 0.)
                .ok_or("Enter a positive spend limit.")?
        ),
        "max_wall_clock_sec" => json!(
            s.parse::<i32>()
                .ok()
                .filter(|n| *n >= 60)
                .ok_or("Set a time limit of at least 60 seconds.")?
        ),
        "auto_continue_sec" => json!(
            s.parse::<i32>()
                .ok()
                .filter(|n| (0..=3600).contains(n))
                .ok_or("Use 0–3600 seconds for auto-continue.")?
        ),
        _ => {
            d["verifier"][k] = json!(s);
            return Ok(());
        }
    };
    d[k] = value;
    Ok(())
}

impl Editor {
    pub fn new(source: Ticket, w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let d = &source.data()["draft_contract"];
        let inputs = FIELDS
            .iter()
            .map(|&(key, label, default)| {
                let v = if matches!(key, "persona_id" | "model" | "harness" | "effort") {
                    &d["verifier"][key]
                } else {
                    &d[key]
                };
                let value = match v {
                    Value::Number(n) => n.to_string(),
                    Value::String(s) => s.clone(),
                    _ => default.into(),
                };
                (
                    key,
                    label,
                    cx.new(|cx| InputState::new(w, cx).default_value(value)),
                )
            })
            .collect();
        let mut area = |value: String, rows| {
            cx.new(|cx| TextareaState::new(w, cx).rows(rows).default_value(value))
        };
        let prompt = area(field(d, "original_prompt").to_owned(), 3);
        let criteria = area(
            array(d, "criteria")
                .iter()
                .map(|v| field(v, "text"))
                .collect::<Vec<_>>()
                .join("\n"),
            4,
        );
        let paths = area(
            array(d, "protected_paths")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n"),
            2,
        );
        Self {
            source,
            inputs,
            prompt,
            criteria,
            paths,
            error: None,
        }
    }

    pub fn edited(&self, cx: &App) -> Result<Ticket, &'static str> {
        let mut t = self.source.clone();
        let d = &mut t.rows[0]["draft_contract"];
        d["verifier"] = json!({});
        for (key, _, input) in &self.inputs {
            set_field(d, key, &input.read(cx).value())?;
        }
        d["original_prompt"] = json!(self.prompt.read(cx).value().trim());
        let lines = |area: &Entity<TextareaState>| {
            area.read(cx)
                .value()
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let criteria = lines(&self.criteria);
        if criteria.is_empty() {
            return Err("Add at least one completion criterion.");
        }
        let original = array(d, "criteria")
            .iter()
            .map(|v| field(v, "text"))
            .collect::<Vec<_>>()
            .join("\n");
        if self.criteria.read(cx).value().as_ref() != original {
            d["criteria"] = Value::Array(
                criteria
                    .into_iter()
                    .map(|text| json!({"text":text,"source":"user"}))
                    .collect(),
            );
        }
        d["protected_paths"] = json!(lines(&self.paths));
        Ok(t)
    }

    pub fn render(&self, busy: bool) -> Div {
        let mut fields = div().flex().flex_wrap().gap_2();
        for (key, label, input) in &self.inputs {
            fields = fields.child(
                div()
                    .when(*key == "title", |d| d.w_full())
                    .when(*key != "title", |d| d.w(px(207.)))
                    .child(*label)
                    .child(Input::new(input).disabled(busy)),
            );
        }
        for (label, area) in [
            ("Instructions", &self.prompt),
            ("Completion criteria · one per line", &self.criteria),
            ("Protected paths · one per line", &self.paths),
        ] {
            fields = fields.child(
                div()
                    .w_full()
                    .child(label)
                    .child(Textarea::new(area).disabled(busy)),
            );
        }
        fields.when_some(self.error, |d, e| {
            d.child(div().text_color(rgb(style::RED)).child(e))
        })
    }
}
