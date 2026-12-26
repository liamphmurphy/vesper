use super::*;
fn toggle(v: bool) -> &'static str {
    if v { "On" } else { "Off" }
}
impl Workspace {
    pub(super) fn new_scene(&mut self, w: &mut Window, cx: &mut Cx) {
        let sh = Sheet::new("New design", "Choose your starting content.")
            .line("Title", "", w, cx)
            .pick(
                "Starter",
                &["blank", "mobile-flow", "web-flow", "diagram", "wireframe"],
                "blank",
            );
        self.show_sheet(
            sh.action("Create", move |s, f, w, cx| {
                let data = json!({"title":required(&f[0])?,"starter":f[1]});
                s.sheet_request(
                    Method::POST,
                    format!("/api/v1/{}", Designs.index().1),
                    Some(data),
                    w,
                    cx,
                    move |s, v, w, cx| {
                        s.close_sheet(cx);
                        s.open_page(Designs, field(&v, "id"), w, cx)
                    },
                );
                Ok(())
            }),
            w,
            cx,
        )
    }
    pub(super) fn scene_tools(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_ref() else {
            return;
        };
        let idx = doc.index;
        let id = doc.id.clone();
        let meta = self.meta(Designs);
        let mut sh = Sheet::new(
            title(meta),
            format!("Version {} · page {}", doc.seq, idx + 1),
        );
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
        sh = sh.action("Image…", |s, _, w, cx| {
            s.scene_image(w, cx);
            Ok(())
        });
        self.show_sheet(sh, w, cx)
    }
    fn scene_image(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = &self.hub.tools.pages.document else {
            return;
        };
        let stamp = (doc.id.clone(), doc.seq, doc.index);
        let original = doc.json.clone();
        let mut opts = vec![("insert".into(), "Insert new image".into())];
        opts.extend(
            array(&original["pages"][doc.index], "children")
                .iter()
                .enumerate()
                .filter(|(_, v)| v["type"] == "image" && v["locked"] != true)
                .map(|(i, v)| (i.to_string(), format!("Replace {} · {}", i + 1, title(v)))),
        );
        let path = format!("{}/{}/assets", Designs.index().1, doc.id);
        let sh=Sheet::new("Add image","Replacement keeps the existing frame and crop.").path("PNG or JPEG",true,false,w,cx).choices("Placement",opts,vec!["insert".into()],false)
            .action("Upload and preview",move|s,f,w,cx|{
                let stamp=stamp.clone();let mut body=original.clone();let pick=f[1].clone();
                s.document_upload(path.clone(),&f[0],w,cx,move|s,v,_,cx|{
                    let asset=string(&v,"id");if !valid(&asset)||v["canvas_id"]!=stamp.0{return s.sheet_error("Invalid asset.",cx)}
                    let Some(client)=s.client.as_ref()else{return};let rx=client.artwork(stamp.0.clone(),vec![asset.clone()]);
                    let Some(sh)=s.hub.tools.sheet.as_mut()else{return};let token=sh.token.clone();sh.busy=true;
                    cx.spawn(async move|weak,cx|{
                        let result=rx.recv().await;
                        let _=weak.update(cx,|s,cx|{
                            let Some(sh)=s.hub.tools.sheet.as_mut().filter(|sh|Rc::ptr_eq(&sh.token,&token))else{return};sh.busy=false;
                            let Some(image)=result.ok().and_then(Result::ok).and_then(|mut a|a.remove(&asset))else{return s.sheet_error("Could not decode image.",cx)};
                            body["assets"][&asset]=json!({"mime":v["content_type"],"w":image.width,"h":image.height});
                            let els=&mut body["pages"][stamp.2]["children"];
                            if let Ok(i)=pick.parse::<usize>(){els[i]["asset"]=json!(asset)}
                            else{
                                let width=(image.width as f64).min(600.);let height=width*image.height as f64/image.width.max(1) as f64;
                                let el=json!({"id":ds::ds_new_id("n".into()),"type":"image","name":"Image","x":40,"y":40,"w":width,"h":height,"fit":"cover","asset":asset});
                                let Some(a)=els.as_array_mut()else{return s.sheet_error("Missing layer list.",cx)};a.push(el);
                            }
                            match s.stage_edit(&stamp,body,cx){
                                Ok(())=>if let Some(d)=s.hub.tools.pages.document.as_mut(){d.images.insert(asset,image);d.show(Designs,d.index)},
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
}
