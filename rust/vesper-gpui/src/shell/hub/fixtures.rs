use super::*;

impl Workspace {
    pub(in crate::shell) fn route_fixture(
        &mut self,
        count: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) -> bool {
        let route = match std::env::var("VESPER_GPUI_PAGE").as_deref() {
            Ok("workflows") => Route::Workflows,
            Ok("prs") => Route::Reviews,
            Ok("war-room") => Route::War,
            Ok("settings") => Route::Settings,
            Ok("custom-app") => {
                self.app_fixture(w, cx);
                return true;
            }
            Ok("home") => Route::Home,
            Ok("mission") => Route::Mission,
            Ok("library") => Route::Library,
            Ok(page) if Destination::parse(page).is_some() => {
                Route::Page(Destination::parse(page).unwrap())
            }
            _ => return false,
        };
        if route == Route::Settings {
            let mut native:Value=serde_json::from_str(&vesper_client_shell::settings::native_settings::sh_set_native_settings_defaults_json()).unwrap();
            native["appearance"] =
                json!({"mode":std::env::var("VESPER_GPUI_MODE").unwrap_or_else(|_|"dark".into())});
            native["chat"] = json!({"suggest":true,"action":"send"});
            self.apply_preferences(native, w, cx);
        }
        self.show_route(route, w, cx);
        let count = if count == 0 && std::env::var_os("VESPER_GPUI_POPULATED").is_some() {
            30
        } else {
            count
        };
        let rows=(0..count).map(|i|json!({
            "kind":"approval","title":format!("Design review {}",i+1),
            "id":format!("approval:{i}"),"needs_you":true,"read":false,"resolved":false,
            "summary":"Review the requested changes before the next build.","href":"/chat/demo",
            "subtitle":"Desktop · Review requested","filename":"Screenshot.png","size_bytes":100000
        })).collect::<Vec<_>>();
        match route {
            r if r.tool() => {
                self.tool_fixture(r, count, cx);
                if r == Route::Settings && count > 0 {
                    self.settings_examples(w, cx);
                    if matches!(
                        std::env::var("VESPER_GPUI_PANE").as_deref(),
                        Ok("tasks" | "wisps")
                    ) {
                        self.wisp_editor_sample(w, cx)
                    }
                }
            }
            Route::Mission => {
                match std::env::var("VESPER_GPUI_REVIEW").as_deref() {
                    Ok("push") => {
                        self.hub.data.insert("Pushes",json!({"requests":[{
                        "id":"push-1","state":"pending","title":"Restore reader progress","repository":"vesper/desktop","persona":{"name":"Judy"},
                        "branch":"fix/reader-progress","base_branch":"main","head_sha":"aff34b90","commits":[{}],"files":[{},{}],"gate_report":{"status":"passed","require_override":false}
                    }]}));
                    }
                    Ok("knowledge") => {
                        self.hub.data.insert("Reviews",json!({"reviews":[{
                        "id":"review-1","page_id":"roadmap","page_title":"Release plan","page_path":"Roadmap/Release plan","state":"suggested",
                        "changes":[{"index":0,"state":"pending","before":"Collect benchmarks.","after":"Collect seven daily medians."},{"index":1,"state":"pending","before":"Share a draft.","after":"Share the draft with Design."}]
                    }]}));
                    }
                    _ => {
                        self.hub.data.insert("Inbox", json!({"items":rows}));
                    }
                }
                self.rebuild_mission(cx)
            }
            Route::Home => {
                if std::env::var_os("VESPER_GPUI_DAY").is_some() {
                    self.account.name = "Liam Murphy".into();
                }
                self.hub.data.insert(
                    "Home",
                    if std::env::var_os("VESPER_GPUI_DAY").is_some(){
                       json!({
                           "waiting_items":[{"title":"Run Linux trace","subtitle":"Judy · Vesper / desktop","kind":"approval","href":"/mission"},{"title":"Move design review","subtitle":"Maya · 10:30 – 11:30 AM","kind":"event","href":"/calendar"}],
                           "today_events":[{"title":"Design review","location":"Maya Chen · 30 min","start_at":"2026-12-15T18:30:00Z"},{"title":"Beta planning","location":"Engineering · 45 min","start_at":"2026-12-15T21:00:00Z"}],
                           "cards":[{"title":"Cold launch · macOS","source_label":"Performance · 7 days","metric_value":"1.20 s","metric_delta":"↓ 40%","sparkline":[2.0,1.88,1.6,1.75,1.43,1.33,1.20],"href":"/reports"}],
                           "recent_coding_chats":[{"title":"Release health","repo_label":"Judy · Vesper","chat_id":"demo"},{"title":"Design tokens","repo_label":"Iris · Vesper","chat_id":"demo2"}],
                           "active_runs":[{"chat_id":"demo","title":"Find harness web-search bug","persona_name":"Judy","state":"running","updated_at":"2026-12-15T17:00:00Z"},{"chat_id":"demo2","title":"Instant first persona response","persona_name":"Judy","branch":"perf/warm-chat","state":"running","updated_at":"2026-12-15T16:00:00Z"}],
                           "pending_pushes":[{"id":"p1","chat_id":"demo","chat_title":"Improving Vesper Chat UX","title":"Improving Vesper Chat UX","branch":"fix/visual-reply-previews","draft":false,"created_at":"2026-12-15T15:00:00Z"}]})
                    }else{json!({"waiting_items":rows,"counts":{"approvals":count}})},
                );
                if std::env::var_os("VESPER_GPUI_DAY").is_some() {
                    self.starters_fixture(self.nav.current());
                }
            }
            Route::Library => {
                let l = &mut self.hub.library;
                l.items = rows
                    .into_iter()
                    .enumerate()
                    .map(|(i, mut v)| {
                        v["id"] = json!(format!("item-{i}"));
                        v["kind"] = json!("image");
                        v
                    })
                    .collect();
                l.refilter(cx)
            }
            _ => unreachable!(),
        }
        if let Ok(sheet) = std::env::var("VESPER_GPUI_SHEET") {
            self.workflow_fixture(&sheet, w, cx);
        }
        true
    }
    pub(in crate::shell) fn bench_anchor(&self) -> ListOffset {
        let handle = match self.route() {
            Some(Route::Home) => self.hub.home.scroll.clone(),
            Some(Route::Mission) => return self.hub.mission.scroll.logical_scroll_top(),
            Some(Route::Library) => self.hub.library.scroll.0.borrow().base_handle.clone(),
            Some(Route::Reviews) => return self.diff_scroll(),
            _ => return self.pages[0].scroll.state.logical_scroll_top(),
        };
        ListOffset {
            item_ix: 0,
            offset_in_item: -handle.offset().y,
        }
    }
    pub(in crate::shell) fn hub_check(&self, w: &Window, cx: &mut Cx) {
        cx.spawn_in(w, async move |this, cx| {
            let mut step = 0;
            for _ in 0..500 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let done = this
                    .update_in(cx, |ws, w, cx| {
                        let h = &ws.hub;
                        let l = &h.library;
                        if h.busy || l.loading || !h.pending.is_empty() {
                            return false;
                        }
                        assert!(
                            h.failed.is_empty(),
                            "Unavailable data at step {step}: {:?}",
                            h.failed
                        );
                        match step {
                            0 => ws.show_route(Route::Home, w, cx),
                            1 => {
                                assert_eq!(h.data("Home")["lens"], "all");
                                let doc = &ws.pages[ws.nav.current()];
                                doc.editor
                                    .update(cx, |s, cx| s.set_value("Home test", w, cx));
                                ws.send_home(w, cx);
                            }
                            2 => {
                                let d = &ws.pages[ws.nav.current()];
                                if d.existing.is_none() || d.items.len() < 2 {
                                    return false;
                                }
                                ws.show_route(Route::Mission, w, cx);
                            }
                            3 => {
                                assert!(h.data("Inbox")["items"].is_array());
                                assert!(h.data("Chats")["chats"].is_array());
                                ws.show_route(Route::Library, w, cx);
                            }
                            4 => ws.upload_library("README.md".into(), w, cx),
                            5 => {
                                let it = l
                                    .items
                                    .iter()
                                    .find(|v| v["filename"] == "README.md")
                                    .expect("uploaded file");
                                ws.open_library_item(it.clone(), w, cx)
                            }
                            6 => {
                                if l.preview == "Loading preview…" {
                                    return false;
                                }
                                assert!(l.preview.contains("Vesper GPUI"), "missing text preview");
                                let id = field(l.detail.as_ref().unwrap(), "id");
                                ws.hub_write(
                                    Method::PATCH,
                                    format!("library/{id}"),
                                    Some(json!({"title":"GPUI test file"})),
                                    w,
                                    cx,
                                )
                            }
                            7 => {
                                let id = string(
                                    l.items
                                        .iter()
                                        .find(|v| v["title"] == "GPUI test file")
                                        .expect("renamed"),
                                    "id",
                                );
                                ws.hub_write(
                                    Method::POST,
                                    "library/bulk-delete".into(),
                                    Some(json!({"ids":[id]})),
                                    w,
                                    cx,
                                )
                            }
                            8 => {
                                assert!(!l.items.iter().any(|v| v["title"] == "GPUI test file"));
                                ws.library_choose("all", true, w, cx)
                            }
                            9 => {
                                assert!(h.notice.is_none());
                                ws.library_choose("moment", false, w, cx)
                            }
                            10 => {
                                assert!(h.notice.is_none());
                                ws.upload_library("target/hub-sample.png".into(), w, cx)
                            }
                            11 => {
                                let item = l
                                    .items
                                    .iter()
                                    .find(|it| it["filename"] == "hub-sample.png")
                                    .expect("new image");
                                let id = field(item, "id");
                                let Some(photo) = l.thumbnail(id) else {
                                    return false;
                                };
                                assert!(photo.is_ok());
                                ws.open_library_item(item.clone(), w, cx)
                            }
                            12 => {
                                let id = field(l.detail.as_ref().unwrap(), "id");
                                ws.hub_write(
                                    Method::PUT,
                                    format!("library/{id}/reference"),
                                    Some(json!({"role":"self"})),
                                    w,
                                    cx,
                                )
                            }
                            13 => {
                                assert!(l.items.iter().any(|v| v["reference"] == "self"));
                                ws.show_route(Route::Home, w, cx);
                                ws.hub.home.lens = "engineering";
                                ws.refresh_hub(w, cx);
                            }
                            14 => {
                                assert_eq!(h.data("Home")["lens"], "engineering");
                                ws.show_route(Route::Library, w, cx);
                                ws.hub.library.moment.author = Some(
                                    ws.personas
                                        .iter()
                                        .find(|p| p.name == "Nova")
                                        .expect("test persona")
                                        .id
                                        .clone(),
                                );
                                ws.library_choose("moment", false, w, cx);
                            }
                            15 => {
                                l.moment
                                    .title
                                    .update(cx, |s, cx| s.set_value("Test moment", w, cx));
                                ws.save_moment(w, cx);
                            }
                            16 => {
                                assert_eq!(h.notice.as_deref(), Some("Saved"));
                                assert!(!l.items.is_empty());
                                assert!(l.items.iter().any(|it| it["title"] == "Test moment"
                                    && it["persona_id"].as_str() == l.moment.author.as_deref()));
                                assert!(l.moment.title.read(cx).value().is_empty());
                                ws.hub.library.moment.author = None;
                                ws.library_choose("moment", false, w, cx);
                            }
                            17 => {
                                let it = l
                                    .items
                                    .iter()
                                    .find(|it| it["title"] == "Test moment")
                                    .expect("all personas includes the saved moment");
                                ws.hub_write(
                                    Method::DELETE,
                                    format!("memories/{}?scope=all", field(it, "id")),
                                    None,
                                    w,
                                    cx,
                                );
                            }
                            18 => {
                                assert_eq!(h.notice.as_deref(), Some("Saved"));
                                assert!(l.items.is_empty());
                                println!(
                                    "Connected Home, Mission Control and Library checks passed"
                                );
                                cx.quit();
                                return true;
                            }
                            _ => unreachable!(),
                        }
                        step += 1;
                        println!("Completed page check {step}");
                        false
                    })
                    .unwrap();
                if done {
                    return;
                }
            }
            panic!("Page check stalled at step {step}")
        })
        .detach()
    }
}
