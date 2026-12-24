//! Bundled example and isolated, offline assistant app fences.
use super::inline::isolated;
use super::*;
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_foundation::{NSRect, NSString};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration, WKWebsiteDataStore};
use std::ptr::NonNull;
use vesper_client_scenes::embeds::em_app_document;

pub(super) struct Embed {
    pub view: NativeView,
    #[cfg(feature = "snapshots")]
    web: Retained<WKWebView>,
}

impl Embed {
    fn new(window: &mut Window, cx: &mut App) -> Option<Self> {
        Self::build(
            window,
            cx,
            em_app_document(include_str!("app.html").to_owned()),
            false,
        )
    }

    fn build(window: &mut Window, cx: &mut App, doc: String, offline: bool) -> Option<Self> {
        let main = MainThreadMarker::new()?;
        let html = NSString::from_str(&doc);
        // SAFETY: All WebKit objects are created on the main thread. This is a
        // fresh, unattached NSView. NativeView retains it and owns its layout.
        unsafe {
            let config = WKWebViewConfiguration::new(main);
            config.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(main));
            config
                .preferences()
                .setJavaScriptCanOpenWindowsAutomatically(false);
            let web: Retained<WKWebView> = WKWebView::initWithFrame_configuration(
                WKWebView::alloc(main),
                NSRect::default(),
                &config,
            );
            let view = NativeView::new(NonNull::from(&*web).cast(), window, cx).ok()?;
            if offline {
                view.reserve_action::<viewer::ExitCardFullscreen>();
                // Never load any assistant bytes before installing the network block.
                use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore};
                let store = WKContentRuleListStore::defaultStore(main)?;
                let target = web.clone();
                let ready = block2::RcBlock::new(
                    move |rules: *mut WKContentRuleList, _: *mut objc2_foundation::NSError| {
                        // WebKit supplies a borrowed list on the main thread.
                        if let Some(list) = rules.as_ref() {
                            target
                                .configuration()
                                .userContentController()
                                .addContentRuleList(list);
                            target.loadHTMLString_baseURL(&html, None);
                        } else {
                            target.loadHTMLString_baseURL(
                                &NSString::from_str("Cannot isolate preview. Reload to try again."),
                                None,
                            );
                        }
                    },
                );
                store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                    Some(&NSString::from_str("vesper-chat-offline-v1")),
                    Some(&NSString::from_str(r#"[{"action":{"type":"block"},"trigger":{"url-filter":".*"}},{"action":{"type":"ignore-previous-rules"},"trigger":{"url-filter":"^about:"}},{"action":{"type":"ignore-previous-rules"},"trigger":{"url-filter":"^data:"}},{"action":{"type":"ignore-previous-rules"},"trigger":{"url-filter":"^blob:"}}]"#)),
                    Some(&ready));
            } else {
                web.loadHTMLString_baseURL(&html, None)?;
            }
            Some(Self {
                view,
                #[cfg(feature = "snapshots")]
                web,
            })
        }
    }
}

impl Workspace {
    fn toggle_embed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.embed.take().is_none() {
            self.embed = Embed::new(w, cx);
            self.pages[0].scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    pub(super) fn app_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        Button::new("inline")
            .small()
            .ghost()
            .label(if self.embed.is_some() {
                "Close app"
            } else {
                "Review planner"
            })
            .on_click(cx.listener(|this, _, w, cx| this.toggle_embed(w, cx)))
    }
}

#[cfg(feature = "snapshots")]
impl Embed {
    fn focused(&self) -> bool {
        self.web
            .window()
            .and_then(|w| w.firstResponder())
            .and_then(|r| r.downcast::<objc2_app_kit::NSView>().ok())
            .is_some_and(|r| r.isDescendantOf(&self.web))
    }

    fn probe(&self, done: std::rc::Rc<std::cell::Cell<bool>>) {
        use block2::RcBlock;
        use objc2_app_kit::NSImage;
        use objc2_foundation::NSError;
        // SAFETY: WebKit invokes this block on the main thread with a borrowed
        // NSImage for the duration of the call. Copy the data before returning.
        unsafe {
            let snapshot = RcBlock::new(move |image: *mut NSImage, _: *mut NSError| {
                if let Some(data) = image.as_ref().and_then(NSImage::TIFFRepresentation) {
                    done.set(std::fs::write("target/planner.tiff", data.to_vec()).is_ok());
                }
            });
            self.web
                .takeSnapshotWithConfiguration_completionHandler(None, &snapshot);
            assert!(!self.web.configuration().websiteDataStore().isPersistent());
            // A data URL would succeed without connect-src. No network is contacted.
            let probe = NSString::from_str(
                r#"
                changes.value=7; changes.dispatchEvent(new Event('input',{bubbles:true}));
                if(total.textContent.includes('56 min') && !window.webkit?.messageHandlers){
                    fetch('data:text/plain,probe').then(()=>document.title='allowed',
                                                        ()=>document.title='blocked');
                }
            "#,
            );
            self.web.evaluateJavaScript_completionHandler(&probe, None);
        }
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(crate) fn web_check(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        use std::{cell::Cell, rc::Rc, time::Duration};
        self.pages[0].page.post(&"Scroll test\n\n".repeat(20));
        self.toggle_embed(w, cx);
        cx.spawn_in(w, async move |this, cx| {
            let done = Rc::new(Cell::new(false));
            let mut step = 0;
            for _ in 0..80 {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let finished = this
                    .update_in(cx, |view, w, cx| {
                        let app = view.embed.as_ref().unwrap();
                        let scroll = &view.pages[0].scroll;
                        let height = app.web.visibleRect().size.height;
                        match step {
                            0 => {
                                // SAFETY: GPUI executes this on the WebKit main thread.
                                if unsafe { app.web.isLoading() } || height < 270. {
                                    return false;
                                }
                                app.probe(done.clone());
                                w.focus(&app.view.focus_handle(cx), cx);
                            }
                            1 => {
                                // SAFETY: web is retained by the visible embed on this thread.
                                let title = unsafe { app.web.title() }.map(|s| s.to_string());
                                if !done.get() || title.as_deref() != Some("blocked") {
                                    return false;
                                }
                                println!(
                                    "App responded, storage ephemeral, fetch blocked, web focus {}",
                                    app.focused()
                                );
                                assert!(app.focused());
                                view.pages[0].editor.update(cx, |s, cx| s.focus(w, cx));
                                scroll.state.scroll_by(px(-160.));
                                cx.notify();
                            }
                            2 => {
                                println!(
                                    "Scrolled planner visible height {height}, web focus {}",
                                    app.focused()
                                );
                                assert!(!app.focused());
                                assert!(height > 0. && height < 270.);
                                view.navigate(NOTE, w, cx);
                            }
                            3 => {
                                assert!(app.web.isHiddenOrHasHiddenAncestor());
                                view.navigate(0, w, cx);
                                view.pages[0].scroll.scroll_to_bottom();
                            }
                            4 => {
                                assert!(!app.web.isHiddenOrHasHiddenAncestor() && height >= 270.);
                                println!("Tab switch hid and restored the native view");
                                let probe=r#"<script>
                                    try {parent.document.title="leak"} catch {
                                      if (!window.webkit?.messageHandlers)
                                        fetch("data:text/plain,probe").catch(()=>parent.postMessage("blocked","*"))
                                    }
                                </script>"#;
                                let doc=isolated(probe).replace("<iframe",r#"<script>onmessage=e=>document.title=e.data</script><iframe"#);
                                view.embed=Embed::build(w,cx,doc,true);
                            }
                            _=>{
                                // SAFETY: retained web view, accessed on the main thread.
                                if !unsafe{app.web.title()}.is_some_and(|v|v.to_string()=="blocked"){return false}
                                println!("Assistant app script worked in an opaque frame without network or bridge");
                                view.check_custom_app(w, cx);
                                return true;
                            }
                        }
                        step += 1;
                        cx.notify();
                        false
                    })
                    .unwrap();
                if finished {
                    return;
                }
            }
            panic!("WebKit check timed out at step {step}");
        })
        .detach();
    }
}

pub(super) fn inline(source: &str, hidden: bool, w: &mut Window, cx: &mut App) -> Div {
    let state = w.use_state(cx, |w, cx| {
        let html = isolated(source);
        #[cfg(feature="snapshots")]
        let html = if matches!(std::env::args().nth(3).as_deref(),Some("--saved-preview"|"--reopen-preview")) {
            cx.set_global(PreviewProbe(cx.weak_entity()));
            html.replace("<iframe",r#"<script>onmessage=e=>{if(e.data==='fixture-ready')document.title=e.data}</script><iframe"#)
        } else { html };
        InlinePreview {
            app: Embed::build(w, cx, html.clone(), true),
            collapsed: false,
            source: false,
            html,
        }
    });
    let view = viewer::Viewer::new(w, cx);
    let preview = state.read(cx);
    let on_action = state.clone();
    let header = viewer::interactive_header(
        &view,
        preview.source,
        preview.collapsed,
        move |action, w, cx| {
            on_action.update(cx, |s, cx| {
                match action {
                    "reload" => {
                        s.app = Embed::build(w, cx, s.html.clone(), true);
                        s.source = false;
                        s.collapsed = false;
                    }
                    "collapse" => s.collapsed = !s.collapsed,
                    _ => {
                        s.source = !s.collapsed && !s.source;
                        s.collapsed = false
                    }
                }
                cx.notify()
            });
            w.refresh()
        },
    );
    let mut panel = div()
        .flex()
        .flex_col()
        .w_full()
        .rounded(px(13.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
        .child(header);
    if !preview.collapsed {
        let height = if view.full {
            (view.size.height - px(62.)).max(px(120.))
        } else {
            px(420.)
        };
        if preview.source {
            panel = panel.child(
                div()
                    .id("preview-source")
                    .max_h(height)
                    .overflow_y_scroll()
                    .p_3()
                    .child(rich::source_code("interactive-source", source, "html")),
            );
        } else if let Some(app) = &preview.app {
            // Even a fullscreen card must not paint over a window prompt.
            let visible =
                !hidden && !w.has_active_prompt() && (view.full || !viewer::covered(w, cx));
            panel = panel.child(
                div()
                    .w_full()
                    .when(view.full, |d| d.flex_1().min_h(px(120.)))
                    .when(!view.full, |d| d.h(height))
                    .when(visible, |d| d.child(app.view.clone())),
            );
        } else {
            panel = panel.child("Preview unavailable. Use More to reload or open Source.")
        }
    }
    view.wrap(panel.when(view.full, |p| p.h(view.size.height)), cx)
}

struct InlinePreview {
    html: String,
    app: Option<Embed>,
    collapsed: bool,
    source: bool,
}

#[cfg(feature = "snapshots")]
struct PreviewProbe(WeakEntity<InlinePreview>);
#[cfg(feature = "snapshots")]
impl Global for PreviewProbe {}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(super) fn preview_check(&self, reopen: bool, w: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(w, async move |this, cx| {
            let mut sent = reopen;
            for _ in 0..300 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let done = this
                    .update_in(cx, |view, w, cx| {
                        let i = if reopen { 3 } else { 0 };
                        if view.pages.len() <= i {
                            return false;
                        }
                        if view.nav.current() != i {
                            view.navigate(i, w, cx);
                            return false;
                        }
                        let d = &view.pages[i];
                        let Some(session) = d.session.as_ref() else {
                            return false;
                        };
                        assert_eq!(session.error, None);
                        if !session.ready() {
                            return false;
                        }
                        if !sent {
                            d.editor.update(cx, |s, cx| {
                                s.set_value("GPUI saved preview fixture", w, cx)
                            });
                            view.send(w, cx);
                            sent = true;
                            return false;
                        }
                        let Some(reply) = d.page.messages.get(1) else {
                            return false;
                        };
                        assert!(
                            reply.body.starts_with("```app\nlibrary:"),
                            "Expected saved app reference"
                        );
                        let Some(state) =
                            cx.try_global::<PreviewProbe>().and_then(|p| p.0.upgrade())
                        else {
                            return false;
                        };
                        let Some(app) = &state.read(cx).app else {
                            return false;
                        };
                        // SAFETY: WebKit is retained by the attached view on the main thread.
                        if !unsafe { app.web.title() }
                            .is_some_and(|s| s.to_string() == "fixture-ready")
                            || app.web.isHiddenOrHasHiddenAncestor()
                            || app.web.visibleRect().size.height < 40.
                        {
                            return false;
                        }
                        println!("Saved app loaded in Chat and ran its script (reopened={reopen})");
                        cx.quit();
                        true
                    })
                    .unwrap();
                if done {
                    return;
                }
            }
            panic!("No visible saved app (reopened={reopen})");
        })
        .detach();
    }
}

/// A dedicated nonpersistent player with no application bridge. Independent
/// of the offline application renderer and its network block.
pub(super) struct Video {
    pub view: NativeView,
    web: Retained<WKWebView>,
}
impl Video {
    pub(super) fn new(document: &str, w: &mut Window, cx: &mut App) -> Option<Self> {
        let main = MainThreadMarker::new()?;
        let origin =
            objc2_foundation::NSURL::URLWithString(&NSString::from_str("https://com.vesper.mac/"))?;
        // SAFETY: The view is created and retained on the main thread. Only
        // the built-in player template with a validated ID reaches this call.
        unsafe {
            let config = WKWebViewConfiguration::new(main);
            config.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(main));
            config
                .preferences()
                .setJavaScriptCanOpenWindowsAutomatically(false);
            let web = WKWebView::initWithFrame_configuration(
                WKWebView::alloc(main),
                NSRect::default(),
                &config,
            );
            let view = NativeView::new(NonNull::from(&*web).cast(), w, cx).ok()?;
            web.loadHTMLString_baseURL(&NSString::from_str(document), Some(&origin))?;
            Some(Self { view, web })
        }
    }
    pub(super) fn time(&self) -> Option<i64> {
        // SAFETY: All reads occur in GPUI event handlers on the main thread.
        unsafe { self.web.title() }?.to_string().parse().ok()
    }
}
