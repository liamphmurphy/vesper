use super::*;
use crate::shell::style as hig;
use logic::KlPropertyType as Kind;
use serde_json::Map;
use vesper_client_knowledge::editor::syntax::parse_wiki_target;

type Fields = Map<String, Value>;

enum Submission {
    Tag,
    Field,
    Inline,
}

impl Submission {
    fn completed(&self) -> fn(&mut Panels, &mut Window, &mut Cx) {
        match self {
            Self::Tag => |p, w, cx| p.properties.tag.update(cx, |s, cx| s.set_value("", w, cx)),
            Self::Field => |p, w, cx| p.properties.finished(w, cx),
            Self::Inline => |_, _, _| {},
        }
    }
}

pub(super) struct Properties {
    tag: Entity<InputState>,
    key: Entity<InputState>,
    value: Entity<InputState>,
    kind: Kind,
    editing: Option<String>,
    yaml: Option<(SharedString, Entity<TextareaState>)>,
}

impl Properties {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            tag: input("Add tag…", w, cx, Some(Workspace::add_panel_tag)),
            key: input("Key (e.g. status, due)", w, cx, None),
            value: input("Value", w, cx, Some(Workspace::save_panel_field)),
            kind: Kind::Text,
            editing: None,
            yaml: None,
        }
    }
    fn finished(&mut self, w: &mut Window, cx: &mut Cx) {
        self.editing = None;
        for field in [&self.key, &self.value] {
            field.update(cx, |s, cx| s.set_value("", w, cx));
        }
    }
}

fn parse_field(key: &str, kind: Kind, raw: &str) -> Result<Value, &'static str> {
    let value = raw.trim();
    match key.trim() {
        "" => return Err("Enter a property name."),
        "tags" => return Err("Use the Tags section to change tags."),
        "vesper_id" | "lazyagents_id" | "created" | "updated" | "project" | "title"
        | "audience" | "zettel_id" | "query" => return Err("That property name is reserved."),
        "aliases" if !matches!(kind, Kind::List | Kind::Text) => {
            return Err("Aliases must be text or a list.");
        }
        _ => {}
    }
    match kind {
        Kind::Number if !value.parse::<f64>().is_ok_and(f64::is_finite) => {
            return Err("Enter a valid number.");
        }
        Kind::Bool
            if !matches!(
                value.to_lowercase().as_str(),
                "true" | "false" | "yes" | "no" | "1" | "0"
            ) =>
        {
            return Err("Enter true or false.");
        }
        Kind::Date if value.parse::<jiff::civil::Date>().is_err() => {
            return Err("Use a valid date in YYYY-MM-DD format.");
        }
        Kind::List if value.starts_with('[') && !value.starts_with("[[") => {
            let strings = serde_json::from_str::<Vec<String>>(value)
                .map_err(|_| "Enter a list of strings.")?;
            return Ok(json!(strings));
        }
        _ => {}
    }
    Ok(logic::parse_property_value(value, kind))
}

fn raw_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a)
            if a.iter().all(|v| {
                v.as_str().is_some_and(|s| {
                    !s.is_empty() && !s.contains(',') && !s.starts_with('[') && s == s.trim()
                })
            }) =>
        {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        }
        _ => v.to_string(),
    }
}

fn property_write(page: &Value, next: Fields) -> Option<Write> {
    let id = field(page, "id");
    let base = field(page, "version_id");
    if !valid(id) || !valid(base) {
        return None;
    }
    Some(Write {
        method: Method::PUT,
        path: format!("/api/v1/knowledge/pages/{id}"),
        body: Some(json!({"base_version_id":base,"properties":next})),
    })
}

// This is literal YAML in Markdown, distinct from the typed properties sent
// to the page API. Match the opening and closing lines recognized by syntax.rs.
fn yaml_parts(markdown: &str) -> Option<(&str, &str)> {
    let mut lines = markdown.split_inclusive('\n');
    let trim_line = |line: &str| line.trim_end_matches(['\r', '\n']).len();
    let open = lines.next()?;
    if &open[..trim_line(open)] != "---" {
        return None;
    }
    let mut offset = open.len();
    for line in lines {
        if matches!(&line[..trim_line(line)], "---" | "...") {
            return Some((
                &markdown[open.len()..offset],
                &markdown[offset + line.len()..],
            ));
        }
        offset += line.len();
    }
    None
}

fn patch_yaml(original: &str, current: &str, raw: &str) -> Result<String, &'static str> {
    if original != current {
        return Err("The draft changed. Reopen the YAML editor to use the latest text.");
    }
    let (_, body) = yaml_parts(current).unwrap_or(("", current));
    if raw.trim().is_empty() {
        return Ok(body.to_owned());
    }
    if raw.lines().any(|line| matches!(line, "---" | "...")) {
        return Err("Enter YAML without delimiter lines.");
    }
    let nl = if current.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let text = raw
        .trim_end_matches(['\r', '\n'])
        .replace("\r\n", "\n")
        .replace('\n', nl);
    Ok(format!("---{nl}{text}{nl}---{nl}{body}"))
}

impl Workspace {
    fn update_panel_properties(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
        submission: Submission,
        edit: impl FnOnce(&Fields) -> Fields,
    ) {
        if self.panel_locked() {
            return;
        }
        let page = &self.knowledge.page;
        let Some(fields) = page["properties"].as_object() else {
            return;
        };
        let next = edit(fields);
        if *fields == next {
            submission.completed()(&mut self.knowledge.panels, w, cx);
            return;
        }
        if let Some(write) = property_write(page, next) {
            self.write_panel_then(vec![write], submission.completed(), w, cx);
        } else {
            self.knowledge.panels.error =
                Some("Refresh the page before editing properties.".into());
        }
    }

    fn add_panel_tag(&mut self, w: &mut Window, cx: &mut Cx) {
        let tag = self.knowledge.panels.properties.tag.read(cx).value();
        self.update_panel_properties(w, cx, Submission::Tag, |fields| {
            logic::adding_tag(&tag, fields)
        });
    }

    fn save_panel_field(&mut self, w: &mut Window, cx: &mut Cx) {
        let p = &self.knowledge.panels.properties;
        let key = p.key.read(cx).value();
        let key = key.trim();
        if p.editing.is_some() && self.knowledge.page["properties"].get(key).is_none() {
            self.knowledge.panels.error =
                Some("This property was removed. Cancel to add a new one.".into());
            return;
        }
        if p.editing.is_none() && self.knowledge.page["properties"].get(key).is_some() {
            self.knowledge.panels.error =
                Some("Choose Edit on the existing property to change it.".into());
            return;
        }
        match parse_field(key, p.kind, &p.value.read(cx).value()) {
            Ok(value) => self.update_panel_properties(w, cx, Submission::Field, |fields| {
                logic::setting_property(key, value, fields)
            }),
            Err(e) => self.knowledge.panels.error = Some(e.into()),
        }
    }

    fn edit_panel_field(&mut self, key: Option<String>, w: &mut Window, cx: &mut Cx) {
        let p = &mut self.knowledge.panels.properties;
        let value = key
            .as_ref()
            .and_then(|k| self.knowledge.page["properties"].get(k));
        p.kind = value.map(logic::infer_property_type).unwrap_or(Kind::Text);
        p.key.update(cx, |s, cx| {
            s.set_value(key.clone().unwrap_or_default(), w, cx)
        });
        p.value.update(cx, |s, cx| {
            s.set_value(value.map(raw_value).unwrap_or_default(), w, cx);
            if key.is_some() {
                s.focus(w, cx);
            }
        });
        p.editing = key;
        self.knowledge.panels.error = None;
    }

    fn panel_field_form(&self, cx: &mut Cx) -> Div {
        let p = &self.knowledge.panels.properties;
        let mut picker = row().flex_wrap().gap_1();
        for kind in [Kind::Text, Kind::Number, Kind::Bool, Kind::Date, Kind::List] {
            picker = picker.child(
                style::quiet_filter_chip(
                    SharedString::from(format!("type-{kind:?}")),
                    kind.label(),
                    p.kind == kind,
                )
                .xsmall()
                .disabled(self.knowledge.panels.writing)
                .on_click(cx.listener(move |ws, _, _, cx| {
                    ws.knowledge.panels.properties.kind = kind;
                    cx.notify();
                })),
            );
        }
        let editing = p.editing.is_some();
        let mut actions = row().justify_end();
        if editing {
            actions = actions.child(
                button("cancel-field", "Cancel", cx, |ws, w, cx| {
                    ws.edit_panel_field(None, w, cx)
                })
                .disabled(self.knowledge.panels.writing),
            );
        }
        actions = actions.child(
            button(
                "save-field",
                "Save property",
                cx,
                Workspace::save_panel_field,
            )
            .primary()
            .disabled(self.panel_locked() || p.key.read(cx).value().trim().is_empty()),
        );
        let mut view = card()
            .child(label(if editing {
                "Edit property"
            } else {
                "Add property"
            }))
            .child(
                Input::new(&p.key)
                    .small()
                    .disabled(editing || self.knowledge.panels.writing),
            )
            .child(picker);
        if let Some(hint) = match p.kind {
            Kind::Bool => Some("true or false"),
            Kind::List => Some("Comma-separated items or a JSON string list"),
            Kind::Date => Some("YYYY-MM-DD"),
            _ => None,
        } {
            view = view.child(caption(hint));
        }
        view.child(
            Input::new(&p.value)
                .small()
                .disabled(self.knowledge.panels.writing),
        )
        .child(actions)
    }

    fn panel_yaml(&self, cx: &mut Cx) -> Div {
        let p = &self.knowledge.panels.properties;
        let mut view = card().child(label("Markdown frontmatter"));
        if let Some((_, editor)) = &p.yaml {
            return view
                .child(caption("YAML without delimiters. Clear to remove."))
                .child(Textarea::new(editor))
                .child(
                    row()
                        .justify_end()
                        .child(button("cancel-yaml", "Cancel", cx, |ws, _, _| {
                            ws.knowledge.panels.properties.yaml = None
                        }))
                        .child(
                            button("apply-yaml", "Apply to draft", cx, |ws, w, cx| {
                                if ws.panel_locked() || !ws.knowledge.editable() {
                                    return;
                                }
                                let k = &mut ws.knowledge;
                                let Some((old, yaml)) = k.panels.properties.yaml.as_ref() else {
                                    return;
                                };
                                match patch_yaml(
                                    old,
                                    &k.editor.read(cx).value(),
                                    &yaml.read(cx).value(),
                                ) {
                                    Ok(next) => {
                                        k.panels.properties.yaml = None;
                                        k.panels.error = None;
                                        ws.set_note_markdown(next, w, cx);
                                    }
                                    Err(e) => k.panels.error = Some(e.into()),
                                }
                            })
                            .primary()
                            .disabled(self.panel_locked()),
                        ),
                );
        }
        let draft = self.knowledge.editor.read(cx).value();
        let yaml = yaml_parts(&draft);
        if let Some((raw, _)) = yaml {
            view = view.child(caption(raw.trim_end().to_owned()).line_clamp(6));
        }
        view.child(
            button(
                "open-yaml",
                if yaml.is_some() {
                    "Edit YAML"
                } else {
                    "Add YAML"
                },
                cx,
                |ws, w, cx| {
                    let draft = ws.knowledge.editor.read(cx).value();
                    let initial = yaml_parts(&draft)
                        .map(|(text, _)| text)
                        .unwrap_or_default()
                        .to_owned();
                    let editor =
                        cx.new(|cx| TextareaState::new(w, cx).rows(5).default_value(initial));
                    ws.knowledge.panels.properties.yaml = Some((draft, editor));
                },
            )
            .disabled(self.panel_locked()),
        )
    }

    pub(super) fn panel_properties(&self, cx: &mut Cx) -> Div {
        let p = &self.knowledge.panels.properties;
        let Some(props) = self.knowledge.page["properties"].as_object() else {
            return stack().child(caption("Page properties unavailable."));
        };
        let tags = logic::tags_of(props);
        let fields = logic::editable_properties(props);
        let locked = self.panel_locked();
        let mut view = stack().gap(px(12.)).child(section("Tags", tags.len()));
        if !tags.is_empty() {
            let mut chips = row().flex_wrap();
            for (i, tag) in tags.into_iter().enumerate() {
                let target = tag.clone();
                chips = chips.child(
                    row()
                        .gap_0()
                        .rounded_full()
                        .bg(rgb(hig::BLUE).opacity(0.15))
                        .child(
                            button(
                                format!("tag-{i}"),
                                format!("#{tag}"),
                                cx,
                                move |ws, w, cx| ws.search_panel_tag(&target, w, cx),
                            )
                            .xsmall()
                            .ghost()
                            .max_w(px(218.))
                            .tooltip("Query this tag"),
                        )
                        .child(
                            gpui_component::button::Button::new(format!("remove-tag-{i}"))
                                .xsmall()
                                .ghost()
                                .icon(gpui_component::IconName::Close)
                                .tooltip("Remove tag")
                                .accessibility_label("Remove tag")
                                .disabled(locked)
                                .on_click(cx.listener(move |ws, _, w, cx| {
                                    ws.update_panel_properties(w, cx, Submission::Inline, |props| {
                                        logic::removing_tag(&tag, props)
                                    })
                                })),
                        ),
                );
            }
            view = view.child(chips);
        }
        view = view
            .child(
                row()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&p.tag)
                                .small()
                                .disabled(self.knowledge.panels.writing),
                        ),
                    )
                    .child(
                        button("add-tag", "Add", cx, Workspace::add_panel_tag)
                            .disabled(locked || p.tag.read(cx).value().trim().is_empty()),
                    ),
            )
            .child(div().w_full().h(px(1.)).bg(rgb(LINE)))
            .child(section("Properties", fields.len()));
        if fields.is_empty() {
            view = view.child(caption("No custom properties on this page."));
        }
        for (i, f) in fields.into_iter().enumerate() {
            if p.editing.as_ref() == Some(&f.key) {
                view = view.child(self.panel_field_form(cx));
                continue;
            }
            let key = f.key;
            let edit = key.clone();
            let value = &props[&key];
            let mut bar = row()
                .child(label(key.clone()).flex_1().truncate())
                .child(caption(f.prop_type.label()));
            if let Some(flag) = value.as_bool() {
                bar = bar.child(
                    hig::quiet_filter_chip(
                        format!("toggle-{i}"),
                        if flag { "On" } else { "Off" },
                        flag,
                    )
                    .xsmall()
                    .disabled(locked)
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.update_panel_properties(w, cx, Submission::Inline, |props| {
                            logic::setting_property(&edit, json!(!flag), props)
                        })
                    })),
                );
            } else {
                bar = bar.child(
                    button(format!("edit-{i}"), "Edit", cx, move |ws, w, cx| {
                        ws.edit_panel_field(Some(edit.clone()), w, cx)
                    })
                    .xsmall()
                    .ghost()
                    .disabled(self.knowledge.panels.writing),
                );
            }
            bar = bar.child(
                Button::new(format!("remove-field-{i}"))
                    .icon(Glyph::Trash)
                    .xsmall()
                    .ghost()
                    .tooltip("Remove property")
                    .accessibility_label("Remove property")
                    .disabled(locked)
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.update_panel_properties(w, cx, Submission::Inline, |props| {
                            logic::removing_property(&key, props)
                        });
                        cx.notify();
                    })),
            );
            let mut item = card().gap_1().child(bar);
            if let Some(link) = value.as_str().and_then(parse_wiki_target)
                && !link.target.is_empty()
                && !link.ref_str.contains("]]")
            {
                item = item.child(
                    button(
                        format!("property-link-{i}"),
                        link.display_label(None),
                        cx,
                        move |ws, w, cx| {
                            if !ws.panel_locked() {
                                ws.follow_wiki(link.ref_str.clone(), w, cx);
                            }
                        },
                    )
                    .ghost()
                    .text_color(rgb(ACCENT))
                    .disabled(locked),
                );
            } else if !value.is_boolean() {
                item = item.child(kn::format_property_value(value));
            }
            view = view.child(item);
        }
        if p.editing
            .as_ref()
            .is_none_or(|key| !props.contains_key(key))
        {
            view = view.child(self.panel_field_form(cx));
        }
        view.when(self.knowledge.editable(), |v| v.child(self.panel_yaml(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn field_update_preserves_hidden_properties_and_omits_markdown() {
        let mut page =
            json!({"id":"page","version_id":"head","properties":{"query":"status","tags":["a"]}});
        let next = logic::setting_property(
            "rank",
            parse_field("rank", Kind::Number, "42").unwrap(),
            page["properties"].as_object().unwrap(),
        );
        let req = property_write(&page, next.clone()).unwrap();
        assert_eq!(req.path, "/api/v1/knowledge/pages/page");
        assert_eq!(
            req.body,
            Some(
                json!({"base_version_id":"head","properties":{"rank":42,"query":"status","tags":["a"]}})
            )
        );
        page["version_id"] = Value::Null;
        assert!(property_write(&page, next).is_none());
        assert!(parse_field("rank", Kind::Number, "NaN").is_err());
        assert!(parse_field("due", Kind::Date, "2026-02-30").is_err());
    }
    #[test]
    fn editing_keeps_wikilinks_and_commas_in_list_items() {
        for v in [json!("[[folder/name|Alias]]"), json!(["x,y", "z"])] {
            assert_eq!(
                parse_field("value", logic::infer_property_type(&v), &raw_value(&v)).unwrap(),
                v
            );
        }
    }
    #[test]
    fn yaml_preserves_body_and_rejects_diverged_drafts() {
        let md = "---\r\nname: café\r\n...\r\n\r\n# A\r\n---\r\n";
        assert_eq!(
            patch_yaml(md, md, "name: λ").unwrap(),
            "---\r\nname: λ\r\n---\r\n\r\n# A\r\n---\r\n"
        );
        assert_eq!(patch_yaml(md, md, "").unwrap(), "\r\n# A\r\n---\r\n");
        assert!(patch_yaml(md, "another draft", "key: 1").is_err());
        assert!(patch_yaml(md, md, "---\nkey: 1").is_err());
    }
}
