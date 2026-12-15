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
        self.open_pdf_reader(id, from_library, name, w, cx);
    }

    pub(in crate::shell) fn open_pdf_reader(
        &self,
        id: String,
        from_library: bool,
        name: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(client) = &self.client else { return };
        let origin = self.nav.current();
        let editor = self.knowledge.editor.entity_id();
        let rx = if from_library {
            client.library_bytes(id)
        } else {
            client.asset_bytes(id)
        };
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
                Ok(Ok(bytes)) if bytes.starts_with(b"%PDF-") => {
                    cx.background_executor()
                        .spawn(async move { library::open_reader(bytes, name) })
                        .await
                }
                _ => Err("Could not open this PDF."),
            };
            if let Err(e) = result {
                let _ = this.update_in(cx, |s, _, cx| {
                    if s.account.epoch == epoch {
                        if origin == NOTE {
                            s.desktop.warning = Some(e);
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
        self.print_source(title, body, w, cx)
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
                    s.print_source(string(&data, "title"), string(&data, "body_md"), w, cx)
                } else {
                    s.desktop.warning = Some("Could not load the document for printing.");
                    cx.notify()
                }
            },
        )
    }
    fn print_source(&mut self, title: String, body: String, w: &mut Window, cx: &mut Cx) {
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
            let clean = strip_wiki_brackets(&strip_obsidian_block_ids(
                &strip_duplicate_leading_heading(&body, &title),
            ));
            cx.spawn_in(w, async move |this, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move { library::reader_process(clean.into_bytes(), title, true) })
                    .await;
                if let Err(e) = res {
                    let _ = this.update_in(cx, |s, _, cx| {
                        s.desktop.warning = Some(e);
                        cx.notify()
                    });
                }
            })
            .detach()
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (title, w);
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
