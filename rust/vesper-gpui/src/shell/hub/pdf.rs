//! Only resolve server asset IDs. A PDF link cannot specify where to send the session.
use super::*;
fn source(href: &str) -> Option<(String, bool, String)> {
    let query = href.split_once('?')?.1.split('#').next()?;
    let fields = url::form_urlencoded::parse(query.as_bytes()).collect::<HashMap<_, _>>();
    let src = fields.get("src")?;
    let (id, library) = if let Some(id) = src
        .strip_prefix("/api/v1/library/")
        .and_then(|s| s.strip_suffix("/content"))
    {
        (id, true)
    } else {
        (src.strip_prefix("/api/v1/knowledge/assets/")?, false)
    };
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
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
        let Some(client) = &self.client else { return };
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
                    s.account.epoch == epoch && s.route() == Some(Route::Library)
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
                        s.hub.notice = Some(e.into());
                        cx.notify()
                    }
                });
            }
        })
        .detach()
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
