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
        let formats = ["SVG", "PNG 1×", "PNG 2×", "PDF"];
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
        "PDF" => Ok(("pdf", encode_pdf(p, doc, images)?)),
        _ => Err("Unknown format"),
    }
}

/// Pure-Rust cross-platform multi-page PDF exporter using `/DCTDecode` JPEG streams.
/// Preserves exact page aspect ratios.
pub(super) fn encode_pdf(
    p: Destination,
    doc: &Value,
    images: &Artwork,
) -> Result<Vec<u8>, &'static str> {
    use image::codecs::jpeg::JpegEncoder;
    let pages = array(doc, "pages");
    let mut rendered: Vec<(u32, u32, Vec<u8>)> = Vec::new();
    let mut total_bytes = 0usize;
    for i in 0..pages.len() {
        let scene = artwork::scene(p, doc, i, images).ok_or("Unable to render page for PDF.")?;
        let w = (scene.size().width().ceil() as u32).clamp(1, 3840);
        let h = (scene.size().height().ceil() as u32).clamp(1, 3840);
        let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or("Invalid page size.")?;
        resvg::render(
            &scene,
            resvg::tiny_skia::Transform::identity(),
            &mut pixmap.as_mut(),
        );
        // Convert premultiplied RGBA pixmap to opaque RGB bytes for JPEG encoding.
        let src = pixmap.data();
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for px in src.as_chunks::<4>().0 {
            let a = u16::from(px[3]);
            if a == 255 {
                rgb.extend_from_slice(&px[..3]);
            } else if a == 0 {
                rgb.extend_from_slice(&[255, 255, 255]);
            } else {
                // Unpremultiply against white background.
                let inv = 255 - a;
                let r = ((u16::from(px[0]) + inv).min(255)) as u8;
                let g = ((u16::from(px[1]) + inv).min(255)) as u8;
                let b = ((u16::from(px[2]) + inv).min(255)) as u8;
                rgb.extend_from_slice(&[r, g, b]);
            }
        }
        let mut jpeg = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(&mut jpeg, 92);
        enc.encode(&rgb, w, h, image::ExtendedColorType::Rgb8)
            .map_err(|_| "Could not encode PDF page image.")?;
        total_bytes += jpeg.len();
        if total_bytes > 96 * 1024 * 1024 {
            return Err("PDF exceeds the export memory limit.");
        }
        rendered.push((w, h, jpeg));
    }
    if rendered.is_empty() {
        return Err("No visible pages to export.");
    }

    // Assemble a valid `%PDF-1.4` multi-page document.
    // Object IDs: 1 = Catalog, 2 = Pages, then for each page k (0..N):
    //   page_obj = 3 + k*3, img_obj = 4 + k*3, content_obj = 5 + k*3.
    let mut pdf = Vec::with_capacity(total_bytes + rendered.len() * 512);
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = vec![0]; // 1-indexed xref entries

    let mut push_obj = |id: usize, body: &[u8]| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };

    push_obj(1, b"<< /Type /Catalog /Pages 2 0 R >>");
    let kids: Vec<String> = (0..rendered.len())
        .map(|k| format!("{} 0 R", 3 + k * 3))
        .collect();
    let pages_dict = format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.join(" "),
        rendered.len()
    );
    push_obj(2, pages_dict.as_bytes());

    for (k, (w, h, jpeg)) in rendered.iter().enumerate() {
        let page_id = 3 + k * 3;
        let img_id = 4 + k * 3;
        let content_id = 5 + k * 3;
        // Scale to 72pt-per-inch friendly dimensions (max 792pt wide).
        let pt_w = (*w as f32).min(960.0);
        let pt_h = pt_w * (*h as f32) / (*w as f32).max(1.0);

        let page_dict = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pt_w:.2} {pt_h:.2}] \
             /Resources << /XObject << /Im0 {img_id} 0 R >> >> /Contents {content_id} 0 R >>"
        );
        push_obj(page_id, page_dict.as_bytes());

        let mut img_body = Vec::with_capacity(jpeg.len() + 160);
        img_body.extend_from_slice(
            format!(
                "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} \
                 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                jpeg.len()
            )
            .as_bytes(),
        );
        img_body.extend_from_slice(jpeg);
        img_body.extend_from_slice(b"\nendstream");
        push_obj(img_id, &img_body);

        let stream_cmd = format!("q {pt_w:.2} 0 0 {pt_h:.2} 0 0 cm /Im0 Do Q");
        let content_dict = format!(
            "<< /Length {} >>\nstream\n{stream_cmd}\nendstream",
            stream_cmd.len()
        );
        push_obj(content_id, content_dict.as_bytes());
    }

    let xref_pos = pdf.len();
    let count = offsets.len();
    pdf.extend_from_slice(format!("xref\n0 {count}\n0000000000 65535 f \n").as_bytes());
    for off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n")
            .as_bytes(),
    );
    Ok(pdf)
}

#[cfg(all(test, feature = "snapshots"))]
#[core::prelude::v1::test]
fn studio_exports_svg_png_and_pdf() {
    let mut design = sample();
    append_page(&mut design).unwrap();
    // The new page is empty, so give it something to paint.
    design["pages"][1]["children"] = design["pages"][0]["children"].clone();

    let images = Artwork::new();
    let (ext_svg, svg_bytes) = encode(Designs, &design, 0, &images, "SVG").unwrap();
    assert_eq!(ext_svg, "svg");
    assert!(std::str::from_utf8(&svg_bytes).unwrap().contains("<svg"));

    let (ext_png1, png1) = encode(Designs, &design, 0, &images, "PNG 1×").unwrap();
    let (ext_png2, png2) = encode(Designs, &design, 0, &images, "PNG 2×").unwrap();
    assert_eq!((ext_png1, ext_png2), ("png", "png"));
    assert!(png2.len() > png1.len());

    let (ext_pdf, pdf_bytes) = encode(Designs, &design, 0, &images, "PDF").unwrap();
    assert_eq!(ext_pdf, "pdf");
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));
    // Two pages -> PDF must contain exactly `/Count 2`.
    let pdf_latin = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_latin.contains("/Count 2"));

    assert!(encode(Designs, &design, 0, &images, "PPTX").is_err());
}

#[cfg(all(test, feature = "snapshots"))]
#[core::prelude::v1::test]
fn studio_png_scales_both_axes_and_layer_picker_excludes_locked_children() {
    let doc = sample();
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
