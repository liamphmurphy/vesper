//! Edit a snapshot in place. Keep all inputs alive through failed saves and reloads.
use super::*;
use crate::shell::placement;

pub(super) struct Editor {
    source: Value,
    values: Value,
    title: Entity<InputState>,
    prompt: Entity<TextareaState>,
    notify: Entity<TextareaState>,
    targets: Entity<InputState>,
    amount: Entity<InputState>,
    interval: Option<Entity<InputState>>,
    advanced: bool,
    pub(super) saving: bool,
    error: Option<&'static str>,
}

type Options = Vec<(String, String)>;

fn choices(group: &Value, model: Option<&str>) -> Options {
    let mut choices = vec![(String::new(), "Default".into())];
    for m in array(group, "models") {
        if let Some(id) = model {
            if m["id"] == id {
                choices.extend(
                    array(m, "efforts")
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|v| (v.into(), v.into())),
                );
            }
        } else {
            let id = string(m, "id");
            choices.push((id.clone(), m["label"].as_str().unwrap_or(&id).into()));
        }
    }
    choices
}

impl Editor {
    pub(super) fn id(&self) -> &str {
        field(&self.source, "id")
    }

    pub(super) fn new(source: Value, w: &mut Window, cx: &mut Cx) -> Self {
        let mut values = json!({});
        for k in [
            "updated_at",
            "worker_model",
            "worker_effort",
            "verifier_model",
            "verifier_effort",
        ] {
            values[k] = json!(field(&source, k));
        }
        values["worker_persona_id"] = source["worker_persona_id"].clone();
        values["access"] = json!(if source["read_only"] == true {
            "read"
        } else if source["allow_host"] == true {
            "host"
        } else {
            "microvm"
        });
        values["mode"] = json!(placement::mode(&source["placement"]));
        values["budget"] = json!(
            if source["unlimited"] == true && source["plan_eligible"] == true {
                "plan"
            } else {
                "limit"
            }
        );
        let mut line = |value: String| cx.new(|cx| InputState::new(w, cx).default_value(value));
        let title = line(string(&source, "title"));
        let targets = line(placement::list(&source["placement"]["targets"]));
        let amount = line(
            source["max_spend_usd"]
                .as_f64()
                .filter(|n| *n > 0.)
                .map(|n| n.to_string())
                .unwrap_or_default(),
        );
        let interval = source["interval_sec"].as_i64().map(|s| {
            let (value, unit) = if s % 3600 == 0 {
                (s / 3600, "3600")
            } else if s % 60 == 0 {
                (s / 60, "60")
            } else {
                (s, "1")
            };
            values["unit"] = json!(unit);
            line(value.to_string())
        });
        let prompt = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(3)
                .default_value(string(&source, "original_prompt"))
        });
        let notify = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(2)
                .default_value(string(&source["notify_policy"], "text"))
        });
        Self {
            source,
            values,
            title,
            prompt,
            notify,
            targets,
            amount,
            interval,
            advanced: false,
            saving: false,
            error: None,
        }
    }

    fn body(&self, cx: &App) -> Result<Value, &'static str> {
        let mut body = self.values.clone();
        let title = self.title.read(cx).value();
        let prompt = self.prompt.read(cx).value();
        if title.trim().is_empty() || prompt.trim().is_empty() {
            return Err("Enter a title and instructions.");
        }
        body["title"] = json!(title.trim());
        body["original_prompt"] = json!(prompt.trim());
        let notify = self.notify.read(cx).value();
        body["notify_policy"] = if notify.trim() == field(&self.source["notify_policy"], "text") {
            self.source["notify_policy"].clone()
        } else {
            json!({"text":notify.trim()})
        };
        let plan = body["budget"] == "plan";
        body["unlimited"] = json!(plan);
        body["max_spend_usd"] = if plan {
            json!(0.)
        } else {
            json!(
                self.amount
                    .read(cx)
                    .value()
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite() && *n > 0.)
                    .ok_or("Enter a positive spending limit.")?
            )
        };
        if let Some(interval) = &self.interval {
            body["interval_sec"] = json!(
                interval
                    .read(cx)
                    .value()
                    .trim()
                    .parse::<i32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .and_then(|n| n.checked_mul(field(&body, "unit").parse::<i32>().ok()?))
                    .ok_or("Enter a positive check interval.")?
            );
        }
        let host = body["access"] == "host";
        body["placement"] =
            placement::policy(field(&body, "mode"), &self.targets.read(cx).value(), host)?;
        body["read_only"] = json!(body["access"] == "read");
        body["allow_host"] = json!(host);
        for key in ["access", "mode", "budget", "unit"] {
            body.as_object_mut().unwrap().remove(key);
        }
        Ok(body)
    }

    fn picker(&self, key: &'static str, name: &'static str, options: Options, cx: &Cx) -> Div {
        stack().gap_1().child(label(name)).child(models::picker(
            format!("wisp-{key}"),
            name.into(),
            field(&self.values, key),
            options,
            self.saving,
            cx,
            move |s, value, _, cx| {
                if let Some(e) = &mut s.hub.tools.prefs.wisps.editor {
                    if e.values[key] != value
                        && let Some(prefix) = key.strip_suffix("_model")
                    {
                        e.values[format!("{prefix}_effort")] = json!("");
                    }
                    e.values[key] = if key == "worker_persona_id" && value.is_empty() {
                        Value::Null
                    } else {
                        json!(value)
                    };
                    cx.notify()
                }
            },
        ))
    }

    pub(super) fn view(&self, s: &Workspace, cx: &Cx) -> Div {
        let v = &self.source;
        let pick = |k, n, o| self.picker(k, n, o, cx);
        let field_input = |name: &'static str, i: &Entity<InputState>| {
            stack()
                .gap_1()
                .child(label(name))
                .child(Input::new(i).disabled(self.saving))
        };
        let model_row = |h, m, e| {
            let group = s
                .models
                .as_array()
                .into_iter()
                .flatten()
                .find(|g| g["available"] == true && g["harness"] == v[h])
                .unwrap_or(&Value::Null);
            row()
                .gap_3()
                .flex_wrap()
                .child(pick(m, "Model", choices(group, None)))
                .child(pick(
                    e,
                    "Effort",
                    choices(group, Some(field(&self.values, m))),
                ))
        };
        let mut people: Options = s
            .personas
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        if self.values["worker_persona_id"].is_null() {
            people.insert(0, ("".into(), "Chat default".into()))
        }
        let mut budget = vec![("limit".into(), "Spending limit".into())];
        if v["plan_eligible"] == true {
            budget.push(("plan".into(), "Unlimited".into()))
        }
        let mut access = vec![("read".into(), "Read only".into())];
        if v["source"] != "automatic" {
            access.extend(placement::executions())
        }
        let chat = string(v, "chat_id");
        let mut page = pref_body()
            .gap_3()
            .child(
                row()
                    .gap_3()
                    .child(crate::shell::character::wisp(
                        0,
                        v["character_svg"].as_str(),
                        field(v, "status"),
                        44.,
                    ))
                    .child(
                        field_input("Background task name", &self.title)
                            .flex_1()
                            .min_w_0(),
                    )
                    .when(valid(&chat), |v| {
                        v.child(
                            link("errand-chat", "Open chat", cx, move |s, w, cx| {
                                s.hub_open(&format!("/chat/{chat}"), w, cx)
                            })
                            .disabled(self.saving),
                        )
                    }),
            )
            .child(
                stack()
                    .gap_1()
                    .child(label("Instructions"))
                    .child(Textarea::new(&self.prompt).disabled(self.saving)),
            )
            .child(
                row()
                    .gap_3()
                    .flex_wrap()
                    .child(pick("worker_persona_id", "Persona", people))
                    .child(model_row("worker_harness", "worker_model", "worker_effort")),
            )
            .child(
                stack()
                    .gap_1()
                    .child(label("Notify me when"))
                    .child(Textarea::new(&self.notify).disabled(self.saving)),
            );
        let mut limits = row()
            .gap_3()
            .flex_wrap()
            .child(pick("budget", "Budget", budget));
        if self.values["budget"] != "plan" {
            let period = match field(v, "budget_period") {
                "total" => "Total ($)",
                "day" => "Daily ($)",
                "month" => "Monthly ($)",
                _ => "Weekly ($)",
            };
            limits = limits.child(field_input(period, &self.amount).w(rems(9.)));
        }
        if let Some(i) = &self.interval {
            limits = limits
                .child(field_input("Check every", i).w(rems(7.)))
                .child(pick(
                    "unit",
                    "Unit",
                    vec![
                        ("3600".into(), "Hours".into()),
                        ("60".into(), "Minutes".into()),
                        ("1".into(), "Seconds".into()),
                    ],
                ))
        }
        page = page.child(limits);
        if self.values["budget"] == "plan" {
            page = page.child(meta(
                "No background task spending cap. Plan limits still apply. Checks pause if plan sign-in expires."
            ));
        } else if v["plan_eligible"] != true {
            page = page.child(meta(
                "Unlimited requires plan sign-ins for both the worker and verifier.",
            ));
        }
        if self.interval.is_none() {
            page = page.child(meta("Ask in the original chat to change the wake rules."))
        }
        let mut routing =
            row()
                .gap_3()
                .flex_wrap()
                .child(pick("mode", "Placement", placement::modes()));
        let mut hints = Vec::new();
        if self.values["mode"] != "automatic" {
            let nodes = array(s.hub.data("Placement"), "nodes");
            let targets = self.targets.read(cx).value();
            let options = nodes
                .iter()
                .map(|n| {
                    (
                        format!("node:{}", field(n, "id")),
                        format!("{} · {}", field(n, "name"), field(n, "os")),
                    )
                })
                .collect::<Options>();
            if !options.is_empty() {
                let input = self.targets.clone();
                routing =
                    routing.child(stack().gap_1().child(label("Runner")).child(models::picker(
                        "wisp-node".into(),
                        "Runner".into(),
                        if targets.is_empty() {
                            "Choose runner"
                        } else {
                            &targets
                        },
                        options,
                        self.saving,
                        cx,
                        move |_, value, w, cx| {
                            input.update(cx, |i, cx| i.set_value(value, w, cx));
                            cx.notify()
                        },
                    )));
                for node in nodes {
                    if targets.split(',').map(str::trim).any(|t| {
                        t.strip_prefix("node:") == node["id"].as_str()
                            || t.strip_prefix("label:")
                                .is_some_and(|l| array(node, "labels").iter().any(|v| v == l))
                    }) {
                        hints.push(meta(placement::runner(node)));
                    }
                }
            }
            if self.advanced || nodes.is_empty() || targets.is_empty() {
                hints.push(field_input(
                    "Ordered targets · label:always-on, node:gke-0",
                    &self.targets,
                ));
            }
        }
        routing = routing.child(pick("access", "Access", access));
        page = page.child(rule()).child(routing).children(hints);
        if self.values["access"] == "host" {
            page = page.child(label(
                "Every check can access files and tools outside the sandbox.",
            ))
        }
        page = page.child(link(
            "wisp-more",
            if self.advanced {
                "Hide advanced settings"
            } else {
                "Advanced settings…"
            },
            cx,
            |s, _, cx| {
                if let Some(e) = &mut s.hub.tools.prefs.wisps.editor {
                    e.advanced = !e.advanced;
                    cx.notify()
                }
            },
        ));
        if self.advanced {
            page = page.child(label("Verification")).child(model_row(
                "verifier_harness",
                "verifier_model",
                "verifier_effort",
            ))
        }
        if let Some(error) = self.error {
            page = page.child(label(error).text_color(rgb(hig::RED)))
        }
        page.child(rule()).child(
            row()
                .gap_3()
                .flex_wrap()
                .child(meta("Changes apply at the next check.").flex_1())
                .child(
                    button("discard-wisp", "Discard")
                        .disabled(self.saving)
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.hub.tools.prefs.wisps.editor = None;
                            s.fetch_hub(ERRANDS, "persona-tasks".into(), w, cx);
                            cx.notify()
                        })),
                )
                .child(
                    button("save-wisp", "Save changes")
                        .primary()
                        .disabled(self.saving)
                        .on_click(cx.listener(|s, _, w, cx| s.save_errand(w, cx))),
                ),
        )
    }
}

impl Workspace {
    pub(super) fn edit_errand(&mut self, source: &Value, w: &mut Window, cx: &mut Cx) {
        let state = &mut self.hub.tools.prefs.wisps;
        if let Some(current) = state.editor.take() {
            state.drafts.insert(current.id().to_owned(), current);
        }
        state.editor = Some(
            state
                .drafts
                .remove(field(source, "id"))
                .unwrap_or_else(|| Editor::new(source.clone(), w, cx)),
        );
        cx.notify()
    }

    pub(super) fn save_errand(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(e) = &mut self.hub.tools.prefs.wisps.editor else {
            return;
        };
        if e.saving {
            return;
        }
        let body = match e.body(cx) {
            Ok(v) => v,
            Err(err) => {
                e.error = Some(err);
                cx.notify();
                return;
            }
        };
        let id = string(&e.source, "id");
        e.saving = true;
        e.error = None;
        self.request(
            Method::PUT,
            format!("/api/v1/persona-tasks/{id}"),
            Some(body),
            w,
            cx,
            move |s, result, w, cx| {
                let state = &mut s.hub.tools.prefs.wisps;
                let Some(e) = state.editor.as_mut().filter(|e| e.id() == id) else {
                    return;
                };
                match result {
                    Ok(value) if value["id"] == id => {
                        state.editor = None;
                        s.fetch_hub(ERRANDS, "persona-tasks".into(), w, cx);
                        s.refresh_visible_wisps(w, cx);
                    }
                    _ => {
                        e.saving = false;
                        e.error = Some("Couldn’t save. Check your choices or discard and reopen the latest background task.");
                    }
                }
                cx.notify()
            },
        );
    }
}
