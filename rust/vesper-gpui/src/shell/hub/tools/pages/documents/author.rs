use super::*;
use sl::layout::{SlReviewDecision, SlReviewDecisionEntry};

pub(super) fn duplicate_slide(body: &mut Value, index: usize) -> Result<(), String> {
    let slides = body["slides"].as_array_mut().ok_or("Missing slides.")?;
    let mut slide = slides.get(index).ok_or("Select a slide.")?.clone();
    slide["id"] = json!(sl::sl_new_id("s".into()));
    if let Some(elements) = slide["elements"].as_array_mut() {
        for el in elements {
            el["id"] = json!(sl::sl_new_id("e".into()))
        }
    }
    slides.insert(index + 1, slide);
    Ok(())
}
fn toggle(v: bool) -> &'static str {
    if v { "On" } else { "Off" }
}
impl Workspace {
    pub(super) fn new_scene(&mut self, p: Destination, w: &mut Window, cx: &mut Cx) {
        if p == Designs {
            return self.choose_scene(p, Value::Null, Value::Null, w, cx);
        }
        self.inspect_resource(
            "New deck",
            "/api/v1/slide-starters".into(),
            w,
            cx,
            move |s, starters, w, cx| {
                s.sheet_request(
                    Method::GET,
                    "/api/v1/slide-themes".into(),
                    None,
                    w,
                    cx,
                    move |s, themes, w, cx| s.choose_scene(p, starters, themes, w, cx),
                )
            },
        )
    }
    fn choose_scene(
        &mut self,
        p: Destination,
        starters: Value,
        themes: Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let mut sh = Sheet::new(
            if p == Slides {
                "New deck"
            } else {
                "New design"
            },
            "Choose your starting content.",
        )
        .line("Title", "", w, cx);
        if p == Slides {
            let mut opts = vec![("".into(), "Blank".into())];
            opts.extend(array(&starters, "starters").iter().map(|v| {
                (
                    string(v, "key"),
                    format!("{} · {} slides", field(v, "name"), v["slide_count"]),
                )
            }));
            let mut names = vec![("".into(), "Default".into())];
            names.extend(
                array(&themes, "themes")
                    .iter()
                    .map(|v| (string(v, "name"), string(v, "name"))),
            );
            sh = sh.choices("Starter", opts, vec!["".into()], false).choices(
                "Theme",
                names,
                vec!["".into()],
                false,
            )
        } else {
            sh = sh.pick(
                "Starter",
                &["blank", "mobile-flow", "web-flow", "diagram", "wireframe"],
                "blank",
            )
        }
        self.show_sheet(sh.action("Create",move|s,f,w,cx|{
            let data=json!({"title":required(&f[0])?,"starter":f[1],"theme":f.get(2).cloned().unwrap_or_default()});
            s.sheet_request(Method::POST,format!("/api/v1/{}",p.index().1),Some(data),w,cx,move|s,v,w,cx|{s.close_sheet(cx);s.open_page(p,field(&v,"id"),w,cx)});Ok(())
        }),w,cx)
    }
    pub(super) fn scene_tools(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_ref() else {
            return;
        };
        let p = doc.kind;
        let idx = doc.index;
        let id = doc.id.clone();
        let stamp = (id.clone(), doc.seq, idx);
        let meta = self.meta(p);
        let mut sh = Sheet::new(
            title(meta),
            format!("Version {} · page {}", doc.seq, idx + 1),
        );
        if p == Designs {
            let settings = &meta["settings"];
            let path = format!("/api/v1/designs/{id}/settings");
            let mut opts = vec![];
            let page = &doc.json["pages"][idx];
            studio::layer_choices(page, &format!("/pages/{idx}"), 0, &mut opts);
            let layers = opts
                .into_iter()
                .filter_map(|(key, label)| Some((string(doc.json.pointer(&key)?, "id"), label)))
                .collect();
            let picked = doc
                .canvas
                .selected
                .and_then(|j| array(page, "children").get(j))
                .map(|x| string(x, "id"))
                .into_iter()
                .collect();
            let page_id = string(page, "id");
            let (x, y, width, height) = doc.canvas.bounds.unwrap_or((0., 0., 1., 1.));
            let zoom = doc.canvas.zoom.unwrap_or(1.);
            let space = meta["space_id"].as_str().map(str::to_owned);
            sh=sh.pick("Allow direct persona edits",&["On","Off"],toggle(settings["direct_edit"]==true))
                .pick("Pause persona",&["On","Off"],toggle(settings["persona_paused"]==true))
                .action("Save permissions",move|s,f,w,cx|{
                    let data=json!({"direct_edit":f[0]=="On","paused":f[1]=="On"});
                    s.sheet_request(Method::PATCH,path.clone(),Some(data),w,cx,|s,_,w,cx|{s.close_sheet(cx);s.refresh_hub(w,cx)});Ok(())
                })
                .choices("Attach layers to Chat",layers,picked,true)
                .line("Question","",w,cx).action("Draft question",move|s,f,w,cx|{
                    let nodes=f[2].lines().collect::<Vec<_>>();if nodes.is_empty()||nodes.len()>100{return Err("Select 1 to 100 layers.".into())}
                    let reference=json!({"kind":"canvas","id":id,"selection":{"nodes":nodes,"page":page_id,"viewport":{"x":x,"y":y,"w":width,"h":height,"zoom":zoom}}});
                    let prompt=required(&f[3])?.to_owned();s.new_in_space(space.clone(),w,cx);let i=s.nav.current();
                    s.pages[i].options.context_refs.push(reference);s.prepare_prompt(i,prompt,w,cx)
                });
        } else {
            let theme = doc.json["theme"].clone();
            let original = Rc::new(doc.json.clone());
            sh = sh
                .line("Save current theme as", "", w, cx)
                .action("Save theme", move |s, f, w, cx| {
                    let mut data = theme.clone();
                    data["name"] = json!(required(&f[0])?);
                    s.sheet_request(
                        Method::POST,
                        "/api/v1/slide-themes".into(),
                        Some(data),
                        w,
                        cx,
                        |s, _, w, cx| {
                            s.result_sheet(
                                "Theme saved",
                                "Choose it in another deck under Document tools.",
                                w,
                                cx,
                            )
                        },
                    );
                    Ok(())
                })
                .action("Apply theme…", |s, _, w, cx| {
                    s.choose_theme(w, cx);
                    Ok(())
                })
                .action("Review version…", |s, _, w, cx| {
                    s.review_deck(w, cx);
                    Ok(())
                });
            let els = array(&doc.json["slides"][idx], "elements");
            sh = sh.choices(
                "Element",
                els.iter()
                    .enumerate()
                    .map(|(i, e)| (i.to_string(), format!("{} · {}", i + 1, field(e, "type"))))
                    .collect(),
                doc.canvas
                    .selected
                    .map(|i| i.to_string())
                    .into_iter()
                    .collect(),
                false,
            );
            for label in [
                "Duplicate slide",
                "Delete slide",
                "Duplicate element",
                "Delete element",
            ] {
                let stamp = stamp.clone();
                let original = original.clone();
                sh = sh.action(label, move |s, f, _, cx| {
                    let mut body = (*original).clone();
                    match label {
                        "Duplicate slide" => duplicate_slide(&mut body, idx)?,
                        "Delete slide" => {
                            let slides = body["slides"].as_array_mut().ok_or("Missing slides")?;
                            if slides.len() <= 1 {
                                return Err("Keep at least one slide.".into());
                            }
                            slides.remove(idx);
                        }
                        _ => {
                            let i = f[1].parse::<usize>().map_err(|_| "Select an element.")?;
                            let els = body["slides"][idx]["elements"]
                                .as_array_mut()
                                .ok_or("No elements")?;
                            let mut el = els.get(i).ok_or("Missing element.")?.clone();
                            if label.starts_with("Delete") {
                                els.remove(i);
                            } else {
                                el["id"] = json!(sl::sl_new_id("e".into()));
                                els.insert(i + 1, el);
                            }
                        }
                    }
                    s.stage_edit(&stamp, body, cx)
                });
            }
        }
        sh = sh.action("Image…", |s, _, w, cx| {
            s.scene_image(w, cx);
            Ok(())
        });
        self.show_sheet(sh, w, cx)
    }
    fn choose_theme(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = &self.hub.tools.pages.document else {
            return;
        };
        let stamp = (doc.id.clone(), doc.seq, doc.index);
        let original = doc.json.clone();
        self.inspect_resource(
            "Deck themes",
            "/api/v1/slide-themes".into(),
            w,
            cx,
            move |s, v, w, cx| {
                let themes = array(&v, "themes").to_vec();
                let opts = themes
                    .iter()
                    .map(|t| (string(t, "id"), string(t, "name")))
                    .collect();
                let sh = Sheet::new("Apply theme", "Preview the change before saving a version.")
                    .choices("Saved themes", opts, vec![], false)
                    .action("Preview", move |s, f, _, cx| {
                        let t = themes
                            .iter()
                            .find(|v| v["id"] == f[0])
                            .ok_or("Choose a theme.")?;
                        let mut body = original.clone();
                        body["theme"] =
                            json!({"name":t["name"],"fonts":t["fonts"],"colors":t["colors"]});
                        s.stage_edit(&stamp, body, cx)
                    });
                s.show_sheet(sh, w, cx)
            },
        )
    }
    fn scene_image(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = &self.hub.tools.pages.document else {
            return;
        };
        let p = doc.kind;
        let stamp = (doc.id.clone(), doc.seq, doc.index);
        let original = doc.json.clone();
        let key = if p == Slides { "elements" } else { "children" };
        let mut opts = vec![("insert".into(), "Insert new image".into())];
        opts.extend(
            array(&original[page_key(p)][doc.index], key)
                .iter()
                .enumerate()
                .filter(|(_, v)| v["type"] == "image" && v["locked"] != true)
                .map(|(i, v)| (i.to_string(), format!("Replace {} · {}", i + 1, title(v)))),
        );
        let path = format!("{}/{}/assets", p.index().1, doc.id);
        let sh=Sheet::new("Add image","Replacement keeps the existing frame and crop.").path("PNG or JPEG",true,false,w,cx).choices("Placement",opts,vec!["insert".into()],false)
            .action("Upload and preview",move|s,f,w,cx|{
                let stamp=stamp.clone();let mut body=original.clone();let pick=f[1].clone();
                s.document_upload(path.clone(),&f[0],w,cx,move|s,v,_,cx|{
                    let asset=string(&v,"id");if !valid(&asset)||v["canvas_id"]!=stamp.0{return s.sheet_error("Invalid asset.",cx)}
                    let Some(client)=s.client.as_ref()else{return};let rx=client.artwork(p==Slides,stamp.0.clone(),vec![asset.clone()]);
                    let Some(sh)=s.hub.tools.sheet.as_mut()else{return};let token=sh.token.clone();sh.busy=true;
                    cx.spawn(async move|weak,cx|{
                        let result=rx.recv().await;
                        let _=weak.update(cx,|s,cx|{
                            let Some(sh)=s.hub.tools.sheet.as_mut().filter(|sh|Rc::ptr_eq(&sh.token,&token))else{return};sh.busy=false;
                            let Some(image)=result.ok().and_then(Result::ok).and_then(|mut a|a.remove(&asset))else{return s.sheet_error("Could not decode image.",cx)};
                            body["assets"][&asset]=json!({"mime":v["content_type"],"w":image.width,"h":image.height});
                            let els=&mut body[page_key(p)][stamp.2][key];
                            if let Ok(i)=pick.parse::<usize>(){els[i]["asset"]=json!(asset)}
                            else{
                                let width=(image.width as f64).min(600.);let height=width*image.height as f64/image.width.max(1) as f64;
                                let frame=json!({"x":40,"y":40,"w":width,"h":height});
                                let el=if p==Slides{json!({"id":sl::sl_new_id("e".into()),"type":"image","frame":frame,"asset":asset})}
                                else{json!({"id":ds::ds_new_id("n".into()),"type":"image","name":"Image","x":40,"y":40,"w":width,"h":height,"fit":"cover","asset":asset})};
                                let Some(a)=els.as_array_mut()else{return s.sheet_error("Missing layer list.",cx)};a.push(el);
                            }
                            match s.stage_edit(&stamp,body,cx){
                                Ok(())=>if let Some(d)=s.hub.tools.pages.document.as_mut(){d.images.insert(asset,image);d.show(p,d.index)},
                                Err(e)=>s.sheet_error(e,cx)
                            }
                        });
                    }).detach()
                })
            });
        self.show_sheet(sh, w, cx)
    }
    pub(super) fn review_proposal(&mut self, proposal: Value, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = &self.hub.tools.pages.document else {
            return;
        };
        let id = doc.id.clone();
        let seq = doc.seq;
        let key = string(&proposal, "id");
        let ops = array(&proposal, "ops").to_vec();
        let original = doc.json.to_string();
        let mut sh = Sheet::new("Review individual changes", string(&proposal, "summary"));
        for (i, op) in ops.iter().enumerate() {
            sh = sh
                .pick(&format!("{}. {op}", i + 1), &["accepted", "rejected"], "")
                .line("Reason · optional", "", w, cx)
        }
        self.show_sheet(
            sh.action("Review final changes…", move |s, f, w, cx| {
                let mut keep = vec![];
                let mut decisions = vec![];
                for (i, pair) in f.as_chunks::<2>().0.iter().enumerate() {
                    let state = required(&pair[0])?;
                    if state == "accepted" {
                        keep.push(i as i32)
                    }
                    decisions.push(json!({"i":i,"state":state,"reason":pair[1]}))
                }
                let deps = ds::ds_review_dependencies(proposal["ops"].to_string());
                if keep.iter().any(|i| {
                    deps.get(*i as usize)
                        .is_some_and(|row| row.iter().any(|d| !keep.contains(d)))
                }) {
                    return Err("An accepted change depends on a rejected one.".into());
                }
                let after = ds::ds_review_apply_ops(
                    original.clone(),
                    proposal["ops"].to_string(),
                    Some(keep.clone()),
                )
                .map_err(|_| "Could not preview these operations.")?;
                let path = format!("/api/v1/designs/{id}/proposals/{key}/resolve");
                let proposal = proposal.clone();
                let sh = Sheet::new(
                    "Confirm review",
                    format!(
                        "Accept {} · Reject {}",
                        keep.len(),
                        decisions.len() - keep.len()
                    ),
                )
                .area("Resulting design · preview", after, w, cx)
                .action("Apply decisions", move |s, _, w, cx| {
                    if n(s.meta(Designs), "seq") != seq
                        || !s.hub.rows("Proposals", "proposals").contains(&proposal)
                    {
                        return Err("The proposal changed. Reopen the latest version.".into());
                    }
                    s.sheet_request(
                        Method::POST,
                        path.clone(),
                        Some(json!({"decisions":decisions})),
                        w,
                        cx,
                        |s, _, w, cx| {
                            s.close_sheet(cx);
                            s.refresh_hub(w, cx)
                        },
                    );
                    Ok(())
                });
                s.show_sheet(sh, w, cx);
                Ok(())
            }),
            w,
            cx,
        )
    }
    fn review_deck(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(d) = &self.hub.tools.pages.document else {
            return;
        };
        let meta = self.meta(Slides);
        let seq = d.seq;
        let id = d.id.clone();
        let stamp = (id.clone(), seq, d.index);
        let reviewed = n(meta, "reviewed_seq");
        let path = format!("/api/v1/docs/{id}/reviewed");
        let mark = move |s: &mut Workspace, _: &[String], w: &mut Window, cx: &mut Cx| {
            s.sheet_request(
                Method::POST,
                path.clone(),
                Some(json!({"seq":seq})),
                w,
                cx,
                |s, _, w, cx| {
                    s.close_sheet(cx);
                    s.refresh_hub(w, cx)
                },
            );
            Ok(())
        };
        if seq <= 1 || reviewed >= seq {
            return self.show_sheet(
                Sheet::new(format!("Version {seq}"), "No earlier unreviewed changes.")
                    .action("Mark reviewed", mark),
                w,
                cx,
            );
        }
        let Some(path) = version_path(Slides, meta) else {
            return;
        };
        let head = d.source.clone();
        let base = reviewed.max(1);
        self.inspect_resource("Deck changes",format!("/api/v1/{path}?seq={base}"),w,cx,move|s,v,w,cx|{
            let (Ok(before),Ok(head))=(sl::sl_parse_deck(string(&v,"body")),sl::sl_parse_deck(head))else{return s.sheet_error("Cannot read revisions.",cx)};
            if n(&v,"seq")!=base{return s.sheet_error("The earlier revision is unavailable.",cx)}
            let changes=sl::sl_deck_changes(before.clone(),head.clone());
            let mut sh=Sheet::new(format!("Version {base} → {seq}"),"Mark reviewed keeps this version. Preview a mix of revisions to save as a new version.");
            for c in &changes{sh=sh.pick(&format!("{} · {}",c.title,c.details.join(" · ")),&["Current","Earlier"],"Current")}
            sh=sh.action("Preview choices",move|s,f,_,cx|{
                let decisions=changes.iter().zip(f).map(|(c,pick)|SlReviewDecisionEntry{id:c.id_raw,decision:if pick=="Earlier"{SlReviewDecision::Reject}else{SlReviewDecision::Accept}}).collect();
                let resolved=sl::sl_resolve_deck(before.clone(),head.clone(),changes.clone(),decisions);
                let body=sl::sl_encode_deck(resolved).map_err(|_|"Invalid deck.")?;s.stage_edit(&stamp,read_json(&body)?,cx)
            }).action(format!("Mark v{seq} reviewed"),mark);
            s.show_sheet(sh,w,cx)
        })
    }
}

#[core::prelude::v1::test]
fn duplicate_keeps_notes_and_asset_refs_but_not_element_ids() {
    let mut body = json!({"slides":[{"id":"a","notes":"Read this","elements":[{"id":"b","type":"image","asset":"photo","frame":{"w":140,"h":80},"crop":{"x":12}}]}]});
    let original = body["slides"][0].clone();
    duplicate_slide(&mut body, 0).unwrap();
    let copy = &body["slides"][1];
    assert_eq!(body["slides"][0], original);
    assert_ne!(copy["id"], original["id"]);
    assert_eq!(copy["notes"], original["notes"]);
    assert_ne!(copy["elements"][0]["id"], "b");
    for k in ["asset", "frame", "crop"] {
        assert_eq!(copy["elements"][0][k], original["elements"][0][k])
    }
}
