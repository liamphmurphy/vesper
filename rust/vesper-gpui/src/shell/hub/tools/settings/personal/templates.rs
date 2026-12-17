use super::*;

fn in_scope(v: &Value, space: &str, persona: &str) -> bool {
    (space.is_empty() || v["space_id"] == space)
        && (persona.is_empty() || v["persona_id"] == persona)
}

impl Workspace {
    pub(super) fn templates_pane(&self, cx: &Cx) -> Div {
        let prefs = &self.hub.tools.prefs.personal;
        let people = self.hub.rows("Personas", "personas");
        let spaces = std::iter::once((String::new(), "All Spaces".into()))
            .chain(self.spaces.iter().map(|s| (s.id.clone(), s.name.clone())))
            .collect();
        let personas = std::iter::once((String::new(), "All personas".into()))
            .chain(people.iter().map(|p| (string(p, "id"), string(p, "name"))))
            .collect();
        let filters = row()
            .flex_wrap()
            .gap_3()
            .child(
                self.pref_filter(cx)
                    .when(self.roomy(cx), |d| d.flex_1())
                    .when(!self.roomy(cx), |d| d.w_full()),
            )
            .child(models::picker(
                "template-space".into(),
                "Space".into(),
                &prefs.template_space,
                spaces,
                false,
                cx,
                |s, v, _, cx| {
                    s.hub.tools.prefs.personal.template_space = v;
                    cx.notify()
                },
            ))
            .child(models::picker(
                "template-persona".into(),
                "Persona".into(),
                &prefs.template_persona,
                personas,
                false,
                cx,
                |s, v, _, cx| {
                    s.hub.tools.prefs.personal.template_persona = v;
                    cx.notify()
                },
            ));
        let mut cards = stack().gap_3();
        let mut count = 0;
        for (i, v) in self.hub.rows("Templates", "templates").iter().enumerate() {
            if !valid(field(v, "id"))
                || !in_scope(v, &prefs.template_space, &prefs.template_persona)
                || !["slug", "title", "description", "body"]
                    .iter()
                    .any(|k| self.matches_setting(field(v, k), cx))
            {
                continue;
            }
            count += 1;
            let slash = format!("/{}", field(v, "slug").trim_start_matches('/'));
            let space = self
                .spaces
                .iter()
                .find(|s| v["space_id"] == s.id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| {
                    if field(v, "space_id").is_empty() {
                        "All Spaces"
                    } else {
                        "Restricted Space"
                    }
                    .into()
                });
            let person = people
                .iter()
                .find(|p| v["persona_id"] == p["id"])
                .map(|p| string(p, "name"))
                .unwrap_or_else(|| {
                    if field(v, "persona_id").is_empty() {
                        "Any persona"
                    } else {
                        "Restricted persona"
                    }
                    .into()
                });
            let title = string(v, "title");
            let preview = format!("{}\n\n{}", field(v, "description"), field(v, "body"));
            let edit = v.clone();
            let path = format!("prompt-templates/{}", field(v, "id"));
            let name = slash.clone();
            let header = row()
                .flex_wrap()
                .gap_3()
                .child(label(slash).text_color(rgb(BLUE)).min_w(rems(7.)))
                .child(hig::icon(Glyph::Layers, MUTED, 14.))
                .child(label(space).min_w(rems(8.)))
                .child(meta(person).flex_1())
                .child(link(("preview", i), "Preview", cx, move |s, w, cx| {
                    s.result_sheet(&title, preview.trim(), w, cx)
                }))
                .child(
                    pref_button(link(("edit", i), "Edit…", cx, move |s, w, cx| {
                        s.resource_form("prompt-templates", edit.clone(), w, cx)
                    }))
                    .min_w(px(92.)),
                )
                .child(
                    link(("remove", i), "…", cx, move |s, _, cx| {
                        s.ask(
                            format!("Remove {name}? This affects the connected workspace."),
                            Method::DELETE,
                            path.clone(),
                            None,
                            cx,
                        )
                    })
                    .tooltip("Remove template…")
                    .accessibility_label("Remove template"),
                );
            cards = cards.child(
                pref_group()
                    .px_5()
                    .py_3()
                    .gap_1()
                    .min_h(px(130.))
                    .child(header)
                    .child(
                        div()
                            .child(string(v, "body"))
                            .line_height(rems(1.32))
                            .line_clamp(3),
                    ),
            );
        }
        pref_body().child(filters).child(
            stack()
                .gap_3()
                .child(
                    pref_header(format!(
                        "{count} template{}",
                        if count == 1 { "" } else { "s" }
                    ))
                    .when(host::managed(), |d| {
                        d.child(link(
                            "open-template-editor",
                            "Template editor ↗",
                            cx,
                            |s, _, cx| s.pref_editor("prompt-templates", cx),
                        ))
                    }),
                )
                .child(cards)
                .when(count == 0, |d| {
                    d.child(meta(
                        "No matching templates. Try another filter or create a template.",
                    ))
                }),
        )
    }
}

#[cfg(test)]
#[test]
fn template_filters_distinguish_identical_commands_in_different_scopes() {
    let item = json!({"slug":"review","space_id":"design","persona_id":"iris"});
    assert!(in_scope(&item, "", ""));
    assert!(in_scope(&item, "design", "iris"));
    assert!(!in_scope(&item, "engineering", "iris"));
    assert!(!in_scope(&item, "design", "judy"));
}
