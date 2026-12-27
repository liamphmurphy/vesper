use super::*;
impl Workspace {
    pub(super) fn prototype_links(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(d) = &self.hub.tools.pages.document else {
            return;
        };
        let body = d.json.clone();
        let index = d.index;
        let mut opts = vec![];
        studio::layer_choices(
            &body["pages"][index],
            &format!("/pages/{index}"),
            0,
            &mut opts,
        );
        let selected = d
            .canvas
            .selected
            .map(|i| format!("/pages/{index}/children/{i}"))
            .into_iter()
            .collect();
        let mut sh = Sheet::new(
            "Prototype interactions",
            "Connect a layer to a frame or edit an existing connection.",
        )
        .choices("Source layer", opts, selected, false)
        .action("Add link…", |s, f, w, cx| s.wire(&f[0], None, w, cx));
        let links = array(&body, "links");
        if !links.is_empty() {
            let options = links
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    (
                        i.to_string(),
                        format!(
                            "{} → {} · {}",
                            field(v, "from"),
                            field(v, "to"),
                            field(v, "trigger")
                        ),
                    )
                })
                .collect();
            sh = sh
                .choices("Connections", options, vec!["0".into()], false)
                .action("Edit connection…", |s, f, w, cx| {
                    let i = f[1].parse().map_err(|_| "Select a connection.")?;
                    s.wire("", Some(i), w, cx)
                });
        }
        self.show_sheet(sh, w, cx)
    }
    fn wire(
        &mut self,
        path: &str,
        i: Option<usize>,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Result<(), String> {
        let d = self
            .hub
            .tools
            .pages
            .document
            .as_ref()
            .ok_or("Open a design")?;
        let stamp = (d.id.clone(), d.seq, d.index);
        let mut body = d.json.clone();
        let screens = ds::ds_prototype_screens(body.to_string());
        let options = screens
            .into_iter()
            .map(|v| (v.id, format!("{} · {}", v.page_name, v.name)))
            .collect();
        let idx = if let Some(i) = i {
            if i >= array(&body, "links").len() {
                return Err("Connection changed. Reopen interactions.".into());
            }
            i
        } else {
            let source = body.pointer(required(path)?).ok_or("Select a layer.")?;
            let result = ds::ds_prototype_add_link(body.to_string(), string(source, "id"))
                .ok_or("Create a destination frame first.")?;
            body = read_json(&result.design_json)?;
            array(&body, "links")
                .iter()
                .position(|x| x["id"] == result.id)
                .ok_or("Cannot create link.")?
        };
        let v = &body["links"][idx];
        let mut sh = Sheet::new(
            "Frame connection",
            "Preview the staged design with Present.",
        )
        .choices("Destination", options, vec![string(v, "to")], false)
        .pick(
            "Trigger",
            &["click", "hover", "after-delay"],
            field(v, "trigger"),
        )
        .line(
            "Delay · ms",
            v["delay_ms"].as_i64().unwrap_or(800).to_string(),
            w,
            cx,
        )
        .pick(
            "Transition",
            &[
                "instant",
                "dissolve",
                "slide-left",
                "slide-right",
                "slide-up",
                "slide-down",
                "smart-animate",
            ],
            field(v, "transition"),
        )
        .line(
            "Duration · ms",
            v["duration_ms"].as_i64().unwrap_or(300).to_string(),
            w,
            cx,
        );
        for op in ["Apply", "Remove"] {
            if op == "Remove" && i.is_none() {
                break;
            }
            let stamp = stamp.clone();
            let body = body.clone();
            sh = sh.action(op, move |s, f, _, cx| {
                let mut body = body.clone();
                if op == "Remove" {
                    body["links"]
                        .as_array_mut()
                        .ok_or("Missing links")?
                        .remove(idx);
                } else {
                    let v = &mut body["links"][idx];
                    v["to"] = json!(required(&f[0])?);
                    v["trigger"] = json!(f[1]);
                    v["transition"] = json!(f[3]);
                    if f[1] == "after-delay" {
                        v["delay_ms"] = json!(number(&f[2], 0, 60000)?)
                    } else if let Some(obj) = v.as_object_mut() {
                        obj.remove("delay_ms");
                    }
                    v["duration_ms"] = json!(number(&f[4], 0, 5000)?);
                }
                s.stage_edit(&stamp, body, cx)
            })
        }
        self.show_sheet(sh, w, cx);
        Ok(())
    }
}
