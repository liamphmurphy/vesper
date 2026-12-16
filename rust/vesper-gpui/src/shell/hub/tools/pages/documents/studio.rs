use super::*;

impl DocumentView {
    pub(super) fn stage_structure(&mut self, json: Value) {
        let old = std::mem::replace(&mut self.json, json);
        self.canvas.redo.clear();
        self.canvas
            .undo
            .push(manipulation::LayerEdit::Structure(old));
        self.canvas.selected = None;
        self.show(self.kind, self.index)
    }
}

pub(super) fn layer_choices(
    page: &Value,
    path: &str,
    depth: usize,
    opts: &mut Vec<(String, String)>,
) {
    for (n, layer) in array(page, "children").iter().enumerate() {
        if layer["locked"] == true {
            continue;
        }
        let key = format!("{path}/children/{n}");
        let text = ds::ds_plain_text(layer["paragraphs"].to_string());
        let desc = if text.is_empty() { title(layer) } else { text };
        opts.push((
            key.clone(),
            format!(
                "{}{} · {}",
                "↳ ".repeat(depth),
                field(layer, "type"),
                desc.chars().take(36).collect::<String>()
            ),
        ));
        layer_choices(layer, &key, depth + 1, opts)
    }
}

impl Workspace {
    pub(super) fn stage_edit(
        &mut self,
        stamp: &(String, i64, usize),
        body: Value,
        cx: &mut Cx,
    ) -> Result<(), String> {
        let doc = self
            .hub
            .tools
            .pages
            .document
            .as_mut()
            .filter(|d| d.id == stamp.0 && d.seq == stamp.1 && d.index == stamp.2)
            .ok_or("Reopen the current version.")?;
        editable_body(doc.kind, &body.to_string())?;
        doc.stage_structure(body);
        self.close_sheet(cx);
        Ok(())
    }
    pub(in crate::shell::hub::tools) fn organize_design(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(d) = &self.hub.tools.pages.document else {
            return;
        };
        let stamp = (d.id.clone(), d.seq, d.index);
        let original = Rc::new(d.json.clone());
        let mut options = vec![];
        layer_choices(
            &d.json["pages"][d.index],
            &format!("/pages/{}", d.index),
            0,
            &mut options,
        );
        let mut sh = Sheet::new(
            "Organize layers",
            "Choose siblings to group, or a single layer to edit. Locked layers are excluded.",
        )
        .choices("Layers", options, vec![], true);
        for name in ["Group", "Duplicate", "Ungroup", "Edit child…"] {
            let stamp = stamp.clone();
            let original = original.clone();
            sh = sh.action(name, move |s, f, w, cx| {
                let paths = f[0].lines().collect::<Vec<_>>();
                let ids = paths
                    .iter()
                    .filter_map(|key| original.pointer(key))
                    .map(|node| string(node, "id"))
                    .collect::<Vec<_>>();
                if ids.is_empty() {
                    return Err("Select a layer.".into());
                }
                let source = original.to_string();
                let next = match name {
                    "Group" => {
                        ds::ds_group_nodes(source, ids)
                            .ok_or("Select at least two siblings.")?
                            .design_json
                    }
                    "Duplicate" => {
                        ds::ds_duplicate_nodes(source, ids, 16.)
                            .map_err(|_| "Cannot duplicate this selection.")?
                            .design_json
                    }
                    "Ungroup" => {
                        ds::ds_ungroup_nodes(source, ids)
                            .map_err(|_| "Select a group.")?
                            .design_json
                    }
                    _ => {
                        if paths.len() != 1 {
                            return Err("Choose one layer to edit.".into());
                        }
                        let key = paths[0].to_string();
                        let node = original.pointer(&key).ok_or("Missing layer")?;
                        let mut edit = Sheet::new("Edit layer", field(node, "name"));
                        let mut keys = vec![];
                        for k in ["x", "y", "w", "h"] {
                            if let Some(value) = node[k].as_f64() {
                                keys.push(k);
                                edit = edit.line(k, value.to_string(), w, cx)
                            }
                        }
                        let text = node["type"] == "text";
                        if text {
                            edit = edit.area(
                                "Text",
                                ds::ds_plain_text(node["paragraphs"].to_string()),
                                w,
                                cx,
                            )
                        }
                        let original = original.clone();
                        let stamp = stamp.clone();
                        s.show_sheet(
                            edit.action("Preview", move |s, f, _, cx| {
                                let mut body = (*original).clone();
                                let el = body.pointer_mut(&key).ok_or("Missing layer")?;
                                for (n, k) in keys.iter().enumerate() {
                                    let v = f[n]
                                        .parse::<f64>()
                                        .ok()
                                        .filter(|v| {
                                            v.is_finite()
                                                && v.abs() <= 100000.
                                                && (!matches!(*k, "w" | "h") || *v > 0.)
                                        })
                                        .ok_or("Check the layer dimensions.")?;
                                    el[*k] = json!(v)
                                }
                                if text
                                    && ds::ds_plain_text(el["paragraphs"].to_string())
                                        != f[keys.len()]
                                {
                                    edit_paragraphs(&mut el["paragraphs"], &f[keys.len()])?
                                }
                                s.stage_edit(&stamp, body, cx)
                            }),
                            w,
                            cx,
                        );
                        return Ok(());
                    }
                };
                s.stage_edit(
                    &stamp,
                    serde_json::from_str(&next).map_err(|_| "Invalid design")?,
                    cx,
                )
            })
        }
        self.show_sheet(sh, w, cx)
    }

    pub(in crate::shell::hub::tools) fn slide_format(&mut self, w: &mut Window, cx: &mut Cx) {
        use sl::SlLayoutKind::*;
        let Some(d) = &self.hub.tools.pages.document else {
            return;
        };
        let stamp = (d.id.clone(), d.seq, d.index);
        let original = d.json.clone();
        let slide = &original["slides"][d.index];
        let layouts = [
            Title,
            TitleBody,
            TwoColumn,
            ImageRight,
            Section,
            Blank,
            Quote,
            BigNumber,
            ThreeColumn,
            Comparison,
            ImageFull,
            ImageLeft,
            Agenda,
            Closing,
        ];
        let themes = sl::sl_built_in_themes();
        let mut opts = vec![("current".into(), "Keep existing".into())];
        opts.extend(
            sl::sl_theme_order()
                .into_iter()
                .filter_map(|k| themes.get(&k).map(|t| (k.clone(), t.name.clone()))),
        );
        let sh = Sheet::new(
            "Slide & theme",
            "Speaker notes are private during presentation. Theme changes apply to the deck.",
        )
        .area("Speaker notes", field(slide, "notes"), w, cx)
        .choices(
            "Layout",
            layouts
                .iter()
                .map(|l| (json!(l).as_str().unwrap().into(), l.label().into()))
                .collect(),
            vec![string(slide, "layout")],
            false,
        )
        .choices("Deck theme", opts, vec!["current".into()], false)
        .swatches(
            themes
                .iter()
                .map(|(k, t)| {
                    let c = &t.colors;
                    (
                        k.clone(),
                        [&c.background, &c.heading, &c.accent, &c.accent2]
                            .into_iter()
                            .filter_map(|v| u32::from_str_radix(v.trim_start_matches('#'), 16).ok())
                            .collect(),
                    )
                })
                .collect(),
        )
        .line("Accent override · #RRGGBB", "", w, cx)
        .pick(
            "Presentation",
            &["Show", "Hide"],
            if slide["hidden"] == true {
                "Hide"
            } else {
                "Show"
            },
        );
        self.show_sheet(
            sh.action("Preview", move |s, f, _, cx| {
                let mut doc = original.clone();
                let page = &mut doc["slides"][stamp.2];
                if f[1] != field(page, "layout") {
                    let slide = serde_json::from_value(page.clone())
                        .map_err(|_| "Cannot read this layout.")?;
                    let layout =
                        serde_json::from_value(json!(f[1])).map_err(|_| "Select a layout.")?;
                    *page = json!(sl::schema::relayout(&slide, layout));
                }
                page["notes"] = json!(f[0]);
                page["hidden"] = json!(f[4] == "Hide");
                if let Some(theme) = themes.get(&f[2]) {
                    doc["theme"] = json!(theme)
                }
                if !f[3].is_empty() {
                    if f[3].len() != 7
                        || !f[3].starts_with('#')
                        || !f[3][1..].bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        return Err("Use #RRGGBB.".into());
                    }
                    doc["theme"]["colors"]["accent"] = json!(f[3])
                }
                s.stage_edit(&stamp, doc, cx)
            }),
            w,
            cx,
        )
    }

    pub(in crate::shell::hub::tools) fn export_studio(
        &mut self,
        name: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(d) = &self.hub.tools.pages.document else {
            return;
        };
        let p = d.kind;
        let doc = d.json.clone();
        let index = d.index;
        let images = d.images.clone();
        let mut formats = if p == Slides {
            vec!["PPTX"]
        } else {
            vec!["SVG", "PNG 1×", "PNG 2×"]
        };
        if cfg!(target_os = "macos") {
            formats.push("PDF")
        }
        let sh = Sheet::new("Export", name.clone())
            .pick("Format", &formats, formats[0])
            .pick("Destination", &["Save as…", "Library"], "Save as…");
        self.show_sheet(
            sh.action("Export", move |s, f, w, cx| {
                let format = f[0].clone();
                let upload = f[1] == "Library";
                let name = knowledge::suggested_name(&name);
                let doc = doc.clone();
                let images = images.clone();
                let epoch = s.account.epoch;
                let client = s.client.clone();
                let active = s.hub.tools.sheet.as_mut().unwrap();
                active.busy = true;
                let token = active.token.clone();
                cx.spawn_in(w, async move |this, cx| {
                    let mut result = cx
                        .background_executor()
                        .spawn(async move {
                            let (ext, data) = encode(p, &doc, index, &images, &format)?;
                            Ok::<_, &'static str>((format!("{name}.{ext}"), data))
                        })
                        .await;
                    if upload && let Ok((name, bytes)) = result {
                        if !this
                            .read_with(cx, |s, _| {
                                s.account.epoch == epoch
                                    && s.hub
                                        .tools
                                        .sheet
                                        .as_ref()
                                        .is_some_and(|x| Rc::ptr_eq(&x.token, &token))
                            })
                            .unwrap_or(false)
                        {
                            return;
                        }
                        result = if let Some(client) = client {
                            client
                                .library_export(name.clone(), bytes)
                                .recv()
                                .await
                                .unwrap_or(Err("Session closed"))
                                .map(|_| (name, vec![]))
                        } else {
                            Err("Sign in to save to Library.")
                        }
                    }
                    let _ = this.update_in(cx, |s, w, cx| {
                        if s.account.epoch != epoch
                            || !s
                                .hub
                                .tools
                                .sheet
                                .as_ref()
                                .is_some_and(|x| Rc::ptr_eq(&x.token, &token))
                        {
                            return;
                        }
                        match result {
                            Ok((name, data)) => {
                                s.close_sheet(cx);
                                if upload {
                                    s.hub.notice = Some(format!("Saved {name} to Library."))
                                } else {
                                    s.export_artwork(name, data, w, cx)
                                }
                            }
                            Err(e) => s.sheet_error(e, cx),
                        }
                    });
                })
                .detach();
                Ok(())
            }),
            w,
            cx,
        )
    }
}
fn png(
    p: Destination,
    doc: &Value,
    index: usize,
    images: &Artwork,
    scale: f32,
) -> Result<Vec<u8>, &'static str> {
    let scene = artwork::scene(p, doc, index, images).ok_or("Unable to render the page.")?;
    let w = (scene.size().width() * scale).ceil() as u32;
    let h = (scene.size().height() * scale).ceil() as u32;
    if u64::from(w) * u64::from(h) > 32_000_000 {
        return Err("This page is too large. Choose a smaller scale.");
    }
    let mut image = resvg::tiny_skia::Pixmap::new(w, h).ok_or("Invalid page size.")?;
    resvg::render(
        &scene,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut image.as_mut(),
    );
    image.encode_png().map_err(|_| "Could not encode PNG.")
}
fn encode(
    p: Destination,
    doc: &Value,
    index: usize,
    images: &Artwork,
    format: &str,
) -> Result<(&'static str, Vec<u8>), &'static str> {
    match format {
        "SVG" => Ok((
            "svg",
            artwork::render(p, doc, index, images)
                .ok_or("Cannot render SVG")?
                .into_bytes(),
        )),
        "PPTX" => Ok((
            "pptx",
            export_pptx(
                sl::sl_parse_deck(doc.to_string()).map_err(|_| "Invalid deck")?,
                images,
            ),
        )),
        "PNG 1×" | "PNG 2×" => Ok((
            "png",
            png(
                p,
                doc,
                index,
                images,
                if format == "PNG 1×" { 1. } else { 2. },
            )?,
        )),
        "PDF" => {
            use base64::{Engine, engine::general_purpose::STANDARD};
            use std::{
                io::Write,
                process::{Command, Stdio},
            };
            let mut pages = vec![];
            let mut total = 0;
            for i in 0..array(doc, page_key(p)).len() {
                let bytes = png(p, doc, i, images, 1.)?;
                total += bytes.len();
                if total > 96 * 1024 * 1024 {
                    return Err("PDF exceeds the export memory limit.");
                }
                pages.push(STANDARD.encode(bytes))
            }
            if pages.is_empty() {
                return Err("Empty document.");
            }
            let mut child = Command::new(
                std::env::current_exe()
                    .map_err(|_| "Missing bundle")?
                    .with_file_name("VesperReader"),
            )
            .env_clear()
            .args(["Studio", "--export-images"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| "Open the Mac bundle to export PDF.")?;
            let written = child
                .stdin
                .take()
                .unwrap()
                .write_all(json!(pages).to_string().as_bytes());
            let out = child
                .wait_with_output()
                .map_err(|_| "PDF export interrupted")?;
            if written.is_err() || !out.status.success() || !out.stdout.starts_with(b"%PDF-") {
                return Err("PDF creation failed.");
            }
            Ok(("pdf", out.stdout))
        }
        _ => Err("Unknown format"),
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[core::prelude::v1::test]
fn studio_png_scales_both_axes_and_layer_picker_excludes_locked_children() {
    let doc = sample(Designs);
    let size = |scale| {
        let bytes = png(Designs, &doc, 0, &Artwork::new(), scale).unwrap();
        let buf = resvg::tiny_skia::Pixmap::decode_png(&bytes).unwrap();
        (buf.width(), buf.height())
    };
    let (w, h) = size(1.);
    assert_eq!(size(2.), (2 * w, 2 * h));
    let page = json!({"children":[{"type":"group","locked":true,"children":[{"type":"text"}]},{"type":"group","children":[{"type":"text"}]}]});
    let mut items = vec![];
    layer_choices(&page, "", 0, &mut items);
    assert_eq!(items.len(), 2);
    assert_eq!(items[1].0, "/children/1/children/0");
}
