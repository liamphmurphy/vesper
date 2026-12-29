use super::*;

fn boundary(v: &Value) -> (&'static str, u32, Glyph) {
    match v["space_memory"].as_bool() {
        Some(true) => ("Isolated", BLUE, Glyph::Lock),
        Some(false) => ("Off", MUTED, Glyph::CircleMinus),
        None => ("Unknown", GOLD, Glyph::TriangleAlert),
    }
}
impl Workspace {
    pub(super) fn space_settings(&self, cx: &Cx) -> Div {
        let p = &self.hub.tools.prefs;
        let filter = ["All memory settings", "Isolated", "Off", "Unknown"];
        let wide = self.roomy(cx);
        let mut d = pref_body().pt_4().child(
            row()
                .flex_wrap()
                .child(
                    self.pref_filter(cx)
                        .flex_1()
                        .min_w(rems(11.))
                        .max_w(px(548.)),
                )
                .child(div().flex_1())
                .child(models::picker(
                    "memory-filter".into(),
                    "Memory".into(),
                    filter[p.memory_filter],
                    filter.map(|v| (v.into(), v.into())).to_vec(),
                    false,
                    cx,
                    move |s, v, _, cx| {
                        s.hub.tools.prefs.memory_filter =
                            filter.iter().position(|k| *k == v).unwrap_or_default();
                        cx.notify()
                    },
                )),
        );
        let data = self.hub.data("Settings spaces");
        let fallback;
        let spaces = if data["spaces"].is_array() {
            array(data, "spaces")
        } else {
            fallback = self
                .spaces
                .iter()
                .map(|s| json!({"id":s.id,"name":s.name}))
                .collect::<Vec<_>>();
            fallback.as_slice()
        };
        if wide {
            d = d.child(
                row()
                    .px_5()
                    .gap_3()
                    .child(meta("Space").flex_1())
                    .child(meta("Memory").w(rems(10.)))
                    .child(meta("Memories").w(rems(8.)))
                    .child(meta("PR gates").w(rems(7.)))
                    .child(div().w(rems(5.))),
            )
        }
        let mut list = pref_group();
        let mut shown = 0;
        let mut unknown = vec![];
        for (i, space) in spaces.iter().enumerate() {
            let id = string(space, "id");
            let name = field(space, "name");
            let (memory, color, glyph) = boundary(space);
            if !self.matches_setting(name, cx)
                || p.memory_filter != 0 && memory != filter[p.memory_filter]
            {
                continue;
            }
            if memory == "Unknown" {
                unknown.push(name)
            }
            let repos = match space["repo_count"].as_i64() {
                Some(0) => "No repositories".into(),
                Some(1) => "1 repository".into(),
                Some(n) => format!("{n} repositories"),
                None => String::new(),
            };
            let count = space["memory_count"]
                .as_i64()
                .map_or("—".into(), |n| n.to_string());
            let preset = if space["pr_gates"].is_object() {
                string(&crate::shell::spaces::gate_policy(space), "preset")
            } else {
                "—".into()
            };
            let gate = match preset.as_str() {
                "off" => "Off",
                "fast" => "Fast",
                "standard" => "Standard",
                "strict" => "Strict",
                "custom" => "Custom",
                v => v,
            };
            list = list.when(shown > 0, |l| l.child(rule())).child(
                pref_row()
                    .min_h(px(76.))
                    .child(hig::icon(Glyph::Layers, BLUE, 18.))
                    .child(setting(name, repos))
                    .child(
                        row()
                            .when(wide, |r| r.w(rems(10.)))
                            .child(hig::icon(glyph, color, 15.))
                            .child(meta(memory).text_color(rgb(color))),
                    )
                    .child(if wide {
                        label(count).w(rems(8.))
                    } else {
                        meta(format!("Memories · {count}"))
                    })
                    .child(if wide {
                        label(gate.to_owned()).w(rems(7.))
                    } else {
                        meta(format!("PR gates · {gate}"))
                    })
                    .child(
                        link(("space", i), "Manage ›", cx, move |s, w, cx| {
                            s.manage_space(id.clone(), w, cx)
                        })
                        .text_color(rgb(BLUE))
                        .w(rems(5.)),
                    ),
            );
            shown += 1;
        }
        if shown == 0 {
            list = list.child(pref_row().child(meta(
                if self.hub.pending.contains_key("Settings spaces") {
                    "Loading Spaces…"
                } else if self.hub.failed.contains(&"Settings spaces") {
                    "Spaces unavailable."
                } else if spaces.is_empty() {
                    "No Spaces yet."
                } else {
                    "No matches."
                },
            )))
        }
        d = d.child(list).child(pref_hint(
            "Isolated memories stay inside their Space.",
            BLUE,
        ));
        if !unknown.is_empty() || self.hub.failed.contains(&"Settings spaces") {
            let msg = match unknown.as_slice() {
                [one] => format!("{one} didn’t return a memory status. Its setting is unchanged."),
                _ => "Some memory settings are unavailable. Nothing has changed.".into(),
            };
            d =
                d.child(row().child(pref_hint(msg, GOLD).flex_1()).child(
                    link("retry-spaces", "Retry", cx, Self::refresh_hub).text_color(rgb(BLUE)),
                ))
        }
        d
    }
}

#[cfg(test)]
#[test]
fn missing_memory_state_is_distinct_from_explicitly_disabled() {
    assert_eq!(boundary(&json!({})).0, "Unknown");
    assert_eq!(boundary(&json!({"space_memory":false})).0, "Off");
    assert_eq!(boundary(&json!({"space_memory":true})).0, "Isolated");
}
