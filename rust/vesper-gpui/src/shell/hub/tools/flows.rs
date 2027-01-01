mod automation;
mod diagram;
use super::*;
use vesper_client_scenes::node_graph::workflows::*;
#[derive(Default)]
pub(super) struct Flow {
    pub(super) workflow: Option<String>,
    pub(super) run: Option<String>,
    pub(super) node: String,
    graph_scroll: ScrollHandle,
    zoom: Option<f32>,
    follow: bool,
    history: bool,
    section: usize,
    editor_tab: usize,
    inspector_hidden: bool,
    connect_open: bool,
    launch: bool,
}
impl Flow {
    pub(super) fn select(&mut self, id: &str) {
        *self = Self {
            workflow: Some(id.into()),
            ..Default::default()
        }
    }
    pub(super) fn keys(&self) -> Keys {
        let mut k = vec![
            ("Automation", "workflows".into()),
            ("Workflows", "workflow-runs".into()),
        ];
        match self.section {
            1 => k.push(("Triggers", "automations/triggers".into())),
            2 => k.push(("Blueprints", "automations/templates".into())),
            3 => k.push(("Event log", "automations/events?limit=60".into())),
            _ => {}
        }
        if let Some(id) = &self.run {
            k.push(("Run", format!("workflow-runs/{id}")))
        } else if self.workflow.is_some() {
            k.push(("Schedules", "scheduled-tasks".into()));
            k.push(("Personas", "personas".into()));
            k.push(("Models", "chat-models".into()));
            if self.launch {
                k.push((
                    "Chats",
                    "chats?archived=false&space=all&persona_id=all".into(),
                ))
            }
        }
        k
    }
}
pub(super) fn active(run: &Value) -> bool {
    ng_workflow_run_active(string(run, "state"))
}
pub(super) fn as_graph(g: &Value) -> NgWorkflowGraphInput {
    let nodes = array(g, "nodes")
        .iter()
        .map(|v| {
            let c = &v["config"];
            let get = |k: &str| c[k].as_str().map(str::to_owned);
            NgWorkflowNodeInput {
                id: string(v, "id"),
                title: string(v, "title"),
                node_type: string(v, "type"),
                x: v["x"].as_f64(),
                y: v["y"].as_f64(),
                trigger_kind: get("trigger_kind"),
                check: c["check"].as_bool(),
                retry_from: get("retry_from"),
                images: c["images"].as_bool(),
                image_engine: get("image_engine"),
                harness_override: get("harness_override"),
                web: c["web"].as_bool(),
                tool_scopes: lines(c, "tool_scopes"),
                condition_op: get("condition_op"),
                condition_field: get("condition_field"),
                condition_value: get("condition_value"),
                action_kind: get("action_kind"),
                requires_check: get("requires_check"),
                max_attempts: c["max_attempts"].as_i64(),
                show: lines(c, "show"),
                path: get("path"),
                item_title: get("title"),
                config_fingerprint: c.to_string(),
            }
        })
        .collect();
    let edges = array(g, "edges")
        .iter()
        .map(|e| NgWorkflowEdgeInput {
            from: string(e, "from"),
            to: string(e, "to"),
            condition: e["condition"].as_str().map(str::to_owned),
            label: e["label"].as_str().map(str::to_owned),
        })
        .collect();
    NgWorkflowGraphInput { nodes, edges }
}
fn connect(g: &mut Value, from: &str, to: &str, condition: &str) -> Result<(), String> {
    if !ng_workflow_can_connect(as_graph(g), from.into(), to.into()) {
        return Err(
            "That connection would duplicate a path, create a cycle or use an invalid endpoint."
                .into(),
        );
    }
    g["edges"]
        .as_array_mut()
        .ok_or("Missing edges")?
        .push(json!({"from":from,"to":to,"condition":condition}));
    Ok(())
}
pub(super) fn step_name(graph: &Value, id: &str) -> String {
    array(graph, "nodes")
        .iter()
        .find(|v| v["id"] == id)
        .map(|v| field(v, "title"))
        .filter(|s| !s.is_empty())
        .unwrap_or(id)
        .to_owned()
}

fn remove(g: &mut Value, id: &str) {
    if array(g, "nodes")
        .iter()
        .any(|v| v["id"] == id && v["type"] == "trigger")
    {
        return;
    }
    if let Some(a) = g["nodes"].as_array_mut() {
        a.retain(|v| v["id"] != id)
    }
    if let Some(a) = g["edges"].as_array_mut() {
        a.retain(|v| v["from"] != id && v["to"] != id)
    }
}
impl Workspace {
    pub(super) fn flow_written(&mut self, path: &str, v: &Value) {
        let flow = &mut self.hub.tools.flow;
        if path.ends_with("/test") {
            self.hub.notice = Some(format!(
                "Dry run · {}  {}",
                field(v, "status"),
                field(v, "reason")
            ));
            return;
        }
        if path.ends_with("/install") && valid(field(&v["workflow"], "id")) {
            flow.select(field(&v["workflow"], "id"));
            return;
        }
        if path.starts_with("chats/") && valid(field(v, "id")) {
            flow.run = Some(string(v, "id"));
            flow.launch = false
        } else if path == "workflows" && valid(field(v, "id")) {
            flow.select(field(v, "id"))
        } else if path.starts_with("workflows/") && v["draft"].is_object() {
            if let Some(a) = self
                .hub
                .data
                .get_mut("Automation")
                .and_then(|d| d["workflows"].as_array_mut())
                && let Some(old) = a.iter_mut().find(|r| r["id"] == v["id"])
            {
                *old = v.clone()
            }
        } else if path.starts_with("workflows/") && v.is_null() {
            *flow = Flow::default()
        }
    }
    pub(super) fn flow_breadcrumb(&self, cx: &Cx) -> Div {
        let f = &self.hub.tools.flow;
        let current = if let Some(id) = &f.run {
            let r = self.hub.data("Run");
            if r["id"] == *id && !field(r, "name").is_empty() {
                Some(string(r, "name"))
            } else {
                Some("Run detail".into())
            }
        } else if let Some(key) = &f.workflow {
            self.hub
                .rows("Automation", "workflows")
                .iter()
                .find(|v| v["id"] == *key)
                .map(|v| string(v, "name"))
        } else if f.history {
            Some("Run history".into())
        } else if f.section > 0 {
            ["", "Event triggers", "Templates", "Activity log"]
                .get(f.section)
                .map(|s| (*s).to_owned())
        } else {
            None
        };
        let Some(title) = current else {
            return row().child(label("Workflows"));
        };
        row()
            .gap_1()
            .child(
                link("crumb-workflows", "Workflows", cx, |s, w, cx| {
                    s.hub.tools.flow = Flow::default();
                    s.choose_tool(Route::Workflows, w, cx);
                })
                .text_color(rgb(MUTED)),
            )
            .child(muted("/"))
            .child(label(title).truncate())
    }
    pub(super) fn flow_side(&self, cx: &Cx) -> Div {
        let f = &self.hub.tools.flow;
        let workflows = self.hub.rows("Automation", "workflows");
        let run_count = self.hub.rows("Workflows", "runs").len();
        stack()
            .gap_1()
            .child(sidebar_group("AUTOMATION"))
            .child(
                side_item(
                    "all-flows",
                    if workflows.is_empty() {
                        "All workflows".into()
                    } else {
                        format!("All workflows ({})", workflows.len())
                    },
                    f.section == 0 && !f.history && f.workflow.is_none() && f.run.is_none(),
                )
                .on_click(cx.listener(|s, _, w, cx| {
                    s.hub.tools.flow = Flow::default();
                    s.choose_tool(Route::Workflows, w, cx)
                })),
            )
            .child(
                side_item(
                    "all-runs",
                    if run_count == 0 {
                        "Run history".into()
                    } else {
                        format!("Run history ({run_count})")
                    },
                    f.history || f.run.is_some(),
                )
                .on_click(cx.listener(|s, _, w, cx| {
                    s.hub.tools.flow = Flow {
                        history: true,
                        ..Default::default()
                    };
                    s.choose_tool(Route::Workflows, w, cx)
                })),
            )
            .children(
                ["Event triggers", "Templates", "Activity log"]
                    .into_iter()
                    .enumerate()
                    .filter(|&(n, _)| self.shows_flow_section(n + 1))
                    .map(|(n, title)| {
                        side_item(title, title, f.section == n + 1).on_click(cx.listener(
                            move |s, _, w, cx| {
                                s.hub.tools.flow = Flow {
                                    section: n + 1,
                                    ..Default::default()
                                };
                                s.choose_tool(Route::Workflows, w, cx)
                            },
                        ))
                    }),
            )
            .when(!workflows.is_empty(), |d| {
                d.child(div().h(px(1.)).bg(rgb(hig::LINE)).mx_2().my_2())
                    .child(sidebar_group("YOUR WORKFLOWS"))
                    .children(workflows.iter().enumerate().map(|(i, v)| {
                        let id = string(v, "id");
                        let published =
                            n(v, "published_version") > 0 && v["unpublished_changes"] != true;
                        let dot = div()
                            .size(px(7.))
                            .rounded_full()
                            .flex_none()
                            .bg(rgb(if published { GREEN } else { GOLD }));
                        side_item_led(
                            ("flow", i),
                            string(v, "name"),
                            f.workflow.as_ref() == Some(&id),
                            dot,
                        )
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.hub_open(&format!("/workflows/{id}"), w, cx)
                        }))
                    }))
            })
            .child(
                div().px_1().pt_3().child(
                    link("side-new-flow", "+ New workflow", cx, |s, w, cx| {
                        s.flow_form(None, w, cx)
                    })
                    .outline()
                    .w_full(),
                ),
            )
    }
    pub(super) fn flow_form(&mut self, old: Option<Value>, w: &mut Window, cx: &mut Cx) {
        let data = old.unwrap_or_default();
        let id = string(&data, "id");
        self.form(
            if id.is_empty() {
                "New workflow"
            } else {
                "Edit workflow"
            },
            "Save",
            vec![
                item("Name", field(&data, "name")),
                area("Description", field(&data, "description")),
            ],
            w,
            cx,
            move |s, v, w, cx| {
                let (method, path) = if id.is_empty() {
                    (Method::POST, "workflows".into())
                } else {
                    (Method::PATCH, format!("workflows/{id}"))
                };
                s.hub_write(
                    method,
                    path,
                    Some(json!({"name":required(&v["Name"])?,"description":v["Description"],"expected_updated_at":data["updated_at"]})),
                    w,
                    cx,
                );
                Ok(())
            },
        )
    }
    pub(super) fn edit_node(
        &mut self,
        flow: &Value,
        mut node: Value,
        new: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let key = string(flow, "id");
        let id = string(&node, "id");
        let ty = string(&node, "type");
        let original = flow["draft"].clone();
        let mut fields = vec![item("Title", field(&node, "title"))];
        let options: &[(&str, &str)] = match ty.as_str() {
            "agent" | "enrich" => &[
                ("Prompt", "prompt"),
                ("Step persona", "persona_id"),
                ("Harness override", "harness_override"),
                ("Model override", "model_override"),
            ],
            "trigger" => &[("Trigger kind", "trigger_kind")],
            "gate" => &[
                ("Prompt", "prompt"),
                ("Retry from", "retry_from"),
                ("Required check", "requires_check"),
            ],
            "branch" => &[
                ("Field", "condition_field"),
                ("Condition", "condition_op"),
                ("Value", "condition_value"),
            ],
            "action" => &[("Action kind", "action_kind")],
            "wiki" => &[("Path", "path"), ("Mode", "mode")],
            _ => &[("Title for output", "title")],
        };
        let mut config = node["config"].take();
        let gate = ty == "gate";
        if gate {
            fields.push(item("Review limit", n(&config, "max_attempts").to_string()));
            if let Some(map) = config.as_object_mut() {
                map.remove("max_attempts");
            }
        }
        let branch = ty == "branch";
        if branch {
            fields.push(item(
                "Case sensitive",
                if config["case_sensitive"] == true {
                    "Yes"
                } else {
                    "No"
                },
            ));
            if let Some(map) = config.as_object_mut() {
                map.remove("case_sensitive");
            }
        }
        for &(name, k) in options {
            fields.push(if k == "prompt" {
                area(name, field(&config, k))
            } else {
                item(name, field(&config, k))
            });
            if let Some(o) = config.as_object_mut() {
                o.remove(k);
            }
        }
        fields.push(area(
            "Additional configuration · JSON",
            serde_json::to_string_pretty(&config).unwrap(),
        ));
        let parent = if new && array(&original, "nodes").len() == 1 {
            string(&original["nodes"][0], "id")
        } else if new {
            self.hub.tools.flow.node.clone()
        } else {
            String::new()
        };
        self.form(
            format!("{} · {id}", ng_workflow_node_label(ty)),
            "Save draft",
            fields,
            w,
            cx,
            move |s, v, w, cx| {
                let mut config: Value = serde_json::from_str(&v["Additional configuration · JSON"])
                    .map_err(|e| e.to_string())?;
                if !config.is_object() {
                    return Err("Use a JSON object for additional configuration.".into());
                }
                for &(name, k) in options {
                    if !v[name].is_empty() {
                        config[k] = json!(v[name])
                    }
                }
                if gate {
                    config["max_attempts"] = json!(number(&v["Review limit"], 0, 5)?);
                }
                if branch {
                    config["case_sensitive"] = json!(v["Case sensitive"] == "Yes")
                }
                let mut node = node.clone();
                node["title"] = json!(required(&v["Title"])?);
                node["config"] = config;
                let mut g = original.clone();
                if new {
                    g["nodes"].as_array_mut().ok_or("Missing graph")?.push(node);
                    if !parent.is_empty()
                        && ng_workflow_can_connect(as_graph(&g), parent.clone(), id.clone())
                    {
                        connect(&mut g, &parent, &id, "")?
                    }
                } else if let Some(x) = g["nodes"]
                    .as_array_mut()
                    .and_then(|a| a.iter_mut().find(|v| v["id"] == id))
                {
                    *x = node
                }
                s.hub.tools.flow.node = id.clone();
                s.save_graph(&key, &original, g, w, cx)
            },
        )
    }
    fn save_graph(
        &mut self,
        id: &str,
        original: &Value,
        g: Value,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Result<(), String> {
        let Some(workflow) = self
            .hub
            .rows("Automation", "workflows")
            .iter()
            .find(|it| it["id"] == id && it["draft"] == *original)
        else {
            return Err("The workflow changed. Reopen the step to use the latest draft.".into());
        };
        self.hub_write(
            Method::PATCH,
            format!("workflows/{id}"),
            Some(json!({"graph":g,"expected_updated_at":workflow["updated_at"]})),
            w,
            cx,
        );
        Ok(())
    }

    fn edge_form(&mut self, flow: &Value, from: &str, to: &str, w: &mut Window, cx: &mut Cx) {
        let original = flow["draft"].clone();
        let key = string(flow, "id");
        let index = array(&original, "edges")
            .iter()
            .position(|e| e["from"] == from && e["to"] == to);
        let edge = index.map(|i| &original["edges"][i]).unwrap_or(&Value::Null);
        let branch = array(&original, "nodes")
            .iter()
            .any(|n| n["id"] == from && n["type"] == "branch");
        let mut fields = vec![item("Connection label", field(edge, "label"))];
        if branch {
            let cond = field(edge, "condition");
            let value = cond.strip_prefix("match:");
            fields.push(item(
                "Branch route",
                if value.is_some() {
                    "match"
                } else if cond.is_empty() {
                    "always"
                } else {
                    cond
                },
            ));
            fields.push(item("Match value", value.unwrap_or_default()));
        }
        let title = format!(
            "{} → {}",
            step_name(&original, from),
            step_name(&original, to)
        );
        let (from, to) = (from.to_owned(), to.to_owned());
        self.form(
            title,
            if index.is_some() {
                "Save connection"
            } else {
                "Connect"
            },
            fields,
            w,
            cx,
            move |s, v, w, cx| {
                let cond = match v.get("Branch route").map(String::as_str) {
                    None | Some("always") => String::new(),
                    Some("match") => format!("match:{}", required(&v["Match value"])?),
                    Some(k @ ("true" | "false" | "default")) => k.to_owned(),
                    _ => return Err("Choose a branch condition.".into()),
                };
                let mut next = original.clone();
                let idx = if let Some(i) = index {
                    i
                } else {
                    connect(&mut next, &from, &to, &cond)?;
                    array(&next, "edges").len() - 1
                };
                next["edges"][idx]["condition"] = json!(cond);
                next["edges"][idx]["label"] = json!(v["Connection label"].trim());
                s.save_graph(&key, &original, next, w, cx)
            },
        );
    }
    fn flow_inspector(&self, v: &Value, docked: bool, cx: &Cx) -> Div {
        let key = string(v, "id");
        let g = &v["draft"];
        let f = &self.hub.tools.flow;
        let selected = array(g, "nodes").iter().find(|n| n["id"] == f.node);
        let mut inner = stack().gap_3();

        if let Some(node) = selected {
            let node = node.clone();
            let flow = v.clone();
            let node_id = string(&node, "id");
            let node_type = string(&node, "type");
            let (accent, _, glyph) = diagram::node_visual(&node);
            let cfg = &node["config"];

            // Inspector step header
            let mut header = row()
                .gap_2()
                .child(hig::tile(glyph, accent, 32.))
                .child(
                    stack()
                        .flex_1()
                        .child(label(string(&node, "title")).text_size(px(15.)).truncate())
                        .child(muted(format!("{node_id} · {node_type}")).truncate()),
                )
                .child(
                    link("edit", "Edit step", cx, {
                        let node = node.clone();
                        let flow = flow.clone();
                        move |s, w, cx| s.edit_node(&flow, node.clone(), false, w, cx)
                    })
                    .outline(),
                );
            if node["type"] != "trigger" {
                let mut graph = g.clone();
                remove(&mut graph, &f.node);
                let id = key.clone();
                let revision = v["updated_at"].clone();
                let name = step_name(g, &f.node);
                header = header.child(
                    Button::new("remove")
                        .small()
                        .ghost()
                        .icon(hig::icon(Glyph::Trash, RED, 14.))
                        .accessibility_label("Remove step and its connections")
                        .tooltip("Remove step and its connections…")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.ask(
                                format!("Remove “{name}” and all its connections from the draft?"),
                                Method::PATCH,
                                format!("workflows/{id}"),
                                Some(json!({"graph":graph,"expected_updated_at":revision})),
                                cx,
                            )
                        })),
                );
            }
            inner = inner
                .child(header)
                .child(div().h(px(1.)).bg(rgb(hig::LINE)));

            // Structured configuration preview matching the selected step type.
            let prompt_text = field(cfg, "prompt");
            if !prompt_text.is_empty() {
                let prompt_label = if node_type == "gate" {
                    "Review instructions"
                } else {
                    "Prompt"
                };
                let preview: String = prompt_text.chars().take(240).collect();
                let suffix = if prompt_text.chars().count() > 240 {
                    "…"
                } else {
                    ""
                };
                inner = inner.child(
                    stack()
                        .gap_1()
                        .child(muted(prompt_label).font_weight(FontWeight::MEDIUM))
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .p_3()
                                .rounded(px(8.))
                                .bg(rgb(SURFACE))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .text_size(px(12.5))
                                .text_color(rgb(TEXT))
                                .child(format!("{preview}{suffix}")),
                        ),
                );
            }
            if node_type == "gate" {
                let retry = field(cfg, "retry_from");
                let max = cfg["max_attempts"].as_i64().unwrap_or(0);
                let mut meta_row = row().gap_2();
                if !retry.is_empty() {
                    meta_row = meta_row.child(
                        stack().flex_1().gap_1().child(muted("Retry from")).child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded(px(7.))
                                .bg(rgb(SURFACE))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .text_size(px(12.5))
                                .child(step_name(g, retry)),
                        ),
                    );
                }
                if max > 0 {
                    meta_row = meta_row.child(
                        stack().w(px(90.)).gap_1().child(muted("Max tries")).child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded(px(7.))
                                .bg(rgb(SURFACE))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .text_size(px(12.5))
                                .child(max.to_string()),
                        ),
                    );
                }
                if !retry.is_empty() || max > 0 {
                    inner = inner.child(meta_row);
                }
                let shown = lines(cfg, "show");
                if !shown.is_empty() {
                    inner =
                        inner.child(stack().gap_1().child(muted("Shown outputs")).child(
                            row().flex_wrap().gap_1().children(
                                shown.into_iter().map(|sid| chip(step_name(g, &sid), BLUE)),
                            ),
                        ));
                }
            } else if node_type == "agent" || node_type == "enrich" {
                let mut badges = Vec::new();
                if cfg["images"] == true {
                    let engine = field(cfg, "image_engine");
                    badges.push((
                        if engine.is_empty() {
                            "Image generation".into()
                        } else {
                            format!("Images · {engine}")
                        },
                        BLUE,
                    ));
                }
                if cfg["web"] == true {
                    badges.push(("Web search".into(), GREEN));
                }
                if !field(cfg, "harness_override").is_empty() {
                    badges.push((
                        format!("Harness: {}", field(cfg, "harness_override")),
                        hig::VIOLET,
                    ));
                }
                if !field(cfg, "model_override").is_empty() {
                    badges.push((format!("Model: {}", field(cfg, "model_override")), MUTED));
                }
                if !badges.is_empty() {
                    inner = inner.child(
                        row()
                            .flex_wrap()
                            .gap_1()
                            .children(badges.into_iter().map(|(text, c)| chip(text, c))),
                    );
                }
            } else if node_type == "branch" {
                let cond = format!(
                    "{} {} {}",
                    field(cfg, "condition_field"),
                    field(cfg, "condition_op"),
                    field(cfg, "condition_value")
                )
                .trim()
                .to_owned();
                if !cond.is_empty() {
                    inner = inner.child(
                        stack()
                            .gap_1()
                            .child(muted("Condition"))
                            .child(chip(cond, hig::VIOLET)),
                    );
                }
            } else if node_type == "wiki" && !field(cfg, "path").is_empty() {
                inner = inner.child(
                    stack()
                        .gap_1()
                        .child(muted("Knowledge path"))
                        .child(chip(string(cfg, "path"), GREEN)),
                );
            }

            // Connections section
            inner = inner.child(div().h(px(1.)).bg(rgb(hig::LINE)));
            let mut outgoing = Vec::new();
            let mut connectable = Vec::new();
            for (i, target) in array(g, "nodes").iter().enumerate() {
                let from = f.node.clone();
                let to = string(target, "id");
                let name = step_name(g, &to);
                if let Some(index) = array(g, "edges")
                    .iter()
                    .position(|e| e["from"] == from && e["to"] == to)
                {
                    outgoing.push((i, index, from, to, name));
                } else if ng_workflow_can_connect(as_graph(g), from.clone(), to.clone()) {
                    connectable.push((i, from, to, name));
                }
            }

            inner = inner.child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(MUTED))
                            .child("CONNECTIONS"),
                    )
                    .when(!connectable.is_empty(), |r| {
                        let open = f.connect_open;
                        r.child(link(
                            "toggle-connect",
                            if open { "Done" } else { "+ Connect" },
                            cx,
                            |s, _, _| {
                                s.hub.tools.flow.connect_open = !s.hub.tools.flow.connect_open;
                            },
                        ))
                    }),
            );

            // Incoming edges
            let incoming: Vec<String> = array(g, "edges")
                .iter()
                .filter(|e| e["to"] == node_id)
                .map(|e| step_name(g, field(e, "from")))
                .collect();
            if !incoming.is_empty() {
                inner = inner.child(row().flex_wrap().gap_1().children(incoming.into_iter().map(
                    |from_name| {
                        muted(format!("← {from_name}"))
                            .px_2()
                            .py_1()
                            .rounded(px(6.))
                            .bg(rgb(SURFACE))
                    },
                )));
            }

            for (i, index, from, to, name) in outgoing {
                let edge = &g["edges"][index];
                let condition = field(edge, "condition");
                let caption = field(edge, "label");
                let flow_for_edge = v.clone();
                let open = {
                    let from = from.clone();
                    let to = to.clone();
                    move |s: &mut Workspace, w: &mut Window, cx: &mut Cx| {
                        s.edge_form(&flow_for_edge, &from, &to, w, cx)
                    }
                };
                let mut graph = g.clone();
                graph["edges"].as_array_mut().unwrap().remove(index);
                let endpoint = format!("{} → {name}", step_name(g, &from));
                let id = key.clone();
                let revision = v["updated_at"].clone();
                let route_note = [
                    if condition.is_empty() {
                        if node_type == "gate" {
                            "On approve"
                        } else {
                            "Always"
                        }
                    } else {
                        condition
                    },
                    caption,
                ]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");

                inner = inner.child(
                    row()
                        .flex_wrap()
                        .p_2()
                        .rounded(px(8.))
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(
                            stack()
                                .flex_1()
                                .min_w(px(110.))
                                .child(label(format!("→ {name}")).truncate())
                                .child(
                                    muted(route_note)
                                        .text_color(rgb(if node_type == "gate" {
                                            GREEN
                                        } else {
                                            MUTED
                                        }))
                                        .truncate(),
                                ),
                        )
                        .child(link(("edge", i), "Edit…", cx, open))
                        .child(
                            link(("disconnect", i), "Disconnect…", cx, move |s, _, cx| {
                                s.ask(
                                    format!("Disconnect {endpoint} from the draft?"),
                                    Method::PATCH,
                                    format!("workflows/{id}"),
                                    Some(json!({"graph":graph,"expected_updated_at":revision})),
                                    cx,
                                )
                            })
                            .accessibility_label(format!("Disconnect {name}"))
                            .text_color(rgb(RED)),
                        ),
                );
            }

            // Show gate retry target card when configured.
            if node_type == "gate" && !field(cfg, "retry_from").is_empty() {
                let retry_name = step_name(g, field(cfg, "retry_from"));
                let max = cfg["max_attempts"].as_i64().unwrap_or(0);
                let note = if max > 0 {
                    format!("On request changes · up to {max}×")
                } else {
                    "On request changes".into()
                };
                inner = inner.child(
                    stack()
                        .p_2()
                        .rounded(px(8.))
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(GOLD).opacity(0.4))
                        .child(label(format!("↺ {retry_name}")))
                        .child(muted(note).text_color(rgb(GOLD))),
                );
            }

            if f.connect_open && !connectable.is_empty() {
                let mut available = row().flex_wrap().gap_1();
                for (i, from, to, name) in connectable {
                    let flow_for_connect = v.clone();
                    available = available.child(
                        link(("connect", i), format!("+ {name}"), cx, move |s, w, cx| {
                            s.edge_form(&flow_for_connect, &from, &to, w, cx)
                        })
                        .outline(),
                    );
                }
                inner = inner.child(
                    stack()
                        .gap_1()
                        .p_2()
                        .rounded(px(8.))
                        .bg(rgb(hig::SUNKEN))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(muted("Connect to step"))
                        .child(available),
                );
            }
        } else {
            inner = inner.child(card().child(label("No step selected")).child(muted(
                "Click any step on the canvas to inspect its prompt, settings and connections.",
            )));
        }

        // Keep destructive workflow deletion accessible at the bottom of the inspector.
        let wf_name = string(v, "name");
        let wf_key = key.clone();
        inner = inner.child(
            div()
                .mt_2()
                .pt_3()
                .border_t_1()
                .border_color(rgb(hig::LINE))
                .child(
                    link("delete", "Delete workflow…", cx, move |s, _, cx| {
                        s.ask(
                            format!("Delete “{wf_name}”? This permanently removes the workflow, including its draft, published versions and automations. You can’t undo this."),
                            Method::DELETE,
                            format!("workflows/{wf_key}"),
                            None,
                            cx,
                        )
                    })
                    .text_color(rgb(RED)),
                ),
        );

        let panel = stack()
            .debug_selector(|| "flow-inspector".into())
            .bg(rgb(hig::CHROME))
            .when(docked, |s| {
                s.w(px(340.))
                    .flex_none()
                    .h_full()
                    .border_l_1()
                    .border_color(rgb(BORDER))
            })
            .when(!docked, |s| {
                s.w_full()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(BORDER))
            });

        if docked {
            panel.child(
                div()
                    .id("flow-inspector-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .child(inner.flex_shrink_0()),
            )
        } else {
            panel.p_4().child(inner)
        }
    }

    fn flow_editor(&self, v: &Value, width: f32, cx: &Cx) -> Div {
        let key = string(v, "id");
        let g = &v["draft"];
        let f = &self.hub.tools.flow;
        let published = n(v, "published_version");
        let unpublished = v["unpublished_changes"] == true;
        let issues = array(v, "issues");
        let edit = v.clone();
        let run_count = self
            .hub
            .rows("Workflows", "runs")
            .iter()
            .filter(|r| r["workflow_id"] == key)
            .count();
        let schedule_count = self
            .hub
            .rows("Schedules", "tasks")
            .iter()
            .filter(|t| t["workflow_id"] == key)
            .count();
        let docked = width >= 960.;
        let status_label = if published == 0 {
            "Draft".to_owned()
        } else if unpublished {
            format!("Draft · v{published}")
        } else {
            format!("Published v{published}")
        };
        let status_color = if published > 0 && !unpublished {
            GREEN
        } else {
            GOLD
        };
        let publish_disabled = !issues.is_empty() || (published > 0 && !unpublished);

        // Dedicated workspace header with title, status pill, actions, and segmented tabs.
        let mut tabs = row()
            .flex_wrap()
            .gap_1()
            .p_1()
            .rounded(px(8.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER));
        for (i, label_text) in [
            "Builder".to_owned(),
            if run_count == 0 {
                "Runs".to_owned()
            } else {
                format!("Runs · {run_count}")
            },
            if schedule_count == 0 {
                "Automations".to_owned()
            } else {
                format!("Automations · {schedule_count}")
            },
            "Settings".to_owned(),
        ]
        .into_iter()
        .enumerate()
        {
            tabs = tabs.child(
                tab(("editor-tab", i), label_text, f.editor_tab == i).on_click(cx.listener(
                    move |s, _, _, cx| {
                        s.hub.tools.flow.editor_tab = i;
                        cx.notify();
                    },
                )),
            );
        }

        let health_pill = row()
            .gap_1()
            .child(
                div()
                    .size(px(7.))
                    .rounded_full()
                    .bg(rgb(if issues.is_empty() { GREEN } else { GOLD })),
            )
            .child(muted(if issues.is_empty() {
                "0 validation issues".to_owned()
            } else {
                hig::count(issues.len() as i64, "validation issue", "validation issues")
            }));

        let mut header = stack()
            .flex_none()
            .gap_3()
            .px_5()
            .py_3()
            .bg(rgb(hig::CHROME))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        label(string(v, "name"))
                            .text_size(px(18.))
                            .font_weight(FontWeight::BOLD),
                    )
                    .child(chip(status_label, status_color))
                    .child(div().flex_1())
                    .child(
                        link("rename", "Edit…", cx, move |s, w, cx| {
                            s.flow_form(Some(edit.clone()), w, cx)
                        })
                        .outline(),
                    )
                    .child(
                        link(
                            "publish",
                            if publish_disabled && published > 0 {
                                "Published"
                            } else {
                                "Publish"
                            },
                            cx,
                            {
                                let id = key.clone();
                                move |s, _, cx| {
                                    s.ask(
                                        "Publish this draft for future runs?".into(),
                                        Method::POST,
                                        format!("workflows/{id}/publish"),
                                        None,
                                        cx,
                                    )
                                }
                            },
                        )
                        .outline()
                        .disabled(publish_disabled),
                    )
                    .child(
                        link("start", "Run workflow", cx, |s, w, cx| {
                            s.hub.tools.flow.launch = !s.hub.tools.flow.launch;
                            s.refresh_hub(w, cx)
                        })
                        .icon(Glyph::Play)
                        .primary()
                        .disabled(published == 0),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(tabs)
                    .child(div().flex_1())
                    .child(health_pill)
                    .when(f.editor_tab == 0 && docked, |r| {
                        let hidden = f.inspector_hidden;
                        r.child(
                            link(
                                "toggle-inspector",
                                if hidden {
                                    "Show inspector"
                                } else {
                                    "Inspector"
                                },
                                cx,
                                |s, _, _| {
                                    s.hub.tools.flow.inspector_hidden =
                                        !s.hub.tools.flow.inspector_hidden;
                                },
                            )
                            .icon(Glyph::SlidersHorizontal)
                            .when(!hidden, |b| b.bg(rgb(hig::SELECTED))),
                        )
                    }),
            );

        if f.launch {
            let mut chats = card().child(label("Run the published version in a chat"));
            let mut chat_row = row().flex_wrap().gap_1();
            for (i, ch) in self.hub.rows("Chats", "chats").iter().enumerate() {
                let id = string(ch, "id");
                let name = string(ch, "title");
                let flow = key.clone();
                chat_row = chat_row.child(
                    link(("launch", i), name.clone(), cx, move |s, w, cx| {
                        s.workflow_form(&id, &name, &flow, "", w, cx)
                    })
                    .outline(),
                );
            }
            if self.hub.rows("Chats", "chats").is_empty() {
                chats = chats.child(muted("Create a chat first."));
            } else {
                chats = chats.child(chat_row);
            }
            header = header.child(chats);
        }
        if !issues.is_empty() {
            let mut banner = stack()
                .gap_1()
                .p_2()
                .rounded(px(8.))
                .bg(rgb(hig::CAUTION))
                .border_1()
                .border_color(rgb(GOLD).opacity(0.4));
            for issue in issues {
                banner = banner.child(
                    muted(format!(
                        "{}  {}",
                        field(issue, "node"),
                        field(issue, "message")
                    ))
                    .text_color(rgb(GOLD)),
                );
            }
            header = header.child(banner);
        }
        for (i, p) in array(v, "proposals").iter().enumerate() {
            let mut controls = row().child(label(string(p, "summary")).flex_1());
            for action in ["apply", "discard"] {
                let path = format!("workflows/{key}/proposals/{}/{action}", field(p, "id"));
                controls = controls.child(
                    link((action, i), action, cx, move |s, _, cx| {
                        s.ask(
                            format!("Confirm {action} proposal?"),
                            Method::POST,
                            path.clone(),
                            None,
                            cx,
                        )
                    })
                    .outline(),
                );
            }
            header = header.child(card().child(controls).child(self.flow_graph(
                &p["graph"],
                None,
                false,
                false,
                cx,
            )));
        }

        let content = match f.editor_tab {
            0 => {
                if docked {
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .child(self.flow_graph(g, None, true, true, cx))
                        .when(!f.inspector_hidden, |row| {
                            row.child(self.flow_inspector(v, true, cx))
                        })
                } else {
                    body(
                        "editor-narrow",
                        stack()
                            .gap_3()
                            .child(self.flow_graph(g, None, true, false, cx))
                            .child(self.flow_inspector(v, false, cx)),
                    )
                }
            }
            1 => body("editor-runs", self.run_rows(Some(&key), cx)),
            2 => {
                let id = key.clone();
                let mut auto_stack = stack().gap_3().child(
                    row().child(label("Scheduled automations").flex_1()).child(
                        link("schedule", "+ Schedule…", cx, move |s, w, cx| {
                            s.schedule_flow(id.clone(), w, cx)
                        })
                        .primary()
                        .disabled(published == 0),
                    ),
                );
                let mut has_schedules = false;
                for (i, t) in self
                    .hub
                    .rows("Schedules", "tasks")
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| t["workflow_id"] == key)
                {
                    has_schedules = true;
                    let path = format!("scheduled-tasks/{}", field(t, "id"));
                    auto_stack = auto_stack.child(
                        card().child(
                            row()
                                .child(label(string(t, "name")).flex_1())
                                .child(muted(format!(
                                    "{} {} {}",
                                    field(t, "frequency"),
                                    field(t, "at_time"),
                                    field(t, "timezone")
                                )))
                                .child(
                                    link(("unschedule", i), "Remove…", cx, move |s, _, cx| {
                                        s.ask(
                                            "Remove this automation?".into(),
                                            Method::DELETE,
                                            path.clone(),
                                            None,
                                            cx,
                                        )
                                    })
                                    .text_color(rgb(RED)),
                                ),
                        ),
                    );
                }
                if !has_schedules {
                    auto_stack = auto_stack.child(card().child(muted(if published == 0 {
                        "Publish this workflow to schedule recurring runs."
                    } else {
                        "No scheduled automations for this workflow yet."
                    })));
                }
                body("editor-automations", auto_stack)
            }
            _ => {
                let edit_copy = v.clone();
                let wf_name = string(v, "name");
                let wf_key = key.clone();
                body(
                    "editor-settings",
                    stack()
                        .gap_3()
                        .child(
                            card()
                                .child(
                                    row()
                                        .child(label("Workflow details").flex_1())
                                        .child(
                                            link("settings-edit", "Edit…", cx, move |s, w, cx| {
                                                s.flow_form(Some(edit_copy.clone()), w, cx)
                                            })
                                            .outline(),
                                        ),
                                )
                                .child(muted(if field(v, "description").is_empty() {
                                    "No description set."
                                } else {
                                    field(v, "description")
                                }))
                                .child(muted(format!(
                                    "Published version v{published} · {} steps",
                                    array(g, "nodes").len()
                                ))),
                        )
                        .child(
                            card()
                                .border_color(rgb(RED).opacity(0.35))
                                .child(label("Danger zone").text_color(rgb(RED)))
                                .child(muted(
                                    "Deleting this workflow permanently removes its draft, published versions and automations.",
                                ))
                                .child(
                                    row().child(
                                        link("settings-delete", "Delete workflow…", cx, move |s, _, cx| {
                                            s.ask(
                                                format!("Delete “{wf_name}”? This permanently removes the workflow, including its draft, published versions and automations. You can’t undo this."),
                                                Method::DELETE,
                                                format!("workflows/{wf_key}"),
                                                None,
                                                cx,
                                            )
                                        })
                                        .danger(),
                                    ),
                                ),
                        ),
                )
            }
        };

        stack().flex_1().min_h_0().child(header).child(content)
    }
    fn schedule_flow(&mut self, id: String, w: &mut Window, cx: &mut Cx) {
        self.form(
            "New automation · starts enabled",
            "Schedule",
            vec![
                item("Name", ""),
                item("Time · HH:MM", "09:00"),
                item("Time zone", fields::device_zone()),
                item("Cron expression", ""),
                area("Instructions", ""),
            ],
            w,
            cx,
            move |s, v, w, cx| {
                let cron = &v["Cron expression"];
                let data = json!({
                    "name":required(&v["Name"])?,
                    "kind":"workflow",
                    "frequency":if cron.is_empty(){"daily"}else{"cron"},
                    "workflow_id":id,
                    "instructions":v["Instructions"],
                    "enabled":true,
                    "at_time":v["Time · HH:MM"],
                    "timezone":v["Time zone"],
                    "cron":cron,
                    "fresh_chat_per_run":true
                });
                s.hub_write(Method::POST, "scheduled-tasks".into(), Some(data), w, cx);
                Ok(())
            },
        )
    }
    fn run_rows(&self, id: Option<&str>, cx: &Cx) -> Div {
        let mut d = stack().gap_2().child(label("Recent runs"));
        let mut count = 0;
        for (i, v) in self
            .hub
            .rows("Workflows", "runs")
            .iter()
            .enumerate()
            .filter(|(_, v)| id.is_none_or(|key| v["workflow_id"] == key))
        {
            let path = format!("/workflows/runs/{}", field(v, "id"));
            count += 1;
            d = d.child(
                row()
                    .child(link(("run", i), string(v, "name"), cx, move |s, w, cx| {
                        s.hub_open(&path, w, cx)
                    }))
                    .child(status(field(v, "state")))
                    .child(muted(string(v, "created_at")).truncate()),
            )
        }
        d.when(count == 0, |v| v.child(muted("No runs yet.")))
    }
    /// Event triggers (section 1) leave Workflows with the feature off,
    /// unless they're what's open.
    fn shows_flow_section(&self, section: usize) -> bool {
        section != 1
            || self.hub.tools.flow.section == 1
            || self.feature_on(crate::shell::features::TRIGGERS)
    }
    pub(super) fn flow_screen(&self, width: f32, cx: &Cx) -> Div {
        let f = &self.hub.tools.flow;
        let mut tabs = row()
            .flex_wrap()
            .p_1()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded_lg();
        for (i, name) in ["Workflows", "Event triggers", "Templates", "Activity log"]
            .into_iter()
            .enumerate()
            .filter(|&(i, _)| self.shows_flow_section(i))
        {
            tabs = tabs.child(
                tab(("flow-section", i), name, i == f.section).on_click(cx.listener(
                    move |s, _, w, cx| {
                        s.hub.tools.flow = Flow {
                            section: i,
                            ..Default::default()
                        };
                        s.choose_tool(Route::Workflows, w, cx)
                    },
                )),
            )
        }
        if f.section > 0 {
            return stack()
                .flex_1()
                .child(tabs.mx_5().mt_4())
                .child(self.automation(f.section, cx));
        }
        if let Some(id) = &f.run {
            let r = self.hub.data("Run");
            return body(
                "run",
                if r["id"] == *id {
                    self.run_view(r, cx)
                } else {
                    stack().child(muted("Waiting for run details…"))
                },
            );
        }
        if let Some(key) = &f.workflow
            && let Some(v) = self
                .hub
                .rows("Automation", "workflows")
                .iter()
                .find(|v| v["id"] == *key)
        {
            return self.flow_editor(v, width, cx);
        }
        let mut d = stack().child(
            row()
                .child(heading(if f.history {
                    "Run history"
                } else {
                    "Workflows & Automations"
                }))
                .child(
                    link("new-flow", "+ New workflow", cx, |s, w, cx| {
                        s.flow_form(None, w, cx)
                    })
                    .primary(),
                ),
        );
        if !f.history {
            d = d
                .child(muted(
                    "Connect events to multi-step workflows, approvals and outputs.",
                ))
                .child(tabs);
            for (i, v) in self.hub.rows("Automation", "workflows").iter().enumerate() {
                let path = format!("/workflows/{}", field(v, "id"));
                let published = n(v, "published_version");
                let is_draft = v["unpublished_changes"] == true || published == 0;
                let nodes = array(&v["draft"], "nodes");
                let gates = nodes.iter().filter(|n| n["type"] == "gate").count();
                let issues = array(v, "issues").len();
                let mut meta = vec![
                    hig::count(nodes.len() as i64, "step", "steps"),
                    format!("v{published}"),
                ];
                if gates > 0 {
                    meta.push(hig::count(gates as i64, "gate", "gates"));
                }
                if issues > 0 {
                    meta.push(hig::count(issues as i64, "issue", "issues"));
                }
                d = d.child(
                    card()
                        .child(
                            row()
                                .gap_3()
                                .child(hig::tile(Glyph::Workflow, BLUE, 34.))
                                .child(
                                    stack()
                                        .flex_1()
                                        .child(
                                            row()
                                                .child(label(string(v, "name")).text_size(px(15.)))
                                                .child(chip(
                                                    if is_draft { "Draft" } else { "Published" },
                                                    if is_draft { GOLD } else { GREEN },
                                                )),
                                        )
                                        .child(muted(meta.join("  ·  "))),
                                )
                                .child(
                                    link(("open", i), "Open builder", cx, move |s, w, cx| {
                                        s.hub_open(&path, w, cx)
                                    })
                                    .outline(),
                                ),
                        )
                        .when(!field(v, "description").is_empty(), |c| {
                            c.child(muted(string(v, "description")))
                        }),
                )
            }
            if self.hub.rows("Automation", "workflows").is_empty() {
                d = d.child(
                    card()
                        .child(label("Build your first workflow"))
                        .child(muted("Start with a trigger, add an agent and choose where to send the result.")),
                )
            }
        }
        body("flows", d.child(self.run_rows(None, cx)))
    }
    fn run_view(&self, r: &Value, cx: &Cx) -> Div {
        let key = string(r, "id");
        let chat = format!("/chat/{}", field(r, "chat_id"));
        let stop = format!("workflow-runs/{key}/stop");
        let run_input = field(r, "input");
        let mut d = stack()
            .child(
                row()
                    .flex_wrap()
                    .child(heading(string(r, "name")))
                    .child(status(field(r, "state")))
                    .child(
                        link("open-chat", "Open chat", cx, move |s, w, cx| {
                            s.hub_open(&chat, w, cx)
                        })
                        .outline(),
                    )
                    .when(active(r), |v| {
                        v.child(
                            link("stop", "Stop…", cx, move |s, _, cx| {
                                s.ask(
                                    "Stop this run?".into(),
                                    Method::POST,
                                    stop.clone(),
                                    None,
                                    cx,
                                )
                            })
                            .danger(),
                        )
                    }),
            )
            .when(!run_input.is_empty(), |s| {
                s.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .p_3()
                        .rounded(px(10.))
                        .bg(rgb(hig::SUNKEN))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .text_size(px(13.))
                        .text_color(rgb(TEXT))
                        .child(run_input.to_owned()),
                )
            })
            .child(self.flow_graph(&r["graph"], Some(r), false, false, cx));
        if !field(r, "error").is_empty() {
            d = d.child(label(string(r, "error")).text_color(rgb(RED)))
        }
        let steps = array(r, "steps");
        let flow = &self.hub.tools.flow;
        let selected = if flow.follow {
            steps.last().map(|v| field(v, "node_id")).unwrap_or("")
        } else {
            flow.node.as_str()
        };
        let mut ordered = steps.iter().enumerate().rev().collect::<Vec<_>>();
        if !selected.is_empty() {
            ordered.sort_by_key(|(_, s)| field(s, "node_id") != selected);
        }
        for (i, step) in ordered {
            let id = string(step, "node_id");
            let node = array(&r["graph"], "nodes")
                .iter()
                .find(|n| n["id"] == id)
                .unwrap_or(&Value::Null);
            let mut c = card()
                .when(id == selected, |v| {
                    v.border_color(rgb(BLUE)).child(muted("Selected step"))
                })
                .child(
                    row()
                        .child(label(string(node, "title")).flex_1())
                        .child(muted(format!("Attempt {}", n(step, "attempt"))))
                        .child(status(field(step, "state"))),
                )
                .child(div().child(string(step, "output")))
                .child(muted(string(step, "note")));
            if id == selected || step["state"] == "waiting" {
                for edge in array(&r["graph"], "edges").iter().filter(|e| e["to"] == id) {
                    let from = field(edge, "from");
                    if let Some(input) = steps[..i].iter().rev().find(|v| v["node_id"] == from) {
                        let output = field(input, "output").chars().take(480).collect::<String>();
                        c = c.child(muted(format!("From {from} · {output}")));
                    }
                }
            }
            if step["state"] == "waiting" && node["type"] == "gate" && active(r) {
                let cfg = &node["config"];
                let failed = ng_workflow_failed_gate_check(
                    cfg["requires_check"].as_str().map(str::to_owned),
                    steps
                        .iter()
                        .rev()
                        .map(|v| NgWorkflowStepInput {
                            node_id: string(v, "node_id"),
                            state: string(v, "state"),
                            check_result: string(v, "check_result"),
                        })
                        .collect(),
                );
                let retry = ng_workflow_can_request_changes(
                    cfg["retry_from"].as_str().map(str::to_owned),
                    cfg["max_attempts"].as_i64(),
                    n(step, "attempt"),
                );
                c = c
                    .child(label(string(cfg, "prompt")))
                    .child(muted("Approve to continue this run. Reject to stop it."));
                if let Some(max) = cfg["max_attempts"].as_i64() {
                    c = c.child(muted(format!(
                        "{} of {max} attempts · Request changes returns to {}",
                        n(step, "attempt"),
                        field(cfg, "retry_from")
                    )))
                }
                if let Some(check) = &failed {
                    c = c.child(
                        muted(format!("Check {check} has not passed.")).text_color(rgb(GOLD)),
                    )
                }
                let mut actions = row();
                for (verb, name) in [
                    ("approve", "Approve"),
                    ("changes", "Request changes"),
                    ("reject", "Reject"),
                ] {
                    let path = format!("workflow-runs/{key}/gate");
                    let id = id.clone();
                    actions = actions.child(
                        link((verb, i), name, cx, move |s, w, cx| {
                            let (path, id) = (path.clone(), id.clone());
                            s.form(
                                name,
                                "Confirm",
                                vec![area("Note", "")],
                                w,
                                cx,
                                move |s, v, w, cx| {
                                    if verb == "changes" {
                                        required(&v["Note"])?;
                                    }
                                    s.hub_write(
                                        Method::POST,
                                        path.clone(),
                                        Some(
                                            json!({"node_id":id,"decision":verb,"note":v["Note"]}),
                                        ),
                                        w,
                                        cx,
                                    );
                                    Ok(())
                                },
                            )
                        })
                        .disabled(
                            (verb == "approve" && failed.is_some())
                                || (verb == "changes" && !retry),
                        ),
                    )
                }
                c = c.child(actions)
            }
            for image in array(step, "images") {
                let id = field(image, "id");
                if valid(&key) && valid(id) {
                    let path = format!("/api/v1/workflow-runs/{key}/images/{id}/content");
                    c = c.child(self.preview_card(string(image, "filename"), path, false, cx))
                }
            }
            d = d.child(c)
        }
        d
    }
}

impl Workspace {
    fn workflow_form(
        &mut self,
        chat: &str,
        name: &str,
        id: &str,
        input: &str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if !valid(chat) || !valid(id) {
            return;
        }
        let path = format!("chats/{chat}/workflows");
        let flow = id.to_owned();
        self.form(
            format!("Run {id} in {name}"),
            "Start run",
            vec![area("Input", input)],
            w,
            cx,
            move |s, v, w, cx| {
                s.hub_write(
                    Method::POST,
                    path.clone(),
                    Some(json!({"workflow_id":flow,"input":v["Input"]})),
                    w,
                    cx,
                );
                Ok(())
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_keeps_the_trigger_and_prevents_cycles_and_dangling_edges() {
        let mut graph = json!({
            "nodes":[{"id":"start",
            "type":"trigger"},{"id":"a",
            "type":"agent"},{"id":"b",
            "type":"agent"}],
            "edges":[]
        });
        connect(&mut graph, "start", "a", "").unwrap();
        connect(&mut graph, "a", "b", "").unwrap();
        assert!(connect(&mut graph, "a", "b", "").is_err());
        assert!(connect(&mut graph, "b", "a", "").is_err());
        remove(&mut graph, "start");
        assert_eq!(array(&graph, "edges").len(), 2);
        remove(&mut graph, "a");
        assert!(array(&graph, "edges").is_empty());
        assert_eq!(array(&graph, "nodes").len(), 2);
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn disconnect_rechecks_the_named_workflow_revision(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1300.), px(980.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            |method, _, _| {
                assert_eq!(method, Method::GET);
                json!({})
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.hub.appearance.still = true;
            s.show_route(Route::Workflows, w, cx);
            s.tool_fixture(Route::Workflows, 0, cx);
            s.client = Some(client);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let b = ui.debug_bounds("hub-Disconnect…").unwrap();
    ui.simulate_click(b.center(), Default::default());
    ui.run_until_parked();
    ui.update(|_, cx| {
        ws.update(cx, |s, cx| {
            let flow = &mut s.hub.data.get_mut("Automation").unwrap()["workflows"][0];
            flow["draft"]["nodes"][1]["title"] = json!("Newer name");
            flow["updated_at"] = json!("2026-12-17T00:00:00Z");
            let title = &s.hub.confirmation.as_ref().unwrap().title;
            assert!(title.contains("Review changes") && title.contains("Human review"));
            cx.notify()
        })
    });
    ui.run_until_parked();
    let b = ui.debug_bounds("hub-Confirm").unwrap();
    ui.simulate_click(b.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        assert!(
            ws.read(cx)
                .hub
                .notice
                .as_deref()
                .unwrap()
                .contains("workflow changed")
        )
    });
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn workflow_deletion_names_the_target_and_can_be_cancelled(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1300.), px(2100.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.hub.appearance.still = true;
            s.show_route(Route::Workflows, w, cx);
            s.tool_fixture(Route::Workflows, 0, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let delete = ui.debug_bounds("hub-Delete workflow…").unwrap();
    ui.simulate_click(delete.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let title = &ws.read(cx).hub.confirmation.as_ref().unwrap().title;
        assert!(title.contains("Release readiness") && title.contains("automations"));
    });
    assert!(ui.debug_bounds("hub-Delete workflow").is_some());
    assert!(ui.debug_bounds("hub-Confirm").is_none());
    let cancel = ui.debug_bounds("hub-Cancel").unwrap();
    ui.simulate_click(cancel.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| assert!(ws.read(cx).hub.confirmation.is_none()));
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn desktop_workflow_builder_docks_inspector_beside_canvas_and_switches_tabs(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(825.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.hub.appearance.still = true;
            s.show_route(Route::Workflows, w, cx);
            s.tool_fixture(Route::Workflows, 0, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    // At 1280x825 desktop width, the Step Inspector docks to the right of the canvas.
    let inspector = ui.debug_bounds("flow-inspector").unwrap();
    let step = ui.debug_bounds("workflow-step-1").unwrap();
    assert!(
        inspector.left() >= step.right(),
        "expected inspector ({inspector:?}) docked to the right of canvas step ({step:?})"
    );

    // Toggle inspector visibility from the workspace header.
    let toggle = ui.debug_bounds("hub-Inspector").unwrap();
    ui.simulate_click(toggle.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("flow-inspector").is_none());

    let show = ui.debug_bounds("hub-Show inspector").unwrap();
    ui.simulate_click(show.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("flow-inspector").is_some());

    // Switch to Settings tab and back to Builder.
    let settings = ui.debug_bounds("hub-Settings").unwrap();
    ui.simulate_click(settings.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| assert_eq!(ws.read(cx).hub.tools.flow.editor_tab, 3));

    let builder = ui.debug_bounds("hub-Builder").unwrap();
    ui.simulate_click(builder.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| assert_eq!(ws.read(cx).hub.tools.flow.editor_tab, 0));
}
