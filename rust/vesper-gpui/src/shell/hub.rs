//! Connected destinations share the window's navigation, account and transport.
//! Keep document indices dynamic so older saved tabs still identify the same chats.
use super::*;
use crate::shell::style as hig;
use gpui_component::Icon;
use gpui_kit_assets::IconName as Glyph;
use serde_json::json;
use std::collections::HashMap;
use vesper_transport::Method;
mod apps;
mod custom;
#[cfg(feature = "snapshots")]
mod fixtures;
mod home;
mod library;
#[cfg(target_os = "macos")]
pub(super) use library::reader_mode;
mod mission;
mod pdf;
pub(in crate::shell) mod tools;
mod wisps;
pub(super) use tools::Sheet;
use tools::Tools;
pub(in crate::shell) use tools::model_picker;
pub(super) use tools::pages::Destination;

type Cx<'a> = Context<'a, Workspace>;
const BLUE: u32 = hig::BLUE;
const GREEN: u32 = hig::GREEN;
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum Route {
    Home,
    Mission,
    Library,
    Workflows,
    Reviews,
    War,
    Settings,
    Page(Destination),
}
impl Route {
    pub(super) fn workspace_tool(self) -> bool {
        use Destination::*;
        matches!(
            self,
            Self::Reviews
                | Self::Settings
                | Self::War
                | Self::Page(Scheduled | Recorder | Reports | Evals | Http | Clusters | Desktops)
        )
    }
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Mission => "Mission Control",
            Self::Library => "Library",
            Self::Workflows => "Workflows",
            Self::Reviews => "PR Workbench",
            Self::War => "War Room",
            Self::Settings => "Settings",
            Self::Page(p) => p.name(),
        }
    }
    pub(super) fn icon(self) -> Glyph {
        match self {
            Self::Home => Glyph::House,
            Self::Mission => Glyph::Inbox,
            Self::Library => Glyph::Images,
            Self::Workflows => Glyph::Workflow,
            Self::Reviews => Glyph::GitPullRequest,
            Self::War => Glyph::Users,
            Self::Settings => Glyph::Settings,
            Self::Page(p) => p.icon(),
        }
    }
}
#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Appearance {
    pub font: u8,
    #[serde(skip)]
    pub reading_scale: f32,
    pub avatar: u8,
    pub contrast: bool,
    pub wide: bool,
    pub hide_badge: bool,
    pub still: bool,
}
impl Appearance {
    pub(super) fn column(self) -> f32 {
        if self.wide { 980. } else { 790. }
    }
    pub(super) fn diameter(self) -> f32 {
        match self.avatar {
            1 => 24.,
            2 => 48.,
            _ => 32.,
        }
    }
    pub(super) fn content_scale(self) -> f32 {
        if self.reading_scale > 0. {
            self.reading_scale
        } else {
            1.
        }
    }
}
pub(super) struct Hub {
    pub(super) appearance: Appearance,
    pub(super) source_images: HashMap<(u64, String, String), std::sync::Arc<gpui::Image>>,
    pub(super) link_receipts: HashMap<String, String>,
    pub(super) saved_links: HashMap<String, Option<String>>,
    pub(super) quiz_receipts: HashMap<(String, u64), String>,
    pub(in crate::shell) tools: Tools,
    home: home::Home,
    custom: Option<custom::Runtime>,
    mission: mission::Mission,
    wisps: wisps::Wisps,
    library: library::Library,
    data: HashMap<&'static str, Value>,
    pending: HashMap<&'static str, u64>,
    failed: Vec<&'static str>,
    serial: u64,
    link_epoch: u64,
    dirty: bool,
    notice: Option<String>,
    busy: bool,
    confirmation: Option<Confirm>,
}
#[derive(Clone)]
struct Confirm {
    collection: Option<Value>,
    reviewed: Option<(
        vesper_client_shell::workspace::mission_control::ShWsMissionQueueRow,
        Value,
    )>,
    title: String,
    method: Method,
    path: String,
    body: Option<Value>,
}
impl Hub {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            appearance: Appearance::default(),
            source_images: HashMap::new(),
            link_receipts: HashMap::new(),
            saved_links: HashMap::new(),
            quiz_receipts: HashMap::new(),
            tools: Tools::new(w, cx),
            home: home::Home::new(),
            custom: None,
            mission: mission::Mission::new(w, cx),
            wisps: wisps::Wisps::new(cx),
            library: library::Library::new(w, cx),
            data: HashMap::new(),
            pending: HashMap::new(),
            failed: vec![],
            serial: 0,
            link_epoch: 0,
            dirty: false,
            notice: None,
            busy: false,
            confirmation: None,
        }
    }
    pub(super) fn reading_positions(&self) -> std::collections::BTreeMap<String, i32> {
        self.library
            .positions
            .iter()
            .filter_map(|(id, handle)| {
                let y = f32::from(handle.offset().y).round() as i32;
                (y < 0).then(|| (id.clone(), y))
            })
            .collect()
    }
    pub(super) fn restore_reading_positions(
        &mut self,
        positions: std::collections::BTreeMap<String, i32>,
    ) {
        self.library.positions.clear();
        for (id, y) in positions {
            if valid(&id) && y < 0 {
                self.library
                    .positions
                    .entry(id)
                    .or_default()
                    .set_offset(point(px(0.), px(y as f32)))
            }
        }
    }
    pub(super) fn preferences(&self) -> (String, bool, String) {
        (
            self.home.lens.into(),
            self.library.projects,
            self.library.kind.into(),
        )
    }
    pub(super) fn restore_preferences(&mut self, (lens, projects, kind): (String, bool, String)) {
        self.home.lens = ["all", "personal", "engineering"]
            .into_iter()
            .find(|l| *l == lens)
            .unwrap_or("all");
        let choices = if projects {
            &library::PROJECTS[..]
        } else {
            &library::KINDS[..]
        };
        self.library.projects = projects;
        self.library.kind = choices
            .iter()
            .find(|(k, _)| *k == kind)
            .unwrap_or(&choices[0])
            .0;
    }
    #[cfg(feature = "snapshots")]
    pub(super) fn home_ready(&self) -> bool {
        self.data("Home")["lens"].is_string()
    }
    pub(in crate::shell) fn data(&self, key: &str) -> &Value {
        self.data.get(key).unwrap_or(&Value::Null)
    }
    pub(in crate::shell) fn set_models_catalog(&mut self, models: Value, show_notice: bool) {
        self.data.insert("Models", models);
        self.failed.retain(|k| *k != "Models");
        if show_notice {
            self.notice = Some("Models refreshed.".into());
        }
    }
    fn rows(&self, key: &str, list: &str) -> &[Value] {
        array(self.data(key), list)
    }
}
fn array<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map(Vec::as_slice).unwrap_or_default()
}
fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn string(v: &Value, k: &str) -> String {
    field(v, k).to_owned()
}
fn n(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap_or_default()
}
pub(super) fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 180
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn stack() -> Div {
    div().flex().flex_col().min_w_0().min_h_0()
}
fn row() -> Div {
    div().flex().items_center().gap_2().min_w_0()
}
fn row_focus(style: StyleRefinement) -> StyleRefinement {
    // Paint outside the selection border without moving adjacent rows.
    let layer = |spread, color| BoxShadow {
        color: rgb(color).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(spread),
        inset: false,
    };
    style.shadow(vec![layer(4., BLUE), layer(2., BG)])
}

fn muted(s: impl Into<SharedString>) -> Div {
    div().text_color(rgb(MUTED)).text_xs().child(s.into())
}
fn label(s: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(s.into())
}
fn sidebar_group(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(hig::SOFT))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .child(text.into())
        .px_2()
        .mt_4()
        .mb_1()
}
pub(super) fn decision(body: Div, cancel: Button, confirm: Button) -> Div {
    decision_with(body, [cancel, confirm])
}
/// The question and its consequences, as every confirmation states them.
pub(super) fn decision_copy(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
) -> Div {
    let detail = detail.into();
    stack()
        .gap_2()
        .child(label(title).font_weight(FontWeight::SEMIBOLD).text_base())
        .when(!detail.is_empty(), |v| v.child(muted(detail)))
}
/// A confirmation whose only answer may be acknowledging it.
pub(super) fn decision_with(body: Div, buttons: impl IntoIterator<Item = Button>) -> Div {
    stack()
        .absolute()
        .inset_0()
        .size_full()
        .occlude()
        .bg(rgb(hig::SUNKEN).opacity(0.62))
        .text_color(rgb(TEXT))
        .text_size(rems(0.875))
        .p_4()
        .items_center()
        .justify_center()
        .child(
            card()
                .tab_group()
                .debug_selector(|| "confirmation-card".into())
                .w_full()
                .max_w(px(432.))
                .max_h(relative(1.))
                .shadow_xl()
                .p_5()
                .gap_4()
                .child(
                    stack()
                        .id("decision-copy")
                        .overflow_y_scroll()
                        .min_h_0()
                        .child(body.flex_none()),
                )
                .child(
                    row()
                        .flex_none()
                        .flex_wrap()
                        .justify_end()
                        .children(buttons),
                ),
        )
}

fn card() -> Div {
    stack()
        .gap_2()
        .p_4()
        .rounded(px(13.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
}
pub(super) fn side_item(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    selected: bool,
) -> Button {
    side_row(id, title.into(), selected, None)
}
/// A sidebar row whose leading mark isn't an icon, such as a space's color.
pub(super) fn side_item_led(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    selected: bool,
    lead: impl IntoElement,
) -> Button {
    side_row(id, title.into(), selected, Some(lead.into_any_element()))
}
fn side_row(
    id: impl Into<ElementId>,
    text: SharedString,
    selected: bool,
    lead: Option<AnyElement>,
) -> Button {
    // Labels use the main text color so they read at a glance; icons and
    // group headings stay quieter. Selection adds an accent bar and weight,
    // not only color.
    Button::new(id)
        .ghost()
        .small()
        .relative()
        .w_full()
        .h_auto()
        .min_h(rems(2.))
        .px(px(6.))
        .py(px(4.))
        .rounded(px(7.))
        .gap(px(6.))
        .text_color(rgb(TEXT))
        .text_size(rems(13. / 16.))
        .justify_start()
        .when(selected, |b| {
            b.bg(rgb(hig::SELECTED))
                .text_color(rgb(BLUE))
                .font_weight(FontWeight::SEMIBOLD)
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(8.))
                        .bottom(px(8.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(rgb(BLUE)),
                )
        })
        .tooltip(text.clone())
        .accessibility_label(text.clone())
        .children(lead)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .text_size(rems(13. / 16.))
                .child(text),
        )
}
fn button(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Button {
    let title = title.into();
    let button = Button::new(id).small().ghost().label(title.clone());
    #[cfg(all(test, feature = "snapshots"))]
    let button = button.debug_selector(move || format!("hub-{title}"));
    button
}
fn input(hint: &'static str, w: &mut Window, cx: &mut Cx) -> Entity<InputState> {
    cx.new(|cx| InputState::new(w, cx).placeholder(hint))
}

impl Workspace {
    pub(super) fn route(&self) -> Option<Route> {
        self.pages[self.nav.current()].route
    }
    pub(super) fn route_index(&mut self, r: Route, w: &mut Window, cx: &mut Cx) -> usize {
        if let Some(i) = self.pages.iter().position(|p| p.route == Some(r)) {
            return i;
        }
        if r == Route::Page(Destination::Desktops) {
            self.init_desktop_search(w, cx);
        }
        if r == Route::Page(Destination::Clusters) {
            self.init_cluster_search(w, cx);
        }
        let mut doc = Document::new(Page::chat(r.name()), false, w, cx);
        doc.route = Some(r);
        if r == Route::Home {
            doc.editor = cx.new(|cx| {
                TextareaState::new(w, cx)
                    .rows(1)
                    .placeholder("Ask Vesper anything, or start a task…")
            });
            cx.observe(&doc.editor, |_, _, cx| cx.notify()).detach();
        }
        self.pages.push(doc);
        self.pages.len() - 1
    }
    pub(super) fn show_route(&mut self, r: Route, w: &mut Window, cx: &mut Cx) {
        self.searching = false;
        self.standalone_pdf_open = false;
        if r == Route::Home {
            self.reset_app();
            self.hub.home.calendar = false;
        }
        let i = self.route_index(r, w, cx);
        self.navigate(i, w, cx)
    }
    pub(super) fn enter_route(&mut self, r: Route, w: &mut Window, cx: &mut Cx) {
        self.area = if r == Route::Library {
            sidebar::Area::Library
        } else {
            sidebar::Area::Home
        };
        self.hub.pending.remove("Document version");
        self.close_cluster_dialog();
        self.hub.tools.enter(r);
        self.resume_tool_draft(r);
        self.hub.confirmation = None;
        self.hub.notice = None;
        if r == Route::Mission {
            self.rebuild_mission(cx)
        }
        if r == Route::Home {
            self.refresh_starters(self.nav.current(), w, cx);
        }
        w.focus(&self.focus, cx);
        self.refresh_hub(w, cx);
        cx.notify()
    }
    pub(super) fn hub_changed(&mut self, w: &mut Window, cx: &mut Cx) {
        if !self.hub.pending.is_empty() {
            self.hub.dirty = true;
            return;
        }
        if self.route() == Some(Route::Library) {
            self.fetch_hub("Inbox", "inbox".into(), w, cx);
        } else {
            self.refresh_hub(w, cx)
        }
    }
    pub(super) fn refresh_hub(&mut self, w: &mut Window, cx: &mut Cx) {
        if self.route() == Some(Route::Page(Destination::Desktops)) && host::managed() {
            self.machine_command("vm-list", cx);
        }
        if self.client.is_none() {
            return;
        }
        if self.route() == Some(Route::Mission) && self.hub.wisps.feed {
            self.refresh_wisp_settings(w, cx);
            self.refresh_wisps(w, cx);
            self.fetch_hub("Inbox", "inbox".into(), w, cx);
            return;
        }
        let paths: &[(&str, &str)] = match self.route() {
            Some(Route::Home) => {
                if let Some(slug) = self.hub.home.app.clone() {
                    self.fetch_hub("App", format!("custom-apps/{slug}"), w, cx);
                }
                self.refresh_home_summary(w, cx);
                &[
                    ("Apps", "custom-apps"),
                    ("Personas", "personas"),
                    ("Inbox", "inbox"),
                ]
            }
            Some(Route::Mission) => &[
                ("Inbox", "inbox"),
                ("Chats", "chats?archived=false&space=all&persona_id=all"),
                ("Rules", "mail/rules"),
                ("Workflows", "workflow-runs"),
                ("Pushes", "mission/push-requests"),
                ("Reviews", "knowledge/reviews"),
                ("Mail", "mail/triage-log?limit=100"),
                ("Follow-ups", "mail/followups/due?limit=20"),
            ],
            Some(Route::Library) => {
                self.library_load(false, w, cx);
                return;
            }
            Some(r) => return self.refresh_tool(r, w, cx),
            None => &[("Inbox", "inbox")],
        };
        for &(key, path) in paths {
            self.fetch_hub(key, path.to_owned(), w, cx)
        }
    }
    fn fetch_hub(&mut self, key: &'static str, path: String, w: &mut Window, cx: &mut Cx) {
        self.hub.serial += 1;
        let token = self.hub.serial;
        self.hub.pending.insert(key, token);
        let append = key == "Highlights" && path.contains("&before=");
        self.request(
            Method::GET,
            format!("/api/v1/{path}"),
            None,
            w,
            cx,
            move |ws, result, w, cx| {
                if ws.hub.pending.get(key) != Some(&token) {
                    return;
                }
                ws.hub.pending.remove(key);
                ws.hub.failed.retain(|k| *k != key);
                match result {
                    Ok(mut data) => {
                        if append {
                            let mut items = ws.hub.rows("Highlights", "annotations").to_vec();
                            items.extend_from_slice(array(&data, "annotations"));
                            data["annotations"] = Value::Array(items);
                        }
                        if key == "App" {
                            ws.app_loaded(data, w, cx);
                        } else {
                            if key == "Reader position"
                                && let Some(offset) = data["position"]["offset_y"].as_f64()
                                && let Some(handle) =
                                    ws.hub.library.positions.get(field(&data, "source_id"))
                                && handle.offset().y == px(0.)
                            {
                                handle.set_offset(point(px(0.), px(offset.min(0.) as f32)));
                            }
                            ws.hub.data.insert(key, data);
                            ws.tool_loaded(key, w, cx);
                        }
                    }
                    Err(_) => {
                        ws.hub.failed.push(key);
                        if !append && key != wisps::LIST {
                            ws.hub.data.remove(key);
                        }
                        if key == "App" {
                            ws.close_custom_app();
                        }
                    }
                }
                if key == "Inbox" {
                    ws.update_badge();
                    ws.refresh_dock(cx)
                }
                ws.wisp_resource_loaded(key, w, cx);
                if ws.hub.pending.is_empty() {
                    ws.rebuild_mission(cx);
                    if std::mem::take(&mut ws.hub.dirty) {
                        ws.hub_changed(w, cx)
                    }
                }
            },
        );
    }
    fn ask(
        &mut self,
        title: String,
        method: Method,
        path: String,
        body: Option<Value>,
        cx: &mut Cx,
    ) {
        if self.hub.busy {
            return;
        }
        self.hub.confirmation = Some(Confirm {
            collection: (path.starts_with("http/requests/") && path.ends_with("/run"))
                .then(|| self.hub.data("Collection").clone()),
            reviewed: None,
            title,
            method,
            path,
            body,
        });
        cx.notify()
    }
    fn hub_write(
        &mut self,
        method: Method,
        path: String,
        body: Option<Value>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.hub.busy || self.client.is_none() {
            return;
        }
        self.hub.busy = true;
        self.hub.notice = None;
        let library = path.starts_with("library") || path.starts_with("memories");
        let moment = path == "memories";
        let reader = path.starts_with("reader/annotations");
        let completed =
            path.ends_with("/link-status") && body.as_ref().is_some_and(|v| v["status"] == "done");
        let completed_kind = self.hub.library.detail.as_ref().map(|it| {
            if field(it, "video_id").is_empty() {
                "web"
            } else {
                "video"
            }
        });
        if completed {
            self.hub.library.scroll_save = None;
        }
        let undo = match path.as_str() {
            "inbox/unread-all" => Some("inbox_cleared_ids"),
            "mail/triage-log/restore" => Some("mail_triage_cleared_ids"),
            _ => None,
        };
        let active_item = self.hub.library.detail.as_ref().map(|it| string(it, "id"));
        let generation = self.hub.library.generation;
        let origin = self.route();
        let revision = self.hub.tools.serial;
        let action = path.clone();
        let submit = self.hub.tools.submitting();
        let version = self.version_submission(&path);
        let draft_send = path.starts_with("http/requests/")
            && path.ends_with("/run")
            && body.as_ref().is_some_and(|b| b.get("override").is_some());
        let clear = path == "mission/clear";
        self.request(
            method,
            format!("/api/v1/{path}"),
            body,
            w,
            cx,
            move |ws, result, w, cx| {
                ws.hub.busy = false;
                if draft_send && let Some(submit) = submit.as_ref() {
                    ws.hub.tools.finish_draft_send(submit, result);
                    cx.notify();
                    return;
                }
                if let (Some(sent), Ok(response)) = (version, &result) {
                    ws.accept_version(sent, response, w, cx);
                }
                if origin.is_some_and(Route::tool)
                    && (origin != ws.route() || revision != ws.hub.tools.serial)
                {
                    if let Some(submit) = submit {
                        ws.hub.tools.settle_background_form(&submit, result.is_ok());
                    }
                    cx.notify();
                    return;
                }
                match result {
                    Ok(res) => {
                        if origin.is_some_and(Route::tool) {
                            ws.tool_written(&action, &res, w, cx);
                            return;
                        }
                        if let Some(k) = undo {
                            ws.hub.mission.cleared[k] = Value::Null;
                        }
                        if completed&&let (Some(id),Some(kind))=(&active_item,completed_kind){
                           ws.request(Method::PUT,"/api/v1/reader/progress".into(),Some(json!({"source_id":id,"source_kind":kind,"percent":100,"position":{"percent":100}})),w,cx,|s,r,_,cx|{if r.is_err(){s.hub.notice=Some("Marked done, but reading progress could not be saved.".into());cx.notify()}});
                        }
                        if (reader || library)
                            && (generation != ws.hub.library.generation
                                || active_item
                                    != ws.hub.library.detail.as_ref().map(|it| string(it, "id")))
                        {
                            return;
                        }
                        if reader {
                            ws.read_link(w, cx);
                            return;
                        }
                        if moment {
                            ws.moment_saved(w, cx)
                        }
                        if library {
                            ws.library_after_write(w, cx);
                        }
                        if clear {
                            ws.mission_cleared(res);
                        } else {
                            ws.hub.notice = Some("Saved".into());
                        }
                        if !library || ws.route() != Some(Route::Library) {
                            ws.refresh_hub(w, cx)
                        }
                    }
                    Err(e) => {
                        if action.starts_with("workflows/") || (action.starts_with("sheets/") && action.contains("/apply?reviewed_version=")) {
                            ws.refresh_hub(w,cx);
                        }
                        ws.hub.notice = Some(e.into());
                    },
                }
            },
        );
        cx.notify();
    }
    fn open_related(&mut self, area: &str, id: &str, w: &mut Window, cx: &mut Cx) {
        let (path, key) = match area {
            "mail" => ("mail/triage-log", "entries"),
            "calendar" => ("calendar/events", "events"),
            "library" => ("reader/annotations", "annotations"),
            _ => return,
        };
        let epoch = self.hub.link_epoch;
        let from = self.nav.current();
        let id = id.to_owned();
        self.request(
            Method::GET,
            format!("/api/v1/{path}?id={id}"),
            None,
            w,
            cx,
            move |ws, res, w, cx| {
                if ws.nav.current() != from || ws.hub.link_epoch != epoch || ws.sheet_open() {
                    return;
                }
                let Ok(data) = res else {
                    ws.desktop.warning = Some("Couldn’t load this result. Select it to retry.");
                    cx.notify();
                    return;
                };
                let Some(v) = array(&data, key).iter().find(|v| v["id"] == id) else {
                    ws.desktop.warning = Some("This item is no longer available.");
                    cx.notify();
                    return;
                };
                match key {
                    "events" => ws.open_event_result(v, w, cx),
                    "entries" => {
                        ws.show_route(Route::Mission, w, cx);
                        ws.choose_lane(3, None, w, cx);
                        let detail = format!(
                            "{} · {}\n{} → {}\n{}",
                            field(v, "from_email"),
                            field(v, "created_at"),
                            field(v, "action"),
                            field(v, "target_folder"),
                            field(v, "reason")
                        );
                        ws.show_sheet(
                            Sheet::new(string(v, "subject"), detail)
                                .on_cancel("Close", |_, _, _| {}),
                            w,
                            cx,
                        )
                    }
                    _ => {
                        let source = field(v, "source_id");
                        if v["source_kind"] == "pdf" {
                            let page = v["locator"]["page_index"]
                                .as_u64()
                                .unwrap_or(0)
                                .saturating_add(1);
                            let query = url::form_urlencoded::Serializer::new(String::new())
                                .append_pair("src", source)
                                .append_pair("page", &page.to_string())
                                .append_pair("title", field(v, "source_title"))
                                .finish();
                            ws.standalone_pdf(&format!("/pdf?{query}"), w, cx)
                        } else if valid(source) {
                            let mut target = v.clone();
                            target["annotation_id"] = json!(id);
                            ws.open_library_source(source, Some(target), w, cx)
                        } else {
                            ws.desktop.warning = Some("This highlight’s source is unavailable.");
                            cx.notify();
                        }
                    }
                }
            },
        );
    }
    pub(super) fn hub_open(&mut self, href: &str, w: &mut Window, cx: &mut Cx) {
        let (path_and_query, _) = href.split_once('#').unwrap_or((href, ""));
        let (path, raw_query) = path_and_query
            .split_once('?')
            .unwrap_or((path_and_query, ""));
        let query_map: HashMap<String, String> = url::form_urlencoded::parse(raw_query.as_bytes())
            .into_owned()
            .collect();
        let brief_or_outline = query_map
            .get("brief")
            .or_else(|| query_map.get("outline"))
            .filter(|s| !s.trim().is_empty())
            .cloned();
        let mut parts = path.trim_start_matches('/').split('/');
        let area = parts.next().unwrap_or("");
        let id = parts.next().filter(|s| valid(s));
        self.hub.link_epoch += 1;
        let target = match area {
            "calendar" => id.or_else(|| query_map.get("event").map(String::as_str)),
            "mail" => id.or_else(|| query_map.get("log").map(String::as_str)),
            "library" => query_map.get("annotation").map(String::as_str),
            "recorder" => query_map.get("id").map(String::as_str),
            _ => None,
        };
        if let Some(target) = target.filter(|v| valid(v)) {
            if area == "recorder" {
                self.open_page(Destination::Recorder, target, w, cx)
            } else {
                self.open_related(area, target, w, cx)
            }
            return;
        }
        match (area, id) {
            _ if Destination::parse(area).is_some() => {
                self.tool_link(path, w, cx);
                if let Some(brief) = brief_or_outline
                    && self.has_doc_inspector()
                {
                    self.hub.tools.pages.pending_brief = Some(brief);
                    self.doc_inspector_open = true;
                }
            }
            ("apps", Some(kind @ ("slides" | "designs" | "sheets")))
                if parts.clone().next().is_none() =>
            {
                self.open_knowledge_kind(kind, w, cx)
            }
            ("" | "home", _) | ("apps", None) if parts.clone().next().is_none() => {
                self.show_route(Route::Home, w, cx)
            }
            ("apps" | "present", Some("slides" | "designs")) => {
                self.tool_link(path, w, cx);
                if let Some(brief) = brief_or_outline
                    && self.has_doc_inspector()
                {
                    self.hub.tools.pages.pending_brief = Some(brief);
                    self.doc_inspector_open = true;
                }
            }
            ("apps", Some("docs")) => {
                if let Some(cid) = parts.next().filter(|s| valid(s)) {
                    self.tool_link(&format!("/canvases/{cid}"), w, cx);
                } else {
                    self.open_knowledge_kind("canvas", w, cx);
                }
            }
            ("apps", Some("sheets")) => {
                if let Some(wid) = parts.next().filter(|s| valid(s)) {
                    self.tool_link(&format!("/sheets/{wid}"), w, cx);
                } else {
                    self.open_knowledge_kind("sheet", w, cx);
                }
            }
            ("chat" | "chats", None)
                if path
                    .trim_end_matches('/')
                    .trim_start_matches('/')
                    .find('/')
                    .is_none() =>
            {
                self.linked_chat(
                    query_map.get("persona").map(String::as_str),
                    query_map.get("temporary").is_some_and(|v| v == "1"),
                    w,
                    cx,
                );
            }
            ("setup", _) => {
                self.account.showing = true;
                self.account.url.update(cx, |s, cx| s.focus(w, cx));
                cx.notify()
            }
            ("spaces", Some("new")) => self.create_space(w, cx),
            ("wisps", Some("new")) if path == "/wisps/new" => self.open_new_wisp(w, cx),
            ("wisps", None) if path == "/wisps" => self.open_wisp_feed(None, w, cx),
            ("print", Some(kind @ ("knowledge" | "artifacts"))) => {
                if let Some(id) = parts.next().filter(|id| valid(id)) {
                    self.print_remote(kind, id, w, cx)
                }
            }
            ("pdf", _) => {
                self.show_route(Route::Library, w, cx);
                self.library_choose("document", false, w, cx);
                self.standalone_pdf(href, w, cx)
            }
            ("knowledge" | "wiki", Some(k @ ("graph" | "connect" | "bases" | "attachments"))) => {
                self.knowledge_link(k, parts.next().filter(|id| valid(id)), w, cx)
            }
            ("mail", _) => {
                self.show_route(Route::Mission, w, cx);
                self.choose_lane(3, None, w, cx)
            }
            ("settings" | "customization" | "personas" | "memory", _) => {
                self.settings_link(href, w, cx)
            }
            ("workflows" | "workflow-runs" | "prs" | "war-room", _) => self.tool_link(path, w, cx),
            ("mission" | "inbox", _) => {
                self.hub.wisps.feed = false;
                self.show_route(Route::Mission, w, cx);
            }
            ("library", Some(id)) => self.open_library_source(id, None, w, cx),
            ("library", None) => {
                if let Some(tab) = query_map.get("tab")
                    && let Some(&(kind, _)) = library::KINDS
                        .iter()
                        .find(|(k, _)| *k == tab || *k == tab.trim_end_matches('s'))
                {
                    self.library_choose(kind, false, w, cx);
                }
                match query_map.get("item") {
                    Some(id) if valid(id) => self.open_library_source(id, None, w, cx),
                    Some(_) => {
                        self.hub.notice = Some("Invalid Library item.".into());
                        cx.notify();
                    }
                    None => self.show_route(Route::Library, w, cx),
                }
            }
            ("spaces", id) => self.show_spaces(id.map(str::to_owned), w, cx),
            ("knowledge" | "wiki", Some(id)) => {
                self.open_note_with_query(id.into(), query_map, w, cx)
            }
            ("knowledge" | "wiki", _) => {
                if let Some(kind) = query_map
                    .get("kind")
                    .map(String::as_str)
                    .filter(|s| !s.is_empty())
                {
                    self.open_knowledge_kind(kind, w, cx);
                } else {
                    self.navigate(NOTE, w, cx);
                }
            }
            ("chat" | "chats", Some(id)) => {
                if let Some(i) = self
                    .pages
                    .iter()
                    .position(|p| !p.deleted && p.existing.as_deref() == Some(id))
                {
                    let loaded = self.pages[i].session.is_some();
                    self.navigate(i, w, cx);
                    self.chat_link_target(i, query_map, loaded, w, cx);
                    return;
                }
                let id = id.to_owned();
                let from = self.nav.current();
                let new_tab = self.wants_tab(w, cx);
                self.request(
                    Method::GET,
                    format!("/api/v1/chats/{id}"),
                    None,
                    w,
                    cx,
                    move |ws, r, w, cx| {
                        if from != ws.nav.current() {
                            return;
                        }
                        if let Some(chat) = r
                            .ok()
                            .and_then(vesper_app_core::api::parse_chat_summary)
                            .filter(|c| c.id == id)
                        {
                            let i = ws.register_chat(chat, w, cx);
                            let loaded = ws.pages[i].session.is_some();
                            ws.navigate_to(i, new_tab, w, cx);
                            ws.chat_link_target(i, query_map, loaded, w, cx);
                        } else {
                            ws.hub.notice = Some("Could not open this chat.".into());
                        }
                    },
                )
            }
            ("apps", Some(slug)) => self.home_app(slug, w, cx),
            _ if url::Url::parse(href).is_ok_and(|u| {
                matches!(u.scheme(), "https" | "http")
                    && u.host().is_some()
                    && u.username().is_empty()
                    && u.password().is_none()
            }) =>
            {
                cx.open_url(href)
            }
            _ => {
                self.hub.notice = Some("This destination is unavailable.".into());
                cx.notify()
            }
        }
    }
    pub(super) fn hub_sidebar(&self, cx: &mut Cx) -> Div {
        let connect = |cx: &Cx| {
            Button::new("hub-connect")
                .ghost()
                .small()
                .px(px(4.))
                .min_h(rems(2.))
                .h_auto()
                .accessibility_label("Connect to Vesper")
                .child(div().text_xs().child("Connect to Vesper"))
                .on_click(cx.listener(|ws, _, w, cx| {
                    ws.account.showing = true;
                    ws.account.url.update(cx, |s, cx| s.focus(w, cx));
                    cx.notify()
                }))
        };
        let r = if self.area == sidebar::Area::Library {
            Route::Library
        } else if let Some(route) = self.route() {
            route
        } else {
            Route::Home
        };
        if matches!(r, Route::Page(Destination::Slides | Destination::Designs))
            && let Some(studio_nav) = self.studio_sidebar(cx)
        {
            return stack()
                .gap_1()
                .flex_1()
                .min_h_0()
                .child(studio_nav)
                .when(self.client.is_none(), |v| v.child(connect(cx)));
        }
        let base = stack().gap_1().flex_1().when(
            !r.workspace_tool() && (r != Route::Home || self.in_app()),
            |v| {
                v.child(
                    label(if self.in_app() {
                        self.app_name()
                    } else if matches!(r, Route::Page(Destination::Calendar | Destination::Reports))
                    {
                        "Browse".into()
                    } else {
                        r.name().to_owned()
                    })
                    .text_size(rems(1.))
                    .mt_2()
                    .mb_1(),
                )
            },
        );
        let inner = match r {
            Route::Home => self.home_side(cx),
            Route::Mission => self.mission_side(cx),
            Route::Library => self.library_side(cx),
            _ => self.tool_side(r, cx),
        };
        base.child(
            stack()
                .id(if self.in_app() {
                    "app-navigation"
                } else {
                    "hub-navigation"
                })
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(inner.flex_shrink_0()),
        )
        .when(r == Route::Settings, |v| {
            v.child(
                row()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .pt_3()
                    .px_2()
                    .child(hig::icon(Glyph::Info, MUTED, 14.))
                    .child(muted(format!(
                        "Vesper {}",
                        include_str!("../../../../VERSION").trim()
                    ))),
            )
        })
        .when(r == Route::Page(Destination::Clusters), |v| {
            v.child(self.cluster_connection(cx))
        })
        .when(r.workspace_tool() && r != Route::Settings, |v| {
            v.child(
                div()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .pt_2()
                    .child(self.all_tools(cx)),
            )
        })
        .when(self.client.is_none(), |v| v.child(connect(cx)))
    }
    fn confirm_hub(&mut self, w: &mut Window, cx: &mut Cx) {
        if let Some(c) = self.hub.confirmation.take() {
            if !self.removal_current(&c.path, c.body.as_ref()) {
                self.hub.notice =
                    Some("The selection changed. Review the selected items again.".into());
                cx.notify();
                return;
            }
            if c.collection
                .as_ref()
                .is_some_and(|v| v != self.hub.data("Collection"))
                || !self.http_send_current(&c.path, &c.title, c.body.as_ref())
            {
                self.hub.notice = Some("The HTTP target changed. Review the request again.".into());
                cx.notify();
                return;
            }
            if let Some(id) = c.path.strip_prefix("workflows/")
                && let Some(expected) = c.body.as_ref().and_then(|v| v.get("expected_updated_at"))
                && !self
                    .hub
                    .rows("Automation", "workflows")
                    .iter()
                    .any(|v| v["id"] == id && v["updated_at"] == *expected)
            {
                self.hub.notice =
                    Some("The workflow changed. Review the latest draft before confirming.".into());
                cx.notify();
                return;
            }
            if c.reviewed
                .as_ref()
                .is_some_and(|(item, snapshot)| !self.hub.review_current(item, snapshot))
            {
                self.hub.notice = Some(
                    "This request changed. Review the updated details before deciding.".into(),
                );
                cx.notify();
                return;
            }
            if let Some((item, snapshot)) = c.reviewed
                && item.payload_kind == "pushRequest"
            {
                if self.hub.busy {
                    return;
                }
                self.hub.busy = true;
                self.request(
                    Method::GET,
                    "/api/v1/mission/push-requests".into(),
                    None,
                    w,
                    cx,
                    move |ws, result, w, cx| {
                        ws.hub.busy = false;
                        if !ws.hub.review_current(&item, &snapshot)
                            || !result.is_ok_and(|v| array(&v, "requests").contains(&snapshot))
                        {
                            ws.hub.notice = Some(
                                "Couldn’t verify this push. Refresh and review the latest request."
                                    .into(),
                            );
                            cx.notify();
                            return;
                        }
                        ws.hub_write(c.method, c.path, c.body, w, cx);
                    },
                );
                return;
            }
            if c.path == "moments/selection"
                || c.path == "library/bulk-delete"
                    && (self.hub.library.kind == "link" || self.hub.library.includes_link())
            {
                self.schedule_removal(c.path == "moments/selection", c.body, w, cx)
            } else {
                self.hub_write(c.method, c.path, c.body, w, cx)
            }
        }
    }
    pub(super) fn hub_confirmation(&self, cx: &Cx) -> Option<Div> {
        if let Some(dialog) = self.cluster_dialog(cx) {
            return Some(dialog);
        }
        let c = self.hub.confirmation.as_ref()?;
        let delete_workflow =
            c.method == Method::DELETE && c.path.strip_prefix("workflows/").is_some_and(valid);
        let confirm = if c.path.starts_with("push-requests/") {
            match c.body.as_ref().and_then(|v| v["decision"].as_str()) {
                Some("always") => {
                    button("confirm-hub", "Always allow for this repository").primary()
                }
                Some("push") => button("confirm-hub", "Push once").primary(),
                _ => button("confirm-hub", "Decline push").danger(),
            }
        } else if c.path.starts_with("goals/") && c.path.ends_with("/stop") {
            button("confirm-hub", "Stop Wisp").danger()
        } else if delete_workflow {
            button("confirm-hub", "Delete workflow").danger()
        } else if c.path == "library/bulk-delete" {
            button("confirm-hub", "Remove selected").danger()
        } else if c.path == "moments/selection" {
            button("confirm-hub", "Delete moments").danger()
        } else if c.method == Method::DELETE {
            button(
                "confirm-hub",
                if c.path.starts_with("retention/cards/") {
                    "Delete card"
                } else {
                    "Delete"
                },
            )
            .danger()
        } else if c.path.starts_with("calendar/proposals/") && c.path.ends_with("/reschedule") {
            button("confirm-hub", "Move meeting").primary()
        } else if c.path.starts_with("calendar/events/")
            && c.body
                .as_ref()
                .is_some_and(|v| v["expected_updated_at"].is_string())
        {
            button("confirm-hub", "Restore time").primary()
        } else {
            button("confirm-hub", "Confirm").primary()
        };

        let (title, detail) = c
            .title
            .split_once("? ")
            .map_or((c.title.clone(), String::new()), |(q, body)| {
                (format!("{q}?"), body.to_owned())
            });
        let body = decision_copy(title, detail);
        let cancel = button("cancel-hub", "Cancel")
            .track_focus(&self.cancel_focus)
            .on_click(cx.listener(|s, _, _, cx| {
                s.hub.confirmation = None;
                cx.notify()
            }));
        Some(decision(
            body,
            cancel,
            confirm.on_click(cx.listener(|s, _, w, cx| s.confirm_hub(w, cx))),
        ))
    }

    pub(super) fn dismiss_confirmation(&mut self, i: usize, cx: &mut Cx) {
        if !self.close_cluster_dialog() && self.hub.confirmation.take().is_none() {
            self.pages[i].prompt = None;
        }
        cx.notify()
    }
    pub(super) fn hub_screen(&self, r: Route, cx: &mut Cx) -> Div {
        let width = self.pane_width;
        let mut root = stack().flex_1().overflow_hidden();
        let mut notice = self.hub.notice.clone();
        let failed = self
            .hub
            .failed
            .iter()
            .filter(|k| match r {
                Route::Home if self.in_app() => **k == "App",
                Route::Home => matches!(**k, "Apps" | "Personas"),
                Route::Mission => matches!(
                    **k,
                    "Inbox"
                        | "Chats"
                        | "Rules"
                        | "Workflows"
                        | "Pushes"
                        | "Reviews"
                        | "Mail"
                        | "Follow-ups"
                ),
                _ if r.tool() => self.tool_keys(r).iter().any(|(key, _)| key == *k),
                _ => false,
            })
            .copied()
            .collect::<Vec<_>>();
        if !failed.is_empty() && notice.is_none() {
            notice = Some(format!("Could not refresh {}", failed.join(", ")))
        }
        if self.client.is_none() && !cfg!(feature = "snapshots") {
            notice = Some("Connect to Vesper to load your workspace.".into())
        }
        if self.hub.busy {
            notice = Some("Saving…".into())
        }
        if let Some(text) = notice {
            let reload = if text.starts_with("Couldn’t verify this push") {
                "Review latest changes"
            } else {
                "Refresh"
            };
            root = root.child(
                row()
                    .px_4()
                    .py_1()
                    .bg(rgb(SURFACE))
                    .child(match (self.hub.busy, text.as_str()) {
                        (true, _) => hig::icon(Glyph::Clock, BLUE, 15.),
                        (_, "Saved" | "Connection test completed") => {
                            hig::icon(Glyph::CircleCheck, GREEN, 15.)
                        }
                        _ => hig::icon(Glyph::CircleAlert, hig::ORANGE, 15.),
                    })
                    .child(muted(text).flex_1())
                    .child(
                        button("hub-reload", reload).on_click(cx.listener(|s, _, w, cx| {
                            s.hub.notice = None;
                            s.refresh_hub(w, cx);
                            cx.notify()
                        })),
                    )
                    .child(
                        tool("Dismiss notice", hig::icon(Glyph::X, MUTED, 15.)).on_click(
                            cx.listener(|s, _, _, cx| {
                                s.hub.notice = None;
                                cx.notify()
                            }),
                        ),
                    ),
            );
        }
        root.child(match r {
            Route::Home => self.home_screen(width, cx),
            Route::Mission => self.mission_screen(width, cx),
            Route::Library if self.standalone_pdf_open => self.standalone_pdf_screen(cx),
            Route::Library => self.library_screen(width, cx),
            _ => self.tool_screen(r, width, cx),
        })
    }
}

impl Workspace {
    pub(super) fn open_library_source(
        &mut self,
        id: &str,
        target: Option<Value>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if !valid(id) {
            return;
        }
        if self.hub.library.projects || self.hub.library.kind == "moment" {
            self.library_choose("recent", false, w, cx);
        }
        self.show_route(Route::Library, w, cx);
        // A later link, gallery selection or dismissal supersedes this request.
        self.hub.library.close_detail();
        let generation = self.hub.library.detail_generation;
        let id = id.to_owned();
        self.request(
            Method::GET,
            format!("/api/v1/library/{id}"),
            None,
            w,
            cx,
            move |s, res, w, cx| {
                if s.route() != Some(Route::Library)
                    || generation != s.hub.library.detail_generation
                {
                    return;
                }
                match res {
                    Ok(v) if v["id"] == id => {
                        s.open_library_item(v, w, cx);
                        if target.is_some() {
                            s.hub.library.study_target = target;
                            s.hub.library.positions.remove(&id);
                            s.hub.library.positions.entry(id).or_default();
                            s.read_link(w, cx);
                        }
                    }
                    _ => s.hub.notice = Some("Library item unavailable".into()),
                }
            },
        )
    }
}
