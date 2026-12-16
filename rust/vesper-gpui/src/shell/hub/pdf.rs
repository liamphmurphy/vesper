//! Only resolve server asset IDs. A PDF link cannot specify where to send the session.
use super::*;
fn source(href: &str) -> Option<(String, bool, String)> {
    let query = href.split_once('?')?.1.split('#').next()?;
    let fields = url::form_urlencoded::parse(query.as_bytes()).collect::<HashMap<_, _>>();
    let src = fields.get("src")?;
    let (id, library) = crate::live::media::document_resource(src)?;
    let title = fields.get("title").map_or("Document.pdf", |v| v.as_ref());
    Some((id.to_owned(), library, knowledge::suggested_name(title)))
}
impl Workspace {
    pub(super) fn standalone_pdf(&mut self, href: &str, w: &mut Window, cx: &mut Cx) {
        let Some((id, from_library, name)) = source(href) else {
            self.hub.notice =
                Some("This PDF source isn’t supported. Open a Library or Knowledge PDF.".into());
            return;
        };
        let page_num = href
            .split_once('?')
            .and_then(|(_, query)| {
                url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "page")
            })
            .and_then(|(_, value)| value.parse::<usize>().ok())
            .filter(|i| *i >= 1);
        let source_path = if from_library {
            format!("/api/v1/library/{id}/content")
        } else {
            format!("/api/v1/knowledge/assets/{id}")
        };
        self.standalone_pdf_open = true;
        self.ensure_knowledge_pdf(source_path, name, page_num, w, cx);
        cx.notify();
    }

    pub(super) fn standalone_pdf_screen(&self, cx: &mut Cx) -> Div {
        stack()
            .flex_1()
            .min_h_0()
            .child(
                row()
                    .px_4()
                    .py_2()
                    .bg(rgb(SURFACE))
                    .border_b_1()
                    .border_color(rgb(hig::LINE))
                    .child(
                        button("pdf-back-library", "‹ Library").on_click(cx.listener(
                            |ws, _, _, cx| {
                                ws.standalone_pdf_open = false;
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(self.render_knowledge_pdf(true, cx))
    }

    pub(in crate::shell) fn open_pdf_reader(
        &self,
        id: String,
        from_library: bool,
        name: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.open_pdf_at(id, from_library, name, None, w, cx)
    }
    fn open_pdf_at(
        &self,
        id: String,
        from_library: bool,
        name: String,
        page: Option<u32>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(client) = &self.client else { return };
        let source = if from_library {
            format!("/api/v1/library/{id}/content")
        } else {
            format!("/api/v1/knowledge/assets/{id}")
        };
        let rx = if from_library {
            client.library_bytes(id)
        } else {
            client.asset_bytes(id)
        };
        self.read_asset(rx, name, Some((source, page)), w, cx)
    }

    #[cfg(target_os = "macos")]
    pub(in crate::shell) fn play_chat_media(
        &self,
        chat: String,
        id: String,
        video: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.pages[self.nav.current()].existing.as_ref() != Some(&chat) {
            return;
        }
        let Some(client) = self.client.as_ref() else {
            return;
        };
        let name = if video { "Video.mp4" } else { "Audio.mp3" };
        self.read_asset(client.chat_media(chat, id, video), name.into(), None, w, cx)
    }

    fn read_asset(
        &self,
        rx: async_channel::Receiver<Result<Vec<u8>, &'static str>>,
        name: String,
        source: Option<(String, Option<u32>)>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let pdf = source.is_some();
        let origin = self.nav.current();
        let editor = self.knowledge.editor.entity_id();
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            let data = rx.recv().await;
            if !this
                .update_in(cx, |s, _, _| {
                    s.account.epoch == epoch
                        && s.nav.current() == origin
                        && (origin != NOTE || s.knowledge.editor.entity_id() == editor)
                })
                .unwrap_or(false)
            {
                return;
            }
            let result = match data {
                Ok(Ok(bytes)) if !bytes.is_empty() && (!pdf || bytes.starts_with(b"%PDF-")) => {
                    #[cfg(target_os = "macos")]
                    if let Some(source) = source {
                        let _ =
                            this.update_in(cx, |s, w, cx| s.study_pdf(source, name, bytes, w, cx));
                        return;
                    }
                    cx.background_executor()
                        .spawn(async move { library::open_reader(bytes, name) })
                        .await
                }
                Ok(Err(error)) => Err(error),
                _ => Err(if pdf {
                    "Could not open this PDF."
                } else {
                    "Could not open this media."
                }),
            };
            if let Err(e) = result {
                let _ = this.update_in(cx, |s, _, cx| {
                    if s.account.epoch == epoch {
                        if origin == NOTE {
                            s.desktop.warning = Some(e);
                        } else if s.pages[origin].existing.is_some() {
                            s.pages[origin].notice = Some(e.into());
                        } else {
                            s.hub.notice = Some(e.into());
                        }
                        cx.notify()
                    }
                });
            }
        })
        .detach()
    }
}

impl Workspace {
    pub(in crate::shell) fn print_current(&mut self, w: &mut Window, cx: &mut Cx) {
        let i = self.nav.current();
        let d = &self.pages[i];
        let mut title = d.page.title.clone();
        let body = match self.route() {
            Some(Route::Page(Destination::Artifacts)) => {
                let data = self.hub.data("Artifact");
                title = string(data, "title");
                string(data, "body_md")
            }
            None if i == NOTE && self.client.is_some() => {
                self.knowledge.editor.read(cx).value().to_string()
            }
            None if i == NOTE => d.editor.read(cx).value().to_string(),
            None if i != SPACES => d
                .page
                .messages
                .iter()
                .map(|m| format!("## {}\n\n{}", m.author, m.body))
                .collect::<Vec<_>>()
                .join("\n\n"),
            _ => String::new(),
        };
        self.print_options(title, body, (i != NOTE).then_some(&Value::Null), w, cx)
    }

    pub(super) fn print_remote(&self, kind: &str, id: &str, w: &mut Window, cx: &mut Cx) {
        let from = self.nav.current();
        let base = if kind == "knowledge" {
            "knowledge/pages"
        } else {
            "artifacts"
        };
        self.request(
            Method::GET,
            format!("/api/v1/{base}/{id}"),
            None,
            w,
            cx,
            move |s, v, w, cx| {
                if s.nav.current() != from {
                    return;
                }
                if let Ok(data) = v {
                    s.print_options(
                        string(&data, "title"),
                        string(&data, "body_md"),
                        Some(&data),
                        w,
                        cx,
                    )
                } else {
                    s.desktop.warning = Some("Could not load the document for printing.");
                    cx.notify()
                }
            },
        )
    }
    pub(in crate::shell) fn print_source(
        &mut self,
        title: String,
        body: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.print_options(title, body, Some(&Value::Null), w, cx)
    }
    fn print_options(
        &mut self,
        title: String,
        body: String,
        page: Option<&Value>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if body.trim().is_empty() {
            self.desktop.warning =
                Some("Open a chat, Knowledge page or artifact with text to print.");
            cx.notify();
            return;
        }
        #[cfg(target_os = "macos")]
        {
            use vesper_client_knowledge::panels::print_doc::{
                strip_duplicate_leading_heading, strip_obsidian_block_ids, strip_wiki_brackets,
            };
            let slots = self.print_images(&body, page);
            let epoch = self.account.epoch;
            self.show_sheet(tools::Sheet::new("Print or save PDF","Available images are embedded locally. Unavailable images keep their labels.")
                .pick("Text size",&["Compact","Standard","Large"],"Standard")
                .pick("Print date and source",&["Hide","Include"],"Hide")
                .action("Preview",move|s,f,w,cx|{
                    if s.account.epoch!=epoch{return Err("Reopen the document in this account.".into())}
                    s.close_sheet(cx);
                    let (title,mut body,slots,client)=(title.clone(),body.clone(),slots.clone(),s.client.clone());
                    let style=f[0].clone();
                    let metadata=f[1]=="Include";
                    cx.spawn_in(w, async move |this, cx| {
                        use base64::Engine as _;
                        let mut images=HashMap::new();
                        let mut budget=32usize*1024*1024;
                        let mut end=body.len();
                        if let Some(client)=client {
                            for (range,path) in slots.into_iter().take(64).rev(){
                                if range.end>end||budget==0{continue}
                                if let Ok(Ok(crate::live::media::Preview::Png(png)))=client.preview(path).recv().await
                                    && png.len()<=budget {
                                    budget-=png.len();
                                    let token=format!("<!-- vesper-image-{} -->",images.len());
                                    end=range.start;
                                    body.replace_range(range,&format!("\n{token}\n"));
                                    images.insert(token,base64::engine::general_purpose::STANDARD.encode(png));
                                }
                            }
                        }
                        if !this.update_in(cx,|s,_,_|s.account.epoch==epoch).unwrap_or(false){return}
                        let res=cx.background_executor().spawn(async move {
                            let clean=strip_wiki_brackets(&strip_obsidian_block_ids(&strip_duplicate_leading_heading(&body,&title)));
                            let job=serde_json::json!({"markdown":clean,"images":images,"style":style,"metadata":metadata});
                            library::reader_process(job.to_string().into_bytes(),title,true)
                        }).await;
                        if let Err(e)=res{let _=this.update_in(cx,|s,_,cx|{s.desktop.warning=Some(e);cx.notify()});}
                    }).detach();
                    Ok(())
                }),w,cx)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (title, w, page);
            self.desktop.warning = Some("Print preview is currently available on macOS.");
            cx.notify()
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reader_links_only_resolve_local_asset_references() {
        let (id, lib, title) =
            source("/pdf?src=%2Fapi%2Fv1%2Flibrary%2Fabc-23%2Fcontent&title=Review+notes").unwrap();
        assert_eq!(id, "abc-23");
        assert!(lib);
        assert_eq!(title, "Review notes");
        assert!(!source("/pdf?src=/api/v1/knowledge/assets/def").unwrap().1);
        for src in [
            "https://invalid.example/content",
            "/api/v1/library/%2e%2e/content",
            "/api/v1/knowledge/assets/x%2Fz",
        ] {
            assert!(source(&format!("/pdf?src={src}")).is_none())
        }
    }
}
