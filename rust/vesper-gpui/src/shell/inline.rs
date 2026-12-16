//! Common provenance, loading and offline document boundary for desktop platforms.
use super::embed::inline;
use super::*;
use vesper_client_scenes::embeds::em_app_document;
pub(super) fn isolated(source: &str) -> String {
    use vesper_client_scenes::embeds::em_app_escape_attribute;
    let src = em_app_escape_attribute(em_app_document(source.to_owned()))
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<!doctype html><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:; frame-src about:; connect-src 'none'; form-action 'none'; base-uri 'none'">
<style>body{{margin:0}}iframe{{display:block;width:100%;height:100vh;border:0}}</style>
<iframe title="Interactive preview" sandbox="allow-scripts" referrerpolicy="no-referrer" srcdoc="{src}"></iframe>"#
    )
}

impl Workspace {
    pub(super) fn hide_preview(&self) -> bool {
        self.palette.is_some()
            || self.overlay_sidebar
            || self.model_picker.is_some()
            || self.usage.open
    }
}

/// Assistant file output uses the same isolated renderer as an app fence.
/// No Markdown URL, local file or authentication token enters WebKit.
#[derive(IntoElement)]
pub(super) struct Attachment {
    pub path: String,
    pub client: crate::live::Client,
    pub hidden: bool,
}
impl RenderOnce for Attachment {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let attempt = w.use_keyed_state("html-attempt", cx, |_, _| 0usize);
        let result = w.use_keyed_state(("html-load", *attempt.read(cx)), cx, |w, cx| {
            let rx = self.client.html_preview(self.path);
            cx.spawn_in(w, async move |this, cx| {
                let result = match rx.recv().await {
                    Ok(Ok(crate::live::media::Preview::Text(html))) => Ok(std::rc::Rc::new(html)),
                    Ok(Err(error)) => Err(error),
                    _ => Err("HTML preview unavailable"),
                };
                let _ = this.update_in(cx, |v, w, _| {
                    *v = Some(result);
                    w.refresh()
                });
            })
            .detach();
            None
        });
        match result.read(cx).clone() {
            None => div()
                .p_4()
                .text_color(rgb(MUTED))
                .rounded_xl()
                .bg(rgb(SURFACE))
                .child("Loading interactive preview…"),
            Some(Err(e)) => div().flex().items_center().gap_2().p_3().child(e).child(
                Button::new("retry-html")
                    .small()
                    .label("Retry")
                    .on_click(move |_, w, cx| {
                        attempt.update(cx, |n, _| *n += 1);
                        w.refresh()
                    }),
            ),
            Some(Ok(html)) => inline(&html, self.hidden, w, cx),
        }
    }
}

#[cfg(test)]
#[core::prelude::v1::test]
fn app_content_cannot_close_the_offline_document() {
    let html = isolated(r#""></iframe><script>window.parent.exposed=true</script>"#);
    assert_eq!(html.matches("</iframe>").count(), 1);
    assert!(!html.contains("<script>"));
    assert!(html.contains("connect-src 'none'"));
    assert!(html.contains("sandbox=\"allow-scripts\""));
}
