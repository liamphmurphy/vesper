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
                    .h(px(52.))
                    .px_4()
                    .bg(rgb(SURFACE))
                    .border_b_1()
                    .border_color(rgb(hig::LINE))
                    .child({
                        // A print preview returns to the page that printed it.
                        let origin = self.knowledge.pdf.origin;
                        button(
                            "pdf-back-library",
                            if origin.is_some() {
                                "‹ Back"
                            } else {
                                "‹ Library"
                            },
                        )
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.standalone_pdf_open = false;
                            if let Some(page) = origin.filter(|p| *p < ws.pages.len()) {
                                ws.navigate(page, w, cx)
                            }
                            cx.notify();
                        }))
                    }),
            )
            .child(self.render_knowledge_pdf(true, cx))
    }

    /// Every PDF opens in the GPUI viewer, which keeps highlights, notes,
    /// flashcards, reading position and printing in one place on every OS.
    pub(in crate::shell) fn open_pdf_reader(
        &mut self,
        id: String,
        from_library: bool,
        name: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let source = if from_library {
            format!("/api/v1/library/{id}/content")
        } else {
            format!("/api/v1/knowledge/assets/{id}")
        };
        let href = format!(
            "/pdf?{}",
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("src", &source)
                .append_pair("title", &name)
                .finish()
        );
        if self.route() == Some(Route::Library) {
            self.standalone_pdf(&href, w, cx)
        } else {
            self.hub_open(&href, w, cx)
        }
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
        self.read_asset(client.chat_media(chat, id, video), name.into(), w, cx)
    }

    #[cfg(target_os = "macos")]
    fn read_asset(
        &self,
        rx: async_channel::Receiver<Result<Vec<u8>, &'static str>>,
        name: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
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
                Ok(Ok(bytes)) if !bytes.is_empty() => {
                    cx.background_executor()
                        .spawn(async move { library::open_reader(bytes, name) })
                        .await
                }
                Ok(Err(error)) => Err(error),
                _ => Err("Could not open this media."),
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
    /// The rendered document opens in the PDF viewer with Print… and Save copy….
    #[cfg(any(target_os = "macos", test))]
    pub(in crate::shell) fn open_print_preview(
        &mut self,
        title: String,
        pdf: Vec<u8>,
        origin: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.show_route(Route::Library, w, cx);
        self.standalone_pdf_open = true;
        self.open_local_pdf(title, pdf, Some(origin), w, cx);
    }

    /// Prints the PDF the viewer shows; failures land on the viewer's error bar.
    pub(in crate::shell) fn print_pdf_bytes(
        &self,
        bytes: std::sync::Arc<Vec<u8>>,
        title: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let generation = self.knowledge.pdf.generation;
        cx.spawn_in(w, async move |this, cx| {
            let printed = cx
                .background_executor()
                .spawn(async move { library::print_pdf(bytes.to_vec(), title) })
                .await;
            if let Err(e) = printed {
                let _ = this.update_in(cx, |s, _, cx| {
                    if s.knowledge.pdf.generation == generation {
                        s.knowledge.pdf.error = Some(e.into());
                        cx.notify()
                    }
                });
            }
        })
        .detach()
    }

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
                    let origin=s.nav.current();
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
                        let name=title.clone();
                        let res=cx.background_executor().spawn(async move {
                            let clean=strip_wiki_brackets(&strip_obsidian_block_ids(&strip_duplicate_leading_heading(&body,&title)));
                            let job=serde_json::json!({"markdown":clean,"images":images,"style":style,"metadata":metadata});
                            library::render_document(job.to_string().into_bytes(),title)
                        }).await;
                        let _=this.update_in(cx,|s,w,cx|{
                            if s.account.epoch!=epoch{return}
                            match res{
                                Ok(pdf)=>s.open_print_preview(name,pdf,origin,w,cx),
                                Err(e)=>{s.desktop.warning=Some(e);cx.notify()}
                            }
                        });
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

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn pdfs_open_in_the_gpui_viewer_from_library_and_chat(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(850.)), |w, cx| {
            let ws = cx.new(|cx| Workspace::new(w, cx));
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                assert_ne!(s.route(), Some(Route::Library));
                s.open_pdf_reader("item-1".into(), true, "Paper.pdf".into(), w, cx);
                assert_eq!(s.route(), Some(Route::Library));
                assert!(s.standalone_pdf_open);
                assert_eq!(
                    s.knowledge.pdf.source_path,
                    "/api/v1/library/item-1/content"
                );
                assert_eq!(s.knowledge.pdf.title, "Paper.pdf");
                s.standalone_pdf_open = false;
                s.open_pdf_reader("asset-2".into(), false, "Notes.pdf".into(), w, cx);
                assert!(s.standalone_pdf_open);
                assert_eq!(
                    s.knowledge.pdf.source_path,
                    "/api/v1/knowledge/assets/asset-2"
                );
            })
        });
    }
    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn print_previews_open_locally_and_go_back_to_the_printed_page(cx: &mut gpui::TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(1100.), px(850.)), |w, cx| {
            let ws = cx.new(|cx| Workspace::new(w, cx));
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.open_pdf_reader("item-1".into(), true, "Paper.pdf".into(), w, cx)
            })
        });
        ui.run_until_parked();
        assert!(
            ui.debug_bounds("pdf-annotate-toggle").is_some(),
            "server PDFs can be highlighted"
        );
        let origin = ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.show_route(Route::Workflows, w, cx);
                let origin = s.nav.current();
                s.open_print_preview("Notes".into(), b"%PDF-1.3\n".to_vec(), origin, w, cx);
                origin
            })
        });
        ui.run_until_parked();
        ui.read(|cx| {
            let s = ws.read(cx);
            assert_eq!(s.route(), Some(Route::Library));
            assert!(s.standalone_pdf_open);
            let v = &s.knowledge.pdf;
            assert!(v.local, "a preview has no server copy");
            assert_eq!(v.origin, Some(origin));
            assert_eq!(v.title, "Notes");
            assert!(v.source_path.is_empty());
        });
        assert!(
            ui.debug_bounds("pdf-annotate-toggle").is_none(),
            "highlights need a server copy"
        );
        let back = ui
            .debug_bounds("hub-‹ Back")
            .expect("the preview has a way back");
        ui.simulate_click(back.center(), gpui::Modifiers::default());
        ui.run_until_parked();
        ui.read(|cx| {
            let s = ws.read(cx);
            assert!(!s.standalone_pdf_open);
            assert_eq!(s.nav.current(), origin);
            assert_eq!(s.route(), Some(Route::Workflows));
        });
    }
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
