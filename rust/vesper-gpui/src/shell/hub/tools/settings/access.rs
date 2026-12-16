use super::models::picker;
use super::*;
use vesper_client_chat::chat::composer_modes::cc_chat_picker_effort_label;

// Harness and model must be changed together. A model ID can exist on two
// harnesses, and the API rejects Auto paired with a specific harness.
fn persona_model_patch(revision: i64, key: &str) -> Value {
    let (harness, model) = key.split_once('/').unwrap_or(("", "auto"));
    json!({"revision":revision,"default_harness":harness,"default_model":model,"default_effort":"default"})
}

impl Workspace {
    pub(super) fn persona_defaults(&self, v: &Value, cx: &Cx) -> Div {
        let id = field(v, "id");
        let rev = n(v, "revision");
        let harness = field(v, "default_harness");
        let model = field(v, "default_model");
        let busy = self.saving_setting("Personas");
        let mut choices = vec![(String::new(), "Auto".into())];
        let mut efforts = vec![(String::new(), "Automatic".into())];
        for g in self.hub.data("Models").as_array().into_iter().flatten() {
            let h = field(g, "harness");
            for m in array(g, "models") {
                let key = field(m, "id");
                if h.is_empty() || key.is_empty() {
                    continue;
                }
                let label = m["label"].as_str().filter(|v| !v.is_empty()).unwrap_or(key);
                choices.push((
                    format!("{h}/{key}"),
                    format!("{} · {label}", field(g, "label")),
                ));
                if h == harness && key == model {
                    for e in lines(m, "efforts") {
                        if !e.is_empty() && e != "default" {
                            efforts.push((e.clone(), cc_chat_picker_effort_label(e)));
                        }
                    }
                }
            }
        }
        let path = format!("personas/{id}");
        let selected = if model.is_empty() {
            String::new()
        } else {
            format!("{harness}/{model}")
        };
        let model_picker = picker(
            format!("model-{id}"),
            "Default model".into(),
            &selected,
            choices,
            busy || self.saving_setting("Models"),
            cx,
            move |s, key, w, cx| {
                s.hub_write(
                    Method::PATCH,
                    path.clone(),
                    Some(persona_model_patch(rev, &key)),
                    w,
                    cx,
                )
            },
        );
        let mut d = row().flex_wrap().child(
            stack()
                .gap_1()
                .items_start()
                .child(muted("Default model"))
                .child(model_picker),
        );
        if efforts.len() > 1 || !field(v, "default_effort").is_empty() {
            let path = format!("personas/{id}");
            let effort = picker(
                format!("effort-{id}"),
                "Reasoning effort".into(),
                field(v, "default_effort"),
                efforts,
                busy,
                cx,
                move |s, value, w, cx| {
                    s.hub_write(
                        Method::PATCH,
                        path.clone(),
                        Some(json!({"revision":rev,"default_effort":value})),
                        w,
                        cx,
                    )
                },
            );
            d = d.child(
                stack()
                    .gap_1()
                    .items_start()
                    .child(muted("Reasoning effort"))
                    .child(effort),
            );
        }
        if v["capabilities"]["images"] == true {
            let options = [
                ("", "Workspace"),
                ("auto", "Auto"),
                ("codex", "Codex"),
                ("antigravity", "Antigravity"),
                ("gemini", "Gemini API"),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
            let path = format!("personas/{id}");
            let caps = v["capabilities"].clone();
            let engine = picker(
                format!("engine-{id}"),
                "Image engine".into(),
                field(&v["capabilities"], "image_engine"),
                options,
                busy,
                cx,
                move |s, value, w, cx| {
                    let mut next = caps.clone();
                    next["image_engine"] = json!(value);
                    s.hub_write(
                        Method::PATCH,
                        path.clone(),
                        Some(json!({"revision":rev,"capabilities":next})),
                        w,
                        cx,
                    )
                },
            );
            d = d.child(
                stack()
                    .gap_1()
                    .items_start()
                    .child(muted("Image engine"))
                    .child(engine),
            );
        }
        d
    }

    pub(super) fn connector_policies(&self, v: &Value, cx: &Cx) -> Div {
        let id = field(v, "id");
        let tools = array(v, "tools");
        if tools.is_empty() {
            return muted("No tools discovered. Test the connection to refresh.");
        }
        let open = self.hub.tools.prefs.expanded_connector.as_deref() == Some(id);
        let target = (!open).then(|| id.to_owned());
        let mut d = stack().gap_2().child(
            row()
                .child(label(format!("{} tools", tools.len())).flex_1())
                .child(link(
                    SharedString::from(format!("policies-{id}")),
                    if open {
                        "Hide policies"
                    } else {
                        "Tool policies"
                    },
                    cx,
                    move |s, _, _| s.hub.tools.prefs.expanded_connector = target.clone(),
                )),
        );
        if open {
            for (i, tool) in tools.iter().enumerate() {
                let name = string(tool, "name");
                let path = format!("connectors/{id}");
                let rev = n(v, "revision");
                let connector = string(v, "name");
                let options = [("ask", "Ask"), ("allow", "Allow"), ("off", "Off")]
                    .into_iter()
                    .map(|(k, v)| (k.into(), v.into()))
                    .collect();
                let info = stack()
                    .flex_1()
                    .gap_1()
                    .child(label(name.clone()))
                    .child(muted(string(tool, "description")).truncate());
                let policy = picker(
                    format!("policy-{id}-{i}"),
                    name.clone(),
                    field(tool, "policy"),
                    options,
                    self.saving_setting("Connectors"),
                    cx,
                    move |s, value, _, cx| {
                        let action = match value.as_str() {
                            "allow" => "Allow without asking",
                            "ask" => "Ask before use",
                            _ => "Disable",
                        };
                        s.ask(
                            format!("{action} · {connector} / {name}?"),
                            Method::PATCH,
                            path.clone(),
                            Some(json!({"revision":rev,"policies":{(name.clone()):value}})),
                            cx,
                        )
                    },
                );
                d = d.child(row().child(info).child(policy));
            }
        }
        d
    }
}

#[cfg(test)]
#[test]
fn persona_auto_clears_harness_and_effort_and_model_ids_can_contain_slashes() {
    assert_eq!(
        persona_model_patch(4, "local/team/model"),
        json!({"revision":4,"default_harness":"local","default_model":"team/model","default_effort":"default"})
    );
    assert_eq!(
        persona_model_patch(5, ""),
        json!({"revision":5,"default_harness":"","default_model":"auto","default_effort":"default"})
    );
}
