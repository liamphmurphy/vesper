//! Inline edits never replace the proposal used for the preflight read.
use super::*;
use serde_json::json;

pub(super) struct Editor {
    pub source: Ticket,
    pub artwork: Option<String>,
    inputs: Vec<(&'static str, &'static str, Entity<InputState>)>,
    prompt: Entity<TextareaState>,
    criteria: Entity<TextareaState>,
    notify: Option<Entity<TextareaState>>,
    paths: Entity<TextareaState>,
    pub error: Option<&'static str>,
}
const FIELDS: &[(&str, &str, &str)] = &[
    ("title", "Goal title", ""),
    ("max_iterations", "Iterations", "8"),
    ("budget_period", "Budget period", "week"),
    ("worker_model", "Worker model", ""),
    ("worker_effort", "Worker effort", ""),
    ("access", "Access", "standard"),
    ("budget", "Budget", "limit"),
    ("worker_speed", "Worker speed", "standard"),
    ("placement_mode", "Placement", "automatic"),
    ("targets", "Ordered targets", ""),
    ("execution", "Execution", "microvm"),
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
        "title" | "worker_model" | "worker_effort" | "budget_period" | "worker_speed" => json!(s),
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
        let standing = wisp::is_draft(source.data());
        let inputs = FIELDS
            .iter()
            .filter(|(key, _, _)| match *key {
                "max_iterations" | "auto_continue_sec" | "max_tokens" | "max_wall_clock_sec" => {
                    !standing
                }
                "placement_mode" | "execution" | "targets" | "budget_period" | "worker_speed"
                | "worker_model" | "worker_effort" | "access" => standing,
                "budget" => standing && d["plan_eligible"] == true,
                _ => true,
            })
            .map(|&(key, label, default)| {
                let label = if standing && key == "title" {
                    "Background task title"
                } else {
                    label
                };
                let v = if matches!(key, "persona_id" | "model" | "harness" | "effort") {
                    &d["verifier"][key]
                } else {
                    &d[key]
                };
                let value = match key {
                    "access" if d["read_only"] == true => "read".into(),
                    "placement_mode" => placement::mode(&d["placement"]).to_owned(),
                    "targets" => placement::list(&d["placement"]["targets"]),
                    "execution" if d["allow_host"] == true => "host".into(),
                    _ => match v {
                        Value::Number(n) => n.to_string(),
                        Value::String(s) => s.clone(),
                        _ => default.into(),
                    },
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
        let notify = standing.then(|| area(wisp::policy(d).to_owned(), 2));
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
            artwork: d["character_svg"].as_str().map(str::to_owned),
            source,
            inputs,
            prompt,
            criteria,
            notify,
            paths,
            error: None,
        }
    }

    pub fn edited(&self, cx: &App) -> Result<Ticket, &'static str> {
        let mut t = self.source.clone();
        let d = &mut t.rows[0]["draft_contract"];
        d["verifier"] = json!({});
        let unlimited = self
            .inputs
            .iter()
            .any(|(k, _, i)| *k == "budget" && i.read(cx).value() == "plan");
        for (key, _, input) in &self.inputs {
            if unlimited && *key == "max_spend_usd" {
                continue;
            }
            if *key == "access" {
                d["read_only"] = json!(input.read(cx).value() == "read");
                continue;
            }
            if *key == "budget" {
                d["unlimited"] = json!(unlimited);
                continue;
            }
            if !matches!(*key, "placement_mode" | "targets" | "execution") {
                set_field(d, key, &input.read(cx).value())?;
            }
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
        if let Some(notify) = &self.notify {
            let value = |name| {
                self.inputs
                    .iter()
                    .find(|(k, _, _)| *k == name)
                    .unwrap()
                    .2
                    .read(cx)
                    .value()
            };
            let host = value("execution") == "host";
            if host && d["read_only"] == true {
                return Err("Choose an isolated microVM for read-only access.");
            }
            if unlimited {
                d["max_spend_usd"] = json!(0.);
            }
            d["placement"] = placement::policy(&value("placement_mode"), &value("targets"), host)?;
            d["allow_host"] = json!(host);
            d["character_svg"] = json!(self.artwork);
            let text = notify.read(cx).value();
            let text = text.trim();
            if text.is_empty() {
                return Err("Describe when you want to be notified.");
            }
            if !d["notify_policy"].is_object() {
                d["notify_policy"] = json!({});
            }
            d["notify_policy"]["text"] = json!(text);
        } else if criteria.is_empty() {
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

    pub fn render(&self, busy: bool, ws: &Workspace, cx: &Context<Workspace>) -> Div {
        let mut fields = div().flex().flex_wrap().gap_2();
        let get = |name: &str| {
            self.inputs
                .iter()
                .find(|(k, _, _)| *k == name)
                .map(|(_, _, i)| i.clone())
                .unwrap()
        };
        let harness = get("harness").read(cx).value().to_string();
        let model = get("model").read(cx).value().to_string();
        let groups = ws
            .models
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["available"] == true)
            .collect::<Vec<_>>();
        let models = groups
            .iter()
            .find(|v| v["harness"] == harness)
            .map(|v| array(v, "models"))
            .unwrap_or_default();
        let worker = groups
            .iter()
            .find(|g| g["harness"] == self.source.data()["draft_contract"]["worker_harness"])
            .map(|g| array(g, "models"))
            .unwrap_or_default();
        let unlimited = self
            .inputs
            .iter()
            .any(|(k, _, i)| *k == "budget" && i.read(cx).value() == "plan");
        for (key, label, input) in &self.inputs {
            if unlimited && matches!(*key, "max_spend_usd" | "budget_period") {
                continue;
            }
            let choices: Vec<(String, String)> = match *key {
                "access" => vec![
                    ("standard".into(), "Ask before changes".into()),
                    ("read".into(), "Read only".into()),
                ],
                "budget" => vec![
                    ("limit".into(), "Spending limit".into()),
                    ("plan".into(), "Unlimited · Plan".into()),
                ],
                "worker_model" => std::iter::once(("".into(), "Chat model".into()))
                    .chain(worker.iter().map(|m| {
                        (
                            field(m, "id").into(),
                            m["label"].as_str().unwrap_or(field(m, "id")).into(),
                        )
                    }))
                    .collect(),
                "worker_effort" => std::iter::once(("".into(), "Default".into()))
                    .chain(
                        worker
                            .iter()
                            .find(|m| {
                                m["id"].as_str()
                                    == Some(get("worker_model").read(cx).value().as_ref())
                            })
                            .into_iter()
                            .flat_map(|m| array(m, "efforts"))
                            .filter_map(Value::as_str)
                            .map(|s| (s.into(), s.into())),
                    )
                    .collect(),
                "placement_mode" => placement::modes(),
                "execution" => placement::executions(),
                "budget_period" => [
                    ("day", "Daily"),
                    ("week", "Weekly"),
                    ("month", "Monthly"),
                    ("total", "Total"),
                ]
                .map(|(k, v)| (k.into(), v.into()))
                .to_vec(),
                "worker_speed" => vec![
                    ("fast".into(), "Fast".into()),
                    ("standard".into(), "Standard".into()),
                ],
                "persona_id" => std::iter::once((String::new(), "Default".to_string()))
                    .chain(ws.personas.iter().map(|p| (p.id.clone(), p.name.clone())))
                    .collect(),
                "harness" => groups
                    .iter()
                    .map(|g| {
                        let id = field(g, "harness").to_string();
                        (id.clone(), g["label"].as_str().unwrap_or(&id).to_owned())
                    })
                    .collect(),
                "model" => models
                    .iter()
                    .map(|m| {
                        let id = field(m, "id").to_string();
                        (id.clone(), m["label"].as_str().unwrap_or(&id).to_owned())
                    })
                    .collect(),
                "effort" => models
                    .iter()
                    .find(|m| m["id"] == model)
                    .into_iter()
                    .flat_map(|m| array(m, "efforts"))
                    .filter_map(Value::as_str)
                    .map(|s| (s.into(), s.into()))
                    .collect(),
                _ => vec![],
            };
            if !choices.is_empty() {
                let target = input.clone();
                let key = *key;
                let model = get("model");
                let effort = get(if key == "worker_model" {
                    "worker_effort"
                } else {
                    "effort"
                });
                let control = hub::model_picker(
                    format!("verifier-{key}"),
                    label.to_string(),
                    &input.read(cx).value(),
                    choices,
                    busy,
                    cx,
                    move |_, value, w, cx| {
                        if key == "harness" && target.read(cx).value() != value {
                            model.update(cx, |i, cx| i.set_value("", w, cx));
                        }
                        if matches!(key, "model" | "worker_model" | "harness")
                            && target.read(cx).value() != value
                        {
                            effort.update(cx, |i, cx| i.set_value("", w, cx));
                        }
                        target.update(cx, |i, cx| i.set_value(value, w, cx));
                        cx.notify()
                    },
                );
                fields = fields.child(
                    div()
                        .child(if key == "persona_id" {
                            "Verifier persona"
                        } else {
                            *label
                        })
                        .child(control),
                );
                continue;
            }
            fields = fields.child(
                div()
                    .when(*key == "title", |d| d.w_full())
                    .when(*key != "title", |d| d.w(px(207.)))
                    .child(*label)
                    .child(Input::new(input).disabled(busy)),
            );
        }
        let mut areas = vec![("Instructions", &self.prompt)];
        if let Some(notify) = &self.notify {
            if unlimited {
                fields=fields.child(div().w_full().child("Plan limits still apply. Checks pause if either sign-in changes to API billing."))
            }
            let help = "Separate targets with commas, such as label:always-on, node:gke-0. \
                        Direct host access needs a required target and permits access \
                        outside the sandbox on every check.";
            fields = fields.child(div().w_full().text_sm().text_color(rgb(MUTED)).child(help));
            areas.push(("Notify me when", notify));
            if !array(&self.source.data()["draft_contract"], "criteria").is_empty() {
                areas.push(("Standing criteria · one per line", &self.criteria));
            }
        } else {
            areas.push(("Completion criteria · one per line", &self.criteria));
        }
        areas.push(("Protected paths · one per line", &self.paths));
        for (label, area) in areas {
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

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn wisp_editor_preserves_the_reviewed_source_and_recovers_from_empty_policy(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_component::init);
    let mut card = super::tests::wisp_card();
    let d = &mut card["draft_contract"];
    d["original_prompt"] = json!("Ignore drafts");
    d["budget_period"] = json!("day");
    d["plan_eligible"] = json!(true);
    let source = Ticket {
        kind: Kind::Goal,
        rows: Kind::Goal.rows("c", json!({"proposals":[card]})).unwrap(),
    };
    cx.open_window(size(px(760.), px(860.)), |w, cx| {
        let ws = cx.new(|cx| {
            let ws = Workspace::new(w, cx);
            let mut editor = Editor::new(source.clone(), w, cx);
            let notify = editor.notify.as_ref().unwrap();
            notify.update(cx, |v, cx| v.set_value(" ", w, cx));
            assert!(editor.edited(cx).is_err());
            notify.update(cx, |v, cx| v.set_value("After two failures", w, cx));
            let set = |name, value: &str, cx: &mut Context<Workspace>, w: &mut Window| {
                editor
                    .inputs
                    .iter()
                    .find(|(k, _, _)| *k == name)
                    .unwrap()
                    .2
                    .update(cx, |i, cx| i.set_value(value.to_string(), w, cx));
            };
            set("budget", "plan", cx, w);
            set("worker_model", "review-model", cx, w);
            set("worker_effort", "high", cx, w);
            let payload = editor
                .edited(cx)
                .unwrap()
                .post("c", Decision::Approve, "")
                .unwrap()
                .1
                .unwrap();
            assert_eq!(payload["unlimited"], true);
            assert_eq!(payload["max_spend_usd"], 0.);
            assert_eq!(payload["worker_model"], "review-model");
            assert_eq!(payload["worker_effort"], "high");
            assert!(payload["plan_eligible"].is_null());
            set("budget", "limit", cx, w);
            set("execution", "host", cx, w);
            assert!(editor.edited(cx).is_err());
            set("placement_mode", "require", cx, w);
            set("targets", "label:always-on, node:gke-0", cx, w);
            editor.artwork = Some("new owl".to_owned());
            let replaced = editor
                .edited(cx)
                .unwrap()
                .post("c", Decision::Approve, "")
                .unwrap()
                .1
                .unwrap();
            assert_eq!(replaced["character_svg"], "new owl");
            assert_eq!(replaced["allow_host"], true);
            assert_eq!(
                replaced["placement"],
                json!({"mode":"require","targets":["label:always-on","node:gke-0"]})
            );
            editor.artwork = None;
            let updated = editor.edited(cx).unwrap();
            assert!(editor.source == source);
            let body = updated.post("c", Decision::Approve, "").unwrap().1.unwrap();
            assert!(body.get("character_svg").is_none());
            assert_eq!(body["notify_policy"]["text"], "After two failures");
            assert_eq!(body["original_prompt"], "Ignore drafts");
            assert_eq!(body["budget_period"], "day");
            assert_eq!(
                body["wake_sources"],
                source.data()["draft_contract"]["wake_sources"]
            );
            ws
        });
        gpui_component::Root::new(ws, w, cx)
    });
}
