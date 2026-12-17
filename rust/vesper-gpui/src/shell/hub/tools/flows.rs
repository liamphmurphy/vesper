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
    pub(super) fn flow_side(&self, cx: &Cx) -> Div {
        let f = &self.hub.tools.flow;
        stack()
            .gap_1()
            .child(muted("AUTOMATION").mt_4())
            .child(
                side_item(
                    "all-flows",
                    "All workflows",
                    f.section == 0 && !f.history && f.workflow.is_none() && f.run.is_none(),
                )
                .on_click(cx.listener(|s, _, w, cx| {
                    s.hub.tools.flow = Flow::default();
                    s.choose_tool(Route::Workflows, w, cx)
                })),
            )
            .child(
                side_item("all-runs", "Run history", f.history || f.run.is_some()).on_click(
                    cx.listener(|s, _, w, cx| {
                        s.hub.tools.flow = Flow {
                            history: true,
                            ..Default::default()
                        };
                        s.choose_tool(Route::Workflows, w, cx)
                    }),
                ),
            )
            .children(
                ["Event triggers", "Templates", "Activity log"]
                    .into_iter()
                    .enumerate()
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
            .children(
                self.hub
                    .rows("Automation", "workflows")
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let id = string(v, "id");
                        side_item(
                            ("flow", i),
                            string(v, "name"),
                            f.workflow.as_ref() == Some(&id),
                        )
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.hub_open(&format!("/workflows/{id}"), w, cx)
                        }))
                    }),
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
    fn flow_editor(&self, v: &Value, cx: &Cx) -> Div {
        let key = string(v, "id");
        let g = &v["draft"];
        let f = &self.hub.tools.flow;
        let published = n(v, "published_version");
        let edit = v.clone();
        let mut d = stack()
            .child(
                row()
                    .flex_wrap()
                    .child(heading(string(v, "name")))
                    .child(link("rename", "Edit", cx, move |s, w, cx| {
                        s.flow_form(Some(edit.clone()), w, cx)
                    }))
                    .child(
                        link("publish", "Publish", cx, {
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
                        })
                        .disabled(
                            !array(v, "issues").is_empty()
                                || (published > 0 && v["unpublished_changes"] == false),
                        ),
                    )
                    .child(
                        link("start", "Run…", cx, |s, w, cx| {
                            s.hub.tools.flow.launch = !s.hub.tools.flow.launch;
                            s.refresh_hub(w, cx)
                        })
                        .primary()
                        .disabled(published == 0),
                    ),
            )
            .child(muted(format!(
                "Version {published}   ·   {}",
                field(v, "description")
            )));
        if f.launch {
            let mut chats = card().child(label("Run the published version in a chat"));
            for (i, ch) in self.hub.rows("Chats", "chats").iter().enumerate() {
                let id = string(ch, "id");
                let name = string(ch, "title");
                let flow = key.clone();
                chats = chats.child(link(("launch", i), name.clone(), cx, move |s, w, cx| {
                    s.workflow_form(&id, &name, &flow, "", w, cx)
                }))
            }
            if self.hub.rows("Chats", "chats").is_empty() {
                chats = chats.child(muted("Create a chat first."))
            }
            d = d.child(chats)
        }
        for issue in array(v, "issues") {
            d = d.child(
                muted(format!(
                    "{}  {}",
                    field(issue, "node"),
                    field(issue, "message")
                ))
                .text_color(rgb(GOLD)),
            )
        }
        d = d.child(self.flow_graph(g, None, true, cx));
        let selected = array(g, "nodes").iter().find(|n| n["id"] == f.node);
        if let Some(node) = selected {
            let node = node.clone();
            let flow = v.clone();
            let mut c = card().child(row().child(label(string(&node, "title")).flex_1()).child(
                link("edit", "Edit step", cx, {
                    let node = node.clone();
                    move |s, w, cx| s.edit_node(&flow, node.clone(), false, w, cx)
                }),
            ));
            if node["type"] != "trigger" {
                let mut graph = g.clone();
                remove(&mut graph, &f.node);
                let id = key.clone();
                let revision = v["updated_at"].clone();
                let name = step_name(g, &f.node);
                c = c.child(link(
                    "remove",
                    "Remove step and its connections…",
                    cx,
                    move |s, _, cx| {
                        s.ask(
                            format!("Remove “{name}” and all its connections from the draft?"),
                            Method::PATCH,
                            format!("workflows/{id}"),
                            Some(json!({"graph":graph,"expected_updated_at":revision})),
                            cx,
                        )
                    },
                ))
            }
            let mut available = row().flex_wrap();
            for (i, target) in array(g, "nodes").iter().enumerate() {
                let from = f.node.clone();
                let to = string(target, "id");
                let name = step_name(g, &to);
                let flow = v.clone();
                let open = {
                    let from = from.clone();
                    let to = to.clone();
                    move |s: &mut Workspace, w: &mut Window, cx: &mut Cx| {
                        s.edge_form(&flow, &from, &to, w, cx)
                    }
                };
                if let Some(index) = array(g, "edges")
                    .iter()
                    .position(|e| e["from"] == from && e["to"] == to)
                {
                    let edge = &g["edges"][index];
                    let condition = field(edge, "condition");
                    let caption = field(edge, "label");
                    let mut graph = g.clone();
                    graph["edges"].as_array_mut().unwrap().remove(index);
                    let endpoint = format!("{} → {name}", step_name(g, &from));
                    let id = key.clone();
                    let revision = v["updated_at"].clone();
                    c = c.child(
                        row()
                            .flex_wrap()
                            .child(
                                stack()
                                    .flex_1()
                                    .child(label(format!("→ {name}")))
                                    .child(muted(
                                        [
                                            if condition.is_empty() {
                                                "Always"
                                            } else {
                                                condition
                                            },
                                            caption,
                                        ]
                                        .into_iter()
                                        .filter(|s| !s.is_empty())
                                        .collect::<Vec<_>>()
                                        .join(" · "),
                                    )),
                            )
                            .child(link(("edge", i), "Edit connection…", cx, open))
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
                } else if ng_workflow_can_connect(as_graph(g), from, to) {
                    available = available.child(link(
                        ("connect", i),
                        format!("Connect to {name}…"),
                        cx,
                        open,
                    ));
                }
            }
            d = d.child(c.child(available));
        }
        let mut add = row().flex_wrap().child(label("Add step"));
        for (i, step) in ng_workflow_palette()
            .into_iter()
            .flat_map(|g| g.items)
            .enumerate()
        {
            let key = key.clone();
            add = add.child(link(("add-step", i), format!("+ {}", step.label), cx, move |s, w, cx| {
                if let Some(v) = s.hub.rows("Automation", "workflows").iter().find(|a| a["id"] == key).cloned() {
                    let nodes = array(&v["draft"], "nodes");
                    let id = ng_workflow_new_node_id(nodes.iter().map(|n| string(n, "id")).collect(), step.node_type.clone());
                    s.edit_node(
                        &v,
                        json!({"id":id,"title":step.label,"type":step.node_type,"x":40+nodes.len()*240,"y":200,"config":{}}),
                        true,
                        w,
                        cx,
                    )
                }
            }))
        }
        d = d.child(add);
        for (i, p) in array(v, "proposals").iter().enumerate() {
            let mut controls = row().child(label(string(p, "summary")).flex_1());
            for action in ["apply", "discard"] {
                let path = format!("workflows/{key}/proposals/{}/{action}", field(p, "id"));
                controls = controls.child(link((action, i), action, cx, move |s, _, cx| {
                    s.ask(
                        format!("Confirm {action} proposal?"),
                        Method::POST,
                        path.clone(),
                        None,
                        cx,
                    )
                }))
            }
            d = d.child(
                card()
                    .child(controls)
                    .child(self.flow_graph(&p["graph"], None, false, cx)),
            )
        }
        let id = key.clone();
        d = d.child(
            row().child(label("Automations").flex_1()).child(
                link("schedule", "Schedule…", cx, move |s, w, cx| {
                    s.schedule_flow(id.clone(), w, cx)
                })
                .disabled(published == 0),
            ),
        );
        for (i, t) in self
            .hub
            .rows("Schedules", "tasks")
            .iter()
            .enumerate()
            .filter(|(_, t)| t["workflow_id"] == key)
        {
            let path = format!("scheduled-tasks/{}", field(t, "id"));
            d = d.child(
                row()
                    .child(label(string(t, "name")).flex_1())
                    .child(muted(format!(
                        "{} {} {}",
                        field(t, "frequency"),
                        field(t, "at_time"),
                        field(t, "timezone")
                    )))
                    .child(link(("unschedule", i), "Remove…", cx, move |s, _, cx| {
                        s.ask(
                            "Remove this automation?".into(),
                            Method::DELETE,
                            path.clone(),
                            None,
                            cx,
                        )
                    })),
            )
        }
        let name = string(v, "name");
        d.child(self.run_rows(Some(&key), cx)).child(
            link("delete", "Delete workflow…", cx, move |s, _, cx| {
                s.ask(
                    format!("Delete “{name}”? This permanently removes the workflow, including its draft, published versions and automations. You can’t undo this."),
                    Method::DELETE,
                    format!("workflows/{key}"),
                    None,
                    cx,
                )
            })
            .text_color(rgb(RED)),
        )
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
    pub(super) fn flow_screen(&self, _: f32, cx: &Cx) -> Div {
        let f = &self.hub.tools.flow;
        let mut tabs = row().flex_wrap().p_1().bg(rgb(SURFACE)).rounded_lg();
        for (i, name) in ["Workflows", "Event triggers", "Templates", "Activity log"]
            .into_iter()
            .enumerate()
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
            return body("editor", self.flow_editor(v, cx));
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
                d = d.child(
                    card()
                        .child(
                            row()
                                .child(heading(string(v, "name")))
                                .child(status(
                                    if v["unpublished_changes"] == true
                                        || n(v, "published_version") == 0
                                    {
                                        "draft"
                                    } else {
                                        "published"
                                    },
                                ))
                                .child(link(("open", i), "Open", cx, move |s, w, cx| {
                                    s.hub_open(&path, w, cx)
                                })),
                        )
                        .child(muted(string(v, "description")))
                        .child(muted(format!(
                            "{} steps   ·   {} issues   ·   v{}",
                            array(&v["draft"], "nodes").len(),
                            array(v, "issues").len(),
                            n(v, "published_version")
                        ))),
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
        let mut d = stack()
            .child(
                row()
                    .flex_wrap()
                    .child(heading(string(r, "name")))
                    .child(status(field(r, "state")))
                    .child(link("open-chat", "Open chat", cx, move |s, w, cx| {
                        s.hub_open(&chat, w, cx)
                    }))
                    .when(active(r), |v| {
                        v.child(link("stop", "Stop…", cx, move |s, _, cx| {
                            s.ask(
                                "Stop this run?".into(),
                                Method::POST,
                                stop.clone(),
                                None,
                                cx,
                            )
                        }))
                    }),
            )
            .child(muted(string(r, "input")))
            .child(self.flow_graph(&r["graph"], Some(r), false, cx));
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
    pub(in crate::shell) fn review_workflow(
        &mut self,
        chat: &str,
        id: &str,
        input: &str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if !valid(chat) || !valid(id) || self.client.is_none() {
            return;
        }
        let name = self.pages[self.nav.current()].page.title.clone();
        self.tool_link(&format!("/workflows/{id}"), w, cx);
        self.workflow_form(chat, &name, id, input, w, cx)
    }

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
