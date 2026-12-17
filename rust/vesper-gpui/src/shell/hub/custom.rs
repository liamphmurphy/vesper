//! Each app gets a new nonpersistent web view. The sandboxed iframe
//! talks only to its parent. Only the native client can attach credentials.
use super::*;
#[cfg(target_os = "macos")]
mod native;
#[cfg(target_os = "macos")]
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::ProtocolObject,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSObject, NSObjectProtocol, NSRect, NSString};
#[cfg(target_os = "macos")]
use objc2_web_kit::{
    WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore,
};
use ring::rand::{SecureRandom, SystemRandom};
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
use vesper_client_shell::bridge::custom_app_bridge::{
    self as bridge, ShBrCustomAppBridgeMessage as Message,
};

#[cfg(target_os = "macos")]
struct Channel {
    tx: async_channel::Sender<String>,
}
#[cfg(target_os = "macos")]
define_class!(
    // SAFETY: Plain NSObject with main-thread lifetime and no custom deallocator.
    #[unsafe(super=NSObject)]
    #[thread_kind=MainThreadOnly]
    #[ivars=Channel]
    struct VesperAppChannel;
    unsafe impl NSObjectProtocol for VesperAppChannel {}
    unsafe impl WKScriptMessageHandler for VesperAppChannel {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        unsafe fn receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: WebKit supplies the borrowed message on the main thread. Only
            // copy the host's serialized envelope, never a subframe's direct call.
            if !unsafe { message.frameInfo().isMainFrame() } {
                return;
            }
            if let Ok(body) = unsafe { message.body() }.downcast::<NSString>()
                && body.len() <= 1024 * 1024
            {
                let _ = self.ivars().tx.try_send(body.to_string());
            }
        }
    }
);

pub(super) struct Runtime {
    #[cfg(target_os = "macos")]
    native: native::State,
    permissions: Value,
    #[cfg(target_os = "macos")]
    web: Retained<WKWebView>,
    #[cfg(target_os = "macos")]
    view: NativeView,
    #[cfg(target_os = "linux")]
    view: Entity<embed::Browser>,
    #[cfg(target_os = "linux")]
    outbound: async_channel::Sender<Value>,
    slug: String,
    seq: i64,
    token: String,
    nav: Vec<(String, String)>,
    active: Option<String>,
}
fn document(app: &Value, token: &str) -> Option<String> {
    let slug = string(app, "slug");
    let seq = n(app, "current_seq");
    let js = string(&app["current"], "bundle_js");
    if !valid(&slug)
        || bridge::sh_br_ca_validate_slug(slug.clone()).is_some()
        || js.is_empty()
        || seq < 1
    {
        return None;
    }
    let vars = bridge::sh_br_ca_theme_vars(true, HashMap::new());
    let src = bridge::sh_br_ca_build_src_doc(
        slug.clone(),
        seq,
        js,
        app["current"]["bundle_css"].as_str().map(Into::into),
        vars.clone(),
    );
    let html =
        bridge::sh_br_ca_build_host_html(slug, string(app, "name"), src, vars, Some(token.into()));
    // A string envelope avoids implicit conversions of app-provided JS objects.
    // Keep this change confined to the trusted parent before the srcdoc assignment.
    let (parent, rest) = html.split_once("frame.srcdoc = ")?;
    let (a, b) = parent.split_once("postMessage(wrapped)")?;
    Some(format!(
        "{a}postMessage(JSON.stringify(wrapped)){b}frame.srcdoc = {rest}"
    ))
}
fn invocation(msg: Message) -> Option<(String, Value)> {
    let val = |s: &str| serde_json::from_str::<Value>(s).ok();
    Some(match msg {
        Message::Sql {
            id,
            query,
            params_json,
        } => (
            id,
            json!({"kind":"sql","query":query,"params":val(&params_json)?}),
        ),
        Message::SqlBatch { id, statements } => {
            let items=statements.into_iter().map(|v|json!({"query":v.query,"params":v.params_json.as_deref().and_then(val).unwrap_or_else(||json!([]))})).collect::<Vec<_>>();
            (id, json!({"kind":"sql_batch","statements":items}))
        }
        Message::Api {
            id,
            method,
            path,
            body_json,
        } => (
            id,
            json!({"kind":"api","method":method,"path":path,"body":body_json.as_deref().and_then(val)}),
        ),
        Message::Mcp {
            id,
            connector,
            tool,
            arguments_json,
        } => (
            id,
            json!({"kind":"mcp","connector":connector,"tool":tool,"arguments":val(&arguments_json)?}),
        ),
        _ => return None,
    })
}
impl Runtime {
    fn start(
        app: &Value,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Option<(Self, async_channel::Receiver<String>)> {
        let mut random = [0; 32];
        SystemRandom::new().fill(&mut random).ok()?;
        let token = random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join("");
        let html = document(app, &token)?;
        let (tx, rx) = async_channel::bounded(64);
        #[cfg(target_os = "linux")]
        let view = cx.new(|cx| embed::Browser::new(html, Some(tx), w, cx));
        #[cfg(target_os = "macos")]
        let (web, view) = {
            let main = MainThreadMarker::new()?;

            let channel = VesperAppChannel::alloc(main).set_ivars(Channel { tx });
            // SAFETY: Construct a fresh main-thread WebKit view with a retained handler.
            // The channel holds no reference back to WebKit or GPUI.
            let (web, view) = unsafe {
                let handler: Retained<VesperAppChannel> = msg_send![super(channel), init];
                let config = WKWebViewConfiguration::new(main);
                config.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(main));
                config
                    .preferences()
                    .setJavaScriptCanOpenWindowsAutomatically(false);
                config.userContentController().addScriptMessageHandler_name(
                    ProtocolObject::from_ref(&*handler),
                    &NSString::from_str("vesperCustomApp"),
                );
                let web = WKWebView::initWithFrame_configuration(
                    WKWebView::alloc(main),
                    NSRect::default(),
                    &config,
                );
                let view = NativeView::new(NonNull::from(&*web).cast(), w, cx).ok()?;
                web.loadHTMLString_baseURL(&NSString::from_str(&html), None)?;
                (web, view)
            };
            (web, view)
        };
        let nav = array(&app["manifest"], "nav")
            .iter()
            .map(|v| (string(v, "id"), string(v, "label")))
            .collect();
        Some((
            Self {
                #[cfg(target_os = "macos")]
                web,
                #[cfg(target_os = "macos")]
                native: Default::default(),
                permissions: app["capabilities"].clone(),
                #[cfg(target_os = "linux")]
                outbound: view.read(cx).command.clone(),
                view,
                slug: string(app, "slug"),
                seq: n(app, "current_seq"),
                token,
                nav,
                active: None,
            },
            rx,
        ))
    }
    #[cfg(target_os = "macos")]
    fn signal(&self, data: Value) {
        // SAFETY: Serialize only JSON data into the trusted main frame.
        let js = format!("window.__vesperHost?.postToFrame({data})");
        unsafe {
            self.web
                .evaluateJavaScript_completionHandler(&NSString::from_str(&js), None)
        }
    }
    #[cfg(target_os = "linux")]
    fn signal(&self, data: Value) {
        let _ = self.outbound.try_send(json!(["signal", data]));
    }
    fn reply(&self, id: &str, result: Result<Value, &str>) {
        let msg = match result {
            Ok(v) => json!({"ok":true,"data":v,"id":id,"type":"vesper:response"}),
            Err(e) => json!({"ok":false,"error":e,"id":id,"type":"vesper:response"}),
        };
        self.signal(msg)
    }
}
impl Workspace {
    pub(in crate::shell) fn close_custom_app(&mut self) {
        self.hub.custom = None;
    }
    fn current_app(&self, token: &str) -> Option<&Runtime> {
        self.hub.custom.as_ref().filter(|rt| {
            rt.token == token
                && rt.permissions == self.hub.data("App")["capabilities"]
                && self.route() == Some(Route::Home)
                && self.hub.home.app.as_ref() == Some(&rt.slug)
                && self.hub.data("App")["current_seq"] == rt.seq
                && self.hub.data("App")["slug"] == rt.slug
        })
    }
    #[cfg(target_os = "linux")]
    pub(super) fn app_view(&self) -> Option<Entity<embed::Browser>> {
        let rt = self.hub.custom.as_ref()?;
        Some(self.current_app(&rt.token)?.view.clone())
    }
    pub(super) fn sync_app(&mut self, w: &mut Window, cx: &mut Cx) {
        // Home refreshes on workspace events. Do not discard an active form,
        // scroll position or pending bridge call for an unchanged bundle.
        if self.app_view().is_some() {
            return;
        }
        self.close_custom_app();
        if self.hub.data("App")["manifest"]["headless"] == true {
            return;
        }
        let Some((rt, rx)) = Runtime::start(self.hub.data("App"), w, cx) else {
            self.hub.notice = Some("Could not launch this app version.".into());
            return;
        };
        let token = rt.token.clone();
        self.hub.custom = Some(rt);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(raw) = rx.recv().await {
                if !this
                    .update_in(cx, |s, w, cx| {
                        let Some(rt) = s.current_app(&token) else {
                            return false;
                        };
                        let Some(msg) =
                            bridge::sh_br_ca_parse_bridge_message(raw.clone(), Some(token.clone()))
                        else {
                            return true;
                        };
                        match msg {
                            Message::SetNav { items, active_id } => {
                                let rt = s.hub.custom.as_mut().unwrap();
                                rt.nav = items.into_iter().map(|v| (v.id, v.label)).collect();
                                rt.active = active_id;
                                cx.notify()
                            }
                            Message::AppError { message } => {
                                s.hub.notice = Some(message.chars().take(320).collect());
                                cx.notify()
                            }
                            #[cfg(target_os = "macos")]
                            value
                                if !matches!(
                                    value,
                                    Message::Sql { .. }
                                        | Message::SqlBatch { .. }
                                        | Message::Api { .. }
                                        | Message::Mcp { .. }
                                ) =>
                            {
                                s.native_app(token.clone(), value, w, cx)
                            }
                            value => {
                                if let Some((id, data)) = invocation(value) {
                                    s.invoke_app(token.clone(), id, data, w, cx)
                                } else if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                                    rt.reply(
                                        field(&v, "id"),
                                        Err("This capability is unavailable in Vesper GPUI."),
                                    )
                                }
                            }
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }
    fn invoke_app(&self, token: String, id: String, body: Value, w: &mut Window, cx: &mut Cx) {
        let Some(rt) = self.current_app(&token) else {
            return;
        };
        let path = format!("/api/v1/custom-apps/{}/invoke", rt.slug);
        self.request(
            Method::POST,
            path,
            Some(body.clone()),
            w,
            cx,
            move |s, result, w, cx| {
                let Some(rt) = s.current_app(&token) else {
                    return;
                };
                match result {
                    Ok(v) if v["status"] == "ok" => rt.reply(&id, Ok(v["result"].clone())),
                    Ok(v) if v["status"] == "approval_required" && body["approved"] != true => {
                        let answer = w.prompt(
                            PromptLevel::Warning,
                            &format!("Allow {} to use {} once?", rt.slug, field(&v, "capability")),
                            Some(field(&v, "summary")),
                            &["Cancel", "Allow once"],
                            cx,
                        );
                        cx.spawn_in(w, async move |this, cx| {
                            let allow = matches!(answer.await, Ok(1));
                            let _ = this.update_in(cx, |s, w, cx| {
                                if let Some(rt) = s.current_app(&token) {
                                    if allow {
                                        let mut data = body;
                                        data["approved"] = json!(true);
                                        s.invoke_app(token, id, data, w, cx)
                                    } else {
                                        rt.reply(&id, Err("Permission declined"))
                                    }
                                }
                            });
                        })
                        .detach()
                    }
                    _ => rt.reply(&id, Err("The server declined this request.")),
                }
            },
        );
    }
    pub(super) fn app_navigation(&self, mut nav: Div, cx: &Cx) -> Div {
        let Some(rt) = self
            .hub
            .custom
            .as_ref()
            .and_then(|r| self.current_app(&r.token))
        else {
            return nav;
        };
        for (i, (id, name)) in rt.nav.iter().enumerate() {
            let key = id.clone();
            nav = nav.child(
                side_item(("app-nav", i), name.clone(), rt.active.as_ref() == Some(id)).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if let Some(rt) = &mut s.hub.custom {
                            rt.active = Some(key.clone());
                            rt.signal(json!({"type":"vesper:nav-select","id":key}));
                            cx.notify()
                        }
                    }),
                ),
            );
        }
        nav.when(!rt.nav.is_empty(), |nav| {
            nav.child(div().my_2().h(px(1.)).bg(rgb(style::LINE)))
        })
    }

    #[cfg(target_os = "macos")]
    pub(super) fn app_view(&self) -> Option<NativeView> {
        let rt = self.hub.custom.as_ref()?;
        Some(self.current_app(&rt.token)?.view.clone())
    }
}

#[cfg(all(feature = "snapshots", target_os = "macos"))]
impl Workspace {
    pub(in crate::shell) fn check_custom_app(&mut self, w: &mut Window, cx: &mut Cx) {
        self.show_route(Route::Home, w, cx);
        self.hub_open("/apps/test-editor", w, cx);
        self.hub.pending.remove("App");
        let detail = json!({
            "slug":"test-editor","name":"Editor","current_seq":7,
            "current":{"bundle_js":r#"
                window.parent.postMessage({channel:"vesper:custom-app",type:"set-nav",payload:{items:[{id:"edit",label:"Edit"}],activeId:"edit"}},"*");
            "#}
        });
        self.app_loaded(detail.clone(), w, cx);
        cx.spawn_in(w, async move |this, cx| {
            let mut step = 0;
            let mut token = String::new();
            let mut width = 0.;
            for _ in 0..50 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(120))
                    .await;
                let done = this.update_in(cx,|s,w,cx| {
                    let rt=s.hub.custom.as_ref().expect("automatic launch");
                    if rt.active.as_deref()!=Some("edit"){return false}
                    let bounds = rt.web.visibleRect().size;
                    match step {
                        0 => {
                            if bounds.height < 1. {return false}
                            assert_eq!(rt.nav.len(),1);
                            // SAFETY: Main-thread test of the running view.
                            assert!(!unsafe {rt.web.configuration().websiteDataStore().isPersistent()});
                            width = bounds.width;
                            println!("Home opened the Custom App at {width} × {}",bounds.height);
                            assert!(bounds.height>540. && width >= f64::from(s.pane_width)-47.);
                            token = rt.token.clone();
                            s.app_loaded(detail.clone(), w, cx);
                            assert!(s.current_app(&token).is_some());
                            s.toggle_app_inspector(cx);
                        }
                        1 => {
                            if bounds.width > width-250. {return false}
                            assert_eq!(rt.token,token);
                            s.toggle_app_inspector(cx);
                        }
                        2 => {
                            if bounds.width < width-1. {return false}
                            assert_eq!(rt.token,token);
                            let mut next=detail.clone();
                            next["current_seq"]=json!(8);
                            s.app_loaded(next,w,cx);
                            assert!(s.current_app(&token).is_none());
                        }
                        _ => {
                            let latest=rt.token.clone();
                            s.show_route(Route::Home,w,cx);
                            assert!(s.current_app(&latest).is_none() && s.hub.custom.is_none());
                            println!("Inspector resize preserved the app. Version change and Home invalidated the bridge.");
                            cx.quit();
                            return true;
                        }
                    }
                    step += 1;
                    false
                }).unwrap();
                if done {return}
            }
            panic!("Custom App sandbox did not deliver its navigation event");
        })
        .detach();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_trusted_typed_requests_can_reach_the_application() {
        let msg = json!({"type":"sql","id":"1","channel":"vesper:custom-app","bridgeToken":"abc","payload":{"query":"SELECT 1","approved":true,"always_allow":true}});
        let parse = |token: &str| {
            bridge::sh_br_ca_parse_bridge_message(msg.to_string(), Some(token.into()))
        };
        assert!(parse("other").is_none());
        let (id, v) = invocation(parse("abc").unwrap()).unwrap();
        assert_eq!(id, "1");
        assert_eq!(v, json!({"kind":"sql","query":"SELECT 1","params":[]}));
        assert!(invocation(Message::OsClipboardRead { id: "1".into() }).is_none());
    }
}
