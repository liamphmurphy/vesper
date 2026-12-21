//! The shell keeps route-specific selections separate. Opening a different kind of
//! document must not apply outstanding writes or a previous detail to the new page.
use super::*;
mod agenda;
mod clusters;
mod console;
mod desktops;
pub(in crate::shell) mod documents;
mod learning;
mod recorder;
mod spreadsheets;
pub(in crate::shell::hub::tools) mod studios;
mod week;
use Destination::*;

macro_rules! destinations {
    ($($variant:ident, $slug:literal, $name:literal, $icon:ident, $key:literal, $path:literal, $list:literal;)+) => {
        #[derive(Debug,Clone,Copy,PartialEq,Eq,Hash,serde::Serialize,serde::Deserialize)]
        pub(in crate::shell) enum Destination { $($variant),+ }
        impl Destination {
            pub(in crate::shell) const ALL:&[Self]=&[$($variant),+];
            pub(in crate::shell) fn name(self)->&'static str{ match self {$($variant=>$name),+} }
            pub(in crate::shell) fn icon(self)->Glyph{ match self {$($variant=>Glyph::$icon),+} }
            pub(in crate::shell) fn parse(s:&str)->Option<Self>{Some(match s{
                $($slug=>$variant,)+
                "costs"=>Reports,"scheduled-tasks"=>Scheduled,"recordings"=>Recorder,"courses"=>Learn,
                "desktop"=>Desktops,"docs"|"canvas"=>Canvases,"decks"=>Slides,"artifact"=>Artifacts,"sheet"=>Sheets,_=>return None})}
            pub(in crate::shell) fn slug(self)->&'static str{match self {$($variant=>$slug),+}}
            fn index(self)->(&'static str,&'static str,&'static str){match self {$($variant=>($key,$path,$list)),+}}
        }
    }
}
destinations! {
 Calendar,"calendar","Calendar",Calendar,"Events","calendar/events","events";
 Scheduled,"scheduled","Scheduled",Clock,"Schedules","scheduled-tasks","tasks";
 Reports,"reports","Reports",Activity,"Costs","costs","days";
 Recorder,"recorder","Recorder",Mic,"Recordings","recordings","recordings";
 Learn,"learn","Learn",BookOpen,"Courses","learn/courses","";
 Artifacts,"artifacts","Artifacts",FileText,"Artifacts","artifacts","artifacts";
 Canvases,"canvases","Canvas",SquarePen,"Canvases","canvases","canvases";
 Slides,"slides","Slides",Presentation,"Slides","slides","decks";
 Designs,"designs","Designs",PenTool,"Designs","designs","designs";
 Sheets,"sheets","Sheets",Table,"Sheets","sheets","workbooks";
 Evals,"evals","Eval Studio",Target,"Suites","evals/suites","suites";
 Http,"http","HTTP Client",Braces,"HTTP workspaces","http/workspaces","workspaces";
 Clusters,"clusters","Clusters",Network,"Clusters","k8s/snapshot","";
 Desktops,"desktops","Desktops",Cpu,"Desktops","desktops","desktops";
}
#[derive(Default)]
pub(in crate::shell) struct State {
    selected: HashMap<Destination, String>,
    pub(super) filters: HashMap<Destination, Entity<InputState>>,
    clusters: clusters::ClusterViewState,
    canvas_editor: Option<Entity<TextareaState>>,
    canvas_history: bool,
    edit_new_canvas: bool,
    sub: HashMap<Destination, String>,
    section: HashMap<Destination, usize>,
    week: week::Week,
    pin: Option<(String, f32, f32)>,
    zoom_mockup: bool,
    http_views: HashMap<String, studios::ResponseView>,
    baseline: Option<(String, String)>,
    eval_case: Option<String>,
    period: usize,
    custom_dates: Option<(String, String)>,
    task_space: String,
    report_persona: String,
    report_effort: String,
    by_model: bool,
    spend_day: Option<String>,
    feedback: Option<(Destination, Value)>,
    reveal: bool,
    review_start: Option<(String, std::time::Instant)>,
    deck: String,
    browse_cards: bool,
    recovered: HashMap<(Destination, String), Value>,
    incoming: HashMap<(Destination, String), Value>,
    canvas_drafts: HashMap<(Destination, String), documents::DocumentView>,
    pub(in crate::shell) document: Option<documents::DocumentView>,
    pub(super) spreadsheet: spreadsheets::SpreadsheetState,
    pub(in crate::shell) pending_brief: Option<String>,
    pub(super) present: bool,
    console: Option<console::Console>,
    desktop_more: bool,
    capture: bool,
    #[cfg(target_os = "linux")]
    stop_capture: Option<std::sync::mpsc::Sender<()>>,
    caption: String,
    recent_voices: Option<(String, Vec<Value>)>,
    confirm_discard: bool,
    review_speakers: bool,
    pending_audio: Option<recorder::Recording>,
    playback: Option<recorder::playback::Session>,
}
fn title(v: &Value) -> String {
    ["title", "name", "topic", "filename", "label", "id"]
        .iter()
        .map(|k| field(v, k))
        .find(|s| !s.is_empty())
        .unwrap_or("Untitled")
        .into()
}
fn when(v: &Value, k: &str) -> String {
    let raw = field(v, k);
    raw.parse::<jiff::Timestamp>()
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%b %-d  %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| raw.into())
}
fn lines_view(s: impl Into<String>) -> Div {
    div().min_w_0().text_sm().child(s.into())
}
fn read_json(v: &str) -> Result<Value, String> {
    serde_json::from_str(v).map_err(|e| e.to_string())
}
fn initial(v: &Value, k: &str, default: &str) -> String {
    v[k].as_str().unwrap_or(default).into()
}
fn change(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    cx: &Cx,
    question: String,
    method: Method,
    path: String,
    body: Option<Value>,
) -> Button {
    link(id, label, cx, move |s, _, cx| {
        s.ask(
            question.clone(),
            method.clone(),
            path.clone(),
            body.clone(),
            cx,
        )
    })
}
fn clear(id: impl Into<ElementId>, path: String, v: &Value, cx: &Cx) -> Button {
    change(
        id,
        "Delete…",
        cx,
        format!("Delete {} from this workspace?", title(v)),
        Method::DELETE,
        path,
        None,
    )
    .text_color(rgb(RED))
}
fn chat(id: String, cx: &Cx) -> Button {
    link("discussion", "Open chat", cx, move |s, w, cx| {
        if valid(&id) {
            s.hub_open(&format!("/chat/{id}"), w, cx)
        }
    })
}
impl Workspace {
    pub(in crate::shell) fn has_doc_inspector(&self) -> bool {
        matches!(
            self.route(),
            Some(Route::Page(Slides | Designs | Canvases | Sheets))
        ) && !self
            .route()
            .and_then(|r| match r {
                Route::Page(p) => Some(self.selected(p)),
                _ => None,
            })
            .unwrap_or("")
            .is_empty()
    }

    pub(in crate::shell) fn has_outer_doc_chat_pane(&self) -> bool {
        if !self.has_doc_inspector() {
            return false;
        }
        // Slides and Designs embed Companion Chat inside their persistent 3-pane Studio Inspector
        // once the document is loaded (not presenting).
        if let Some(Route::Page(p @ (Slides | Designs))) = self.route()
            && self
                .hub
                .tools
                .pages
                .document
                .as_ref()
                .is_some_and(|d| d.kind == p && !d.presenting)
        {
            return false;
        }
        true
    }

    pub(in crate::shell) fn toggle_doc_inspector(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.doc_inspector_open = !self.doc_inspector_open;
        if let Some(d) = self.hub.tools.pages.document.as_mut()
            && matches!(d.kind, Slides | Designs)
        {
            d.canvas.inspector_tab = if self.doc_inspector_open {
                documents::manipulation::InspectorTab::Chat
            } else {
                documents::manipulation::InspectorTab::Properties
            };
        }
        if self.doc_inspector_open && self.document_dock_host().is_some() {
            let brief = self.hub.tools.pages.pending_brief.take();
            self.sync_document_dock_chat(brief, w, cx);
        }
        cx.notify();
    }
    pub(in crate::shell) fn selected(&self, p: Destination) -> &str {
        self.hub
            .tools
            .pages
            .selected
            .get(&p)
            .map(String::as_str)
            .unwrap_or_default()
    }
    pub(super) fn sub(&self, p: Destination) -> &str {
        self.hub
            .tools
            .pages
            .sub
            .get(&p)
            .map(String::as_str)
            .unwrap_or_default()
    }
    fn section(&self, p: Destination) -> usize {
        self.hub
            .tools
            .pages
            .section
            .get(&p)
            .copied()
            .unwrap_or(match p {
                Calendar => 4,
                Clusters => clusters::RELEASES,
                _ => 0,
            })
    }
    fn feedback(&self, p: Destination) -> &Value {
        self.hub
            .tools
            .pages
            .feedback
            .as_ref()
            .filter(|(k, _)| *k == p)
            .map(|(_, v)| v)
            .unwrap_or(&Value::Null)
    }
    pub(in crate::shell) fn scoped_pages(&self) -> Vec<(String, String)> {
        if let Some(Route::Page(p)) = self.route() {
            return self
                .entries(p)
                .iter()
                .filter(|v| valid(field(v, "id")))
                .map(|v| (title(v), format!("/{}/{}", p.slug(), field(v, "id"))))
                .collect();
        }
        if self.route() == Some(Route::Settings) {
            return super::settings::PANES
                .iter()
                .map(|(slug, name, _)| (name.to_string(), format!("/settings/{slug}")))
                .collect();
        }
        if self.nav.current() == SPACES {
            return self
                .spaces
                .iter()
                .map(|s| (s.name.clone(), format!("/spaces/{}", s.id)))
                .collect();
        }
        vec![]
    }
    fn entries(&self, p: Destination) -> &[Value] {
        let (key, _, list) = p.index();
        if list.is_empty() {
            self.hub
                .data(key)
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
        } else {
            self.hub.rows(key, list)
        }
    }
    pub(super) fn set_page_id(&mut self, p: Destination, id: &str) {
        self.stop_playback();
        self.detach_console();
        if matches!(p, Slides | Designs | Canvases | Sheets) {
            self.hub.tools.pages.pending_brief = None;
            self.doc_chat.invalidate();
        }
        if matches!(p, Slides | Designs | Canvases) {
            self.hub.tools.pages.canvas_editor = None;
            self.hub.tools.pages.canvas_history = false;
            self.hub.tools.pages.edit_new_canvas = false;
            self.hub.pending.remove("Document version");
            self.hub.tools.pages.present = false;
            let pages = &mut self.hub.tools.pages;
            if let Some(doc) = pages.document.take()
                && doc.dirty()
            {
                pages.canvas_drafts.insert((doc.kind, doc.id.clone()), doc);
            }
            pages.document = pages.canvas_drafts.remove(&(p, id.to_owned()));
        }
        let state = &mut self.hub.tools.pages;
        let same = state.selected.get(&p).is_some_and(|s| s == id);
        if p == Desktops && !same {
            state.desktop_more = false;
        }
        state.selected.insert(p, id.into());
        if p != Evals || !same {
            state.sub.remove(&p);
        }
        if p == Evals && !same {
            state.eval_case = None;
        }
        if p != Desktops
            && p != Clusters
            && (!matches!(p, Learn | Evals | Scheduled) || !same && p != Scheduled)
        {
            state.section.remove(&p);
        }
        state.feedback = None;
        state.reveal = false;
    }
    pub(in crate::shell::hub) fn open_page(
        &mut self,
        p: Destination,
        id: &str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if !id.is_empty() && !valid(id) {
            return;
        }
        self.set_page_id(p, id);
        self.choose_tool(Route::Page(p), w, cx)
    }
    fn page_tabs(&self, p: Destination, names: &[&'static str], cx: &Cx) -> Div {
        let mut group = row().flex_wrap();
        for (i, &name) in names.iter().enumerate() {
            group = group.child(tab(("section", i), name, i == self.section(p)).on_click(
                cx.listener(move |s, _, w, cx| {
                    s.hub.tools.pages.section.insert(p, i);
                    s.hub.tools.pages.reveal = false;
                    s.choose_tool(Route::Page(p), w, cx)
                }),
            ))
        }
        group
    }
    pub(super) fn page_keys(&self, p: Destination) -> Keys {
        let (key, path, _) = p.index();
        let mut keys = vec![(key, path.to_owned())];
        if p == Calendar && self.section(p) == 4 {
            keys[0].1 = self.hub.tools.pages.week.path();
        }
        if p == Clusters {
            keys[0].1 = self.hub.tools.pages.clusters.query_path();
            return keys;
        }
        let id = self.selected(p);
        match p {
            Reports => return self.report_keys(),
            Scheduled => keys.extend([
                ("Automation", "workflows".into()),
                ("Apps", "custom-apps".into()),
                ("Personas", "personas".into()),
            ]),
            Calendar => keys.extend([
                ("Reminders", "calendar/reminders".into()),
                (
                    "Calendar proposals",
                    if self.section(Calendar) == 3 {
                        "calendar/proposals"
                    } else {
                        "calendar/proposals?status=pending"
                    }
                    .into(),
                ),
            ]),
            Learn if id.is_empty() => {
                let deck =
                    url::form_urlencoded::byte_serialize(self.hub.tools.pages.deck.as_bytes())
                        .collect::<String>();
                keys.push((
                    "Study queue",
                    format!("retention/queue?deck={deck}&limit=100"),
                ));
                if self.hub.tools.pages.browse_cards {
                    let query = url::form_urlencoded::byte_serialize(
                        self.hub.library.card_query.as_bytes(),
                    )
                    .collect::<String>();
                    keys.push((
                        "Deck cards",
                        format!(
                            "retention/cards?include_suspended=true&limit=500&deck={deck}&q={query}"
                        ),
                    ))
                }
            }
            _ => {}
        }
        if valid(id) {
            match p {
                Recorder => {
                    keys.push(("Recording", format!("recordings/{id}")));
                    keys.push((
                        "Meeting reminders",
                        format!("calendar/reminders?q={id}&limit=200"),
                    ));
                }
                Learn => keys.push(("Course", format!("learn/courses/{id}"))),
                Http => {
                    keys.push(("Collection", format!("http/workspaces/{id}")));
                    keys.push(("API secrets", "api-secrets".into()));
                    keys.push(("History", format!("http/workspaces/{id}/executions")));
                }
                Desktops => keys.push(("Desktop", format!("desktops/{id}"))),
                Evals => {
                    keys.push(("Personas", "personas".into()));
                    keys.push(("Suite", format!("evals/suites/{id}")));
                    keys.push(("Evaluations", format!("evals/suites/{id}/runs")));
                    let run = self.sub(p);
                    if valid(run) {
                        keys.push(("Evaluation", format!("evals/runs/{run}")));
                        if let Some((suite, base)) = &self.hub.tools.pages.baseline
                            && suite == id
                            && valid(base)
                            && base != run
                        {
                            keys.push(("Baseline evaluation", format!("evals/runs/{base}")));
                            keys.push((
                                "Evaluation comparison",
                                format!("evals/compare?baseline={base}&candidate={run}"),
                            ));
                        }
                    }
                }
                Artifacts => keys.push(("Artifact", format!("artifacts/{id}"))),
                Designs => {
                    keys.push(("Design", format!("designs/{id}")));
                    keys.push(("Proposals", format!("designs/{id}/proposals")))
                }
                Slides | Canvases => keys.push(("Canvas", format!("canvases/{id}"))),
                Sheets => keys.push(("Workbook", format!("sheets/{id}"))),
                _ => {}
            }
        }
        keys
    }
    pub(super) fn page_written(
        &mut self,
        p: Destination,
        path: &str,
        v: &Value,
        _w: &mut Window,
        _cx: &mut Cx,
    ) {
        if p == Calendar {
            self.record_meeting_change(path, v);
        }
        if p == Learn && path.ends_with("/tutor") {
            let id = string(self.hub.data("Course"), "chat_id");
            if valid(&id) {
                self.hub_open(&format!("/chat/{id}"), _w, _cx);
            }
            return;
        }
        if p == Learn && path.ends_with("/review") {
            self.hub.tools.pages.reveal = false;
            self.hub.tools.pages.review_start = None;
            self.hub.data.remove("Study queue");
        }
        let (_, root, _) = p.index();
        if path == root || (p == Canvases && path == "docs") {
            let id = match p {
                Learn => field(&v["summary"], "id"),
                Http => field(&v["workspace"], "id"),
                _ => field(v, "id"),
            };
            if valid(id) {
                self.set_page_id(p, id);
                self.remember_target(Route::Page(p), id.into());
                if p == Canvases && path == "docs" {
                    self.hub.tools.pages.edit_new_canvas = true;
                }
            }
        } else if v.is_null() && path == format!("{root}/{}", self.selected(p)) {
            self.set_page_id(p, "");
            self.remember_target(Route::Page(p), String::new());
        }
        if p == Evals && path.ends_with("/runs") && valid(field(&v["run"], "id")) {
            self.hub.tools.pages.sub.insert(p, string(&v["run"], "id"));
        }
        if path.ends_with("/attempts")
            || path.ends_with("/grade")
            || path.ends_with("/run")
            || path.ends_with("/tutor")
            || path.ends_with("/extract-commitments")
            || path.ends_with("/export-knowledge")
        {
            self.hub.tools.pages.feedback = Some((p, v.clone()));
        }
    }
    /// The tool pages that browse other tools (Reports, Calendar) list them
    /// here. Home and Knowledge provide their own document shortcuts.
    fn destination_links(&self, selected: Destination, cx: &Cx) -> Div {
        let mut nav = stack();
        for (group, p) in visible_destination_links() {
            if selected == Reports && p == Reports {
                continue;
            }
            if let Some(title) = group {
                nav = nav.child(sidebar_group(title));
            }
            nav = nav.child(
                side_item(p.name(), p.name(), p == selected)
                    .icon(Icon::new(p.icon()))
                    .on_click(cx.listener(move |s, _, w, cx| s.open_page(p, "", w, cx))),
            )
        }
        nav
    }
    fn visible_entry(&self, p: Destination, v: &Value) -> bool {
        match (p, self.section(p)) {
            (Artifacts, _) => valid(field(v, "id")) && v["type"] != "note",
            (Canvases, _) => valid(field(v, "id")),
            (Scheduled, 1) => v["enabled"] == true,
            (Scheduled, 2) => v["enabled"] != true,
            _ => true,
        }
    }
    pub(super) fn page_side(&self, p: Destination, cx: &Cx) -> Div {
        let mut nav = stack().gap_1();
        if let Some(name) = match p {
            Evals => Some("Evaluation suites"),
            Recorder => Some("Recordings"),
            Desktops => Some("Desktops"),
            Http => Some("Workspace"),
            Scheduled => Some("Tasks"),
            _ => None,
        } {
            nav = nav.child(sidebar_group(name));
        }
        if p == Scheduled {
            return self.schedule_side(cx);
        }
        if p == Reports {
            let mut d = stack().gap_1().child(sidebar_group("Reports"));
            for (i, label) in ["Costs", "Highlights"].into_iter().enumerate() {
                d = d.child(
                    side_item(("report-view", i), label, self.section(p) == i)
                        .icon(hig::icon(Glyph::Activity, MUTED, 16.))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.hub.tools.pages.section.insert(Reports, i);
                            cx.notify()
                        })),
                );
            }
            return d.child(self.destination_links(p, cx));
        }
        if p == Calendar {
            return self.destination_links(p, cx);
        }
        if p == Clusters {
            return self.clusters_side(cx);
        }
        nav = nav.child(
            side_item(
                "all",
                match p {
                    Learn => "Modules",
                    Recorder if self.hub.tools.pages.pending_audio.is_some() => "Review take",
                    Recorder => "New recording",
                    Scheduled => "All tasks",
                    Http => "Workspaces",
                    Evals => "All suites",
                    Desktops => "All desktops",
                    Slides => "All decks",
                    Designs => "All designs",
                    Artifacts => "All artifacts",
                    Canvases => "All canvases",
                    Sheets => "All sheets",
                    _ => p.name(),
                },
                self.selected(p).is_empty(),
            )
            .icon(hig::icon(p.icon(), BLUE, 15.))
            .on_click(cx.listener(move |s, _, w, cx| s.open_page(p, "", w, cx))),
        );
        if p == Recorder {
            nav = nav
                .child(
                    side_item("search-transcripts", "Search transcripts…", false)
                        .icon(hig::icon(Glyph::Search, MUTED, 15.))
                        .on_click(cx.listener(|s, _, w, cx| s.find_words(w, cx))),
                )
                .child(
                    side_item("saved-voices", "Saved voices…", false)
                        .icon(hig::icon(p.icon(), MUTED, 15.))
                        .on_click(cx.listener(|s, _, w, cx| s.saved_voices(w, cx))),
                )
                .child(sidebar_group("Recent"));
        }
        for (i, v) in self
            .entries(p)
            .iter()
            .filter(|v| self.visible_entry(p, v))
            .enumerate()
            .take(100)
        {
            let id = string(v, "id");
            nav = nav.child(
                side_item(("entry", i), title(v), id == self.selected(p))
                    .when(matches!(p, Evals | Desktops | Recorder | Http), |b| {
                        b.icon(hig::icon(p.icon(), MUTED, 15.))
                    })
                    .when(matches!(p, Canvases | Artifacts), |b| b.pl(px(12.)))
                    .tooltip(title(v))
                    .on_click(cx.listener(move |s, _, w, cx| s.open_page(p, &id, w, cx))),
            )
        }
        if p == Http && !self.selected(p).is_empty() {
            let bundle = self.hub.data("Collection");
            if bundle["workspace"]["id"] == self.selected(p) {
                nav = nav.child(sidebar_group("Saved requests"));
                for (i, r) in array(bundle, "requests").iter().enumerate() {
                    let request = r.clone();
                    nav = nav.child(
                        side_item(
                            ("http-request", i),
                            format!("{}   {}", field(r, "method"), title(r)),
                            self.hub
                                .tools
                                .form
                                .as_ref()
                                .is_some_and(|f| r["id"] == f.request_id),
                        )
                        .disabled(self.hub.tools.form.is_some())
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.request_form(request.clone(), w, cx)),
                        ),
                    );
                }
                nav = nav.child(
                    link("new-request", "+ New request…", cx, |s, w, cx| {
                        s.request_form(Value::Null, w, cx)
                    })
                    .disabled(self.hub.tools.form.is_some()),
                );
                nav = nav.child(sidebar_group("Workspace settings"));
                for (i, name) in [(1, "Environments"), (2, "History")] {
                    nav = nav.child(
                        side_item(
                            ("http-section", i),
                            name,
                            self.section(p) == i && self.hub.tools.form.is_none(),
                        )
                        .disabled(self.hub.tools.form.is_some())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.hub.tools.pages.section.insert(Http, i);
                            s.choose_tool(Route::Page(Http), w, cx)
                        })),
                    );
                }
                if self
                    .hub
                    .tools
                    .form
                    .as_ref()
                    .is_some_and(|f| matches!(f.title.as_str(), "New request" | "Saved request"))
                {
                    nav = nav.child(link("http-auth", "Authentication", cx, |s, _, _| {
                        if let Some(f) = &mut s.hub.tools.form {
                            f.request_tab = 2
                        }
                    }));
                }
            }
        }
        if p == Desktops {
            nav = nav.child(
                link("add-guest", "+ New Linux desktop…", cx, Self::new_desktop).disabled(
                    self.hub.data("Desktops")["capabilities"]["available"] != true
                        || self.hub.tools.form.is_some(),
                ),
            );
        }
        if p == Desktops && crate::shell::host::managed() {
            nav = nav
                .child(
                    link("add-local-vm", "Install from ISO…", cx, |s, _, cx| {
                        s.machine_command("vm-install", cx)
                    })
                    .disabled(self.desktop.local_machines["available"] != true),
                )
                .child(link("manage-vms", "Manage local VMs…", cx, |s, _, cx| {
                    s.machine_command("virtual-machines", cx)
                }));
        }
        if p == Desktops && !self.selected(p).is_empty() {
            let v = self.hub.data("Desktop");
            if v["id"] == self.selected(p) {
                nav = nav.child(sidebar_group("Snapshots"));
                let root = format!("desktops/{}/snapshots", self.selected(p));
                for (i, snap) in array(v, "snapshots").iter().enumerate() {
                    let sid = field(snap, "id");
                    if !valid(sid) {
                        continue;
                    }
                    let path = format!("{root}/{sid}/restore");
                    let prompt = format!(
                        "Replace the current state of {} with snapshot {}?",
                        title(v),
                        title(snap)
                    );
                    nav = nav.child(
                        side_item(("desktop-snap", i), title(snap), false)
                            .icon(hig::icon(Glyph::Clock, MUTED, 16.))
                            .tooltip("Restore snapshot…")
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.ask(prompt.clone(), Method::POST, path.clone(), None, cx)
                            })),
                    );
                }
                nav = nav.child(
                    link("add-snapshot", "+ New snapshot…", cx, move |s, w, cx| {
                        studios::s_form(s, w, cx, "New snapshot", &root, "Name", "name")
                    })
                    .disabled(self.hub.tools.form.is_some()),
                );
            }
        }
        if p == Evals {
            if !self.selected(p).is_empty() {
                nav = nav.child(sidebar_group("Recent runs"));
                for (i, r) in self
                    .hub
                    .rows("Evaluations", "runs")
                    .iter()
                    .filter(|r| r["suite_id"] == self.selected(p))
                    .take(6)
                    .enumerate()
                {
                    let rid = string(r, "id");
                    nav = nav.child(
                        side_item(("recent-run", i), string(r, "label"), self.sub(p) == rid)
                            .icon(hig::icon(Glyph::Clock, MUTED, 15.))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.hub.tools.pages.sub.insert(Evals, rid.clone());
                                s.hub.tools.pages.section.insert(Evals, 1);
                                s.choose_tool(Route::Page(Evals), w, cx)
                            })),
                    );
                }
            }
            nav = nav.child(link(
                "sidebar-new-suite",
                "+ New suite…",
                cx,
                |s, w, cx| s.eval_form(Value::Null, w, cx),
            ));
        }
        nav
    }
    fn index_cards(&self, p: Destination, cx: &Cx) -> Div {
        let mut d = stack().gap_2();
        let filter = self
            .hub
            .tools
            .pages
            .filters
            .get(&p)
            .map(|input| {
                vesper_client_knowledge::core::types::fold_diacritics_lower(
                    input.read(cx).value().trim(),
                )
            })
            .unwrap_or_default();
        let mut rows = self
            .entries(p)
            .iter()
            .filter(|v| self.visible_entry(p, v))
            .filter(|v| matches_document_filter(v, &filter))
            .peekable();
        if rows.peek().is_none() && !self.hub.data(p.index().0).is_null() {
            d = d.child(
                card()
                    .items_center()
                    .py_5()
                    .child(hig::tile(p.icon(), BLUE, 40.))
                    .child(label(match p {
                        _ if !filter.is_empty() => "No matching results",
                        Artifacts => "No artifacts yet",
                        Canvases => "Create a canvas or open one from a chat.",
                        Scheduled => "No tasks in this view",
                        Learn => "No modules yet",
                        Http => "No workspaces yet",
                        Evals => "No suites yet",
                        _ => "No items to show",
                    })),
            )
        }
        for (i, v) in rows.enumerate() {
            let id = string(v, "id");
            let summary = [
                "summary",
                "description",
                "goal",
                "chat_title",
                "build_note",
                "instructions",
            ]
            .iter()
            .map(|k| field(v, k))
            .find(|s| !s.is_empty())
            .unwrap_or("");
            let state = ["state", "status", "kind", "type"]
                .iter()
                .map(|k| field(v, k))
                .find(|s| !s.is_empty())
                .unwrap_or("");
            let state = match (p, state) {
                (Canvases, "text") => "Markdown",
                (Canvases, "svg") => "SVG",
                (Canvases, "deck") => "Slides",
                (Canvases, "design") => "Design",
                (Artifacts, "adr") => "ADR",
                (Artifacts, "prd") => "PRD",
                (Artifacts, "spec") => "Spec",
                (Artifacts, "mockup") => "Mockup",
                (Artifacts, "design") => "Design",
                (Artifacts, "report") => "Report",
                _ => state,
            };
            let mut c = card().child(
                row()
                    .child(hig::tile(
                        p.icon(),
                        if matches!(p, Learn | Canvases | Slides | Designs | Sheets) {
                            hig::VIOLET
                        } else {
                            BLUE
                        },
                        32.,
                    ))
                    .child(
                        label(title(v))
                            .text_size(rems(15. / 16.))
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .when(!state.is_empty(), |r| r.child(status(state)))
                    .when(p == Scheduled, |r| {
                        r.child(status(if v["enabled"] == true {
                            "enabled"
                        } else {
                            "paused"
                        }))
                    }),
            );
            if !summary.is_empty() {
                c = c.child(muted(summary.to_owned()).truncate())
            }
            if p == Artifacts && !field(v, "display_id").is_empty() {
                c = c.child(muted(string(v, "display_id")));
            }
            if p == Learn {
                let total = n(v, "lessons");
                if total > 0 {
                    c = c.child(hig::meter(n(v, "complete") as f32 / total as f32, GREEN));
                }
                c = c.child(muted(format!(
                    "{} of {} lessons complete",
                    n(v, "complete"),
                    n(v, "lessons")
                )))
            }
            if p == Scheduled {
                let mut info = vec![
                    string(v, "frequency"),
                    format!("{} {}", field(v, "at_time"), field(v, "timezone"))
                        .trim()
                        .to_owned(),
                ];
                let next = when(v, "next_run_at");
                if !next.is_empty() && v["enabled"] == true {
                    info.push(format!("Next {next}"));
                }
                info.retain(|s| !s.is_empty());
                if !info.is_empty() {
                    c = c.child(muted(info.join("  ·  ")));
                }
            }
            if v["updated_at"].is_string() {
                c = c.child(muted(when(v, "updated_at")))
            }
            d = d.child(
                c.id(("open", i))
                    .debug_selector(move || format!("{}-item-{i}", p.slug()))
                    .role(Role::Button)
                    .tab_index(0)
                    .aria_label(title(v))
                    .focus(|v| v.border_color(rgb(BLUE)))
                    .cursor_pointer()
                    .hover(|d| d.border_color(rgb(BLUE)))
                    .on_click(cx.listener(move |s, _, w, cx| s.open_page(p, &id, w, cx))),
            )
        }
        d
    }
    fn page_heading(&self, p: Destination, cx: &Cx) -> Div {
        let title = if p == Scheduled {
            "Scheduled tasks"
        } else {
            p.name()
        };
        row()
            .flex_1()
            .child(heading(title))
            .child(self.tool_actions(Route::Page(p), cx))
    }
    pub(super) fn page_screen(&self, p: Destination, width: f32, cx: &mut Cx) -> Div {
        let selected_id = self.selected(p);
        if p == Clusters {
            return self.cluster_screen(width, cx);
        }
        let studio_full_bleed = matches!(p, Slides | Designs)
            && !selected_id.is_empty()
            && !self
                .hub
                .tools
                .pages
                .incoming
                .contains_key(&(p, selected_id.to_owned()))
            && self
                .hub
                .tools
                .pages
                .document
                .as_ref()
                .is_some_and(|d| d.id == selected_id && d.kind == p);
        if studio_full_bleed {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .child(self.document_page(p, width, cx));
        }
        let sheet_full_bleed = p == Sheets
            && !selected_id.is_empty()
            && self.hub.data("Workbook")["workbook"]["id"].as_str() == Some(selected_id);
        if sheet_full_bleed {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .child(self.spreadsheets_page(width, cx));
        }
        let mut d = stack().gap_3().w_full().max_w(px(1080.));
        if !selected_id.is_empty() && !matches!(p, Evals | Scheduled | Desktops) {
            d = d.child(
                row()
                    .child(link(
                        "back-index",
                        format!("‹ {}", p.name()),
                        cx,
                        move |s, w, cx| s.open_page(p, "", w, cx),
                    ))
                    .child(div().flex_1())
                    .child(self.tool_actions(Route::Page(p), cx)),
            )
        } else if p == Recorder && self.hub.tools.pages.pending_audio.is_none() {
            d = d.child(self.page_heading(p, cx).flex_none().w_full());
        }
        let content = match p {
            Scheduled => self.schedules(cx),
            Calendar => self.calendar_page(width, cx),
            Reports => self.report_page(cx),
            Learn => self.learn_page(cx),
            Evals => self.evals_page(cx),
            Recorder => self.record_page(cx),
            Http => self.http_page(cx),
            Clusters => unreachable!(),
            Desktops => self.desktops_page(width, cx),
            Sheets => self.spreadsheets_page(width, cx),
            _ => self.document_page(p, width, cx),
        };
        body(
            SharedString::from(format!("{}-{}-{}", p.name(), selected_id, self.section(p))),
            stack().items_center().child(d.child(content)),
        )
    }
}
#[cfg(feature = "snapshots")]
impl Workspace {
    pub(super) fn page_fixture(&mut self, p: Destination) {
        if std::env::var_os("VESPER_GPUI_EMPTY").is_some() {
            return;
        }
        if matches!(p, Slides | Designs) {
            self.document_fixture(p);
            return;
        }
        if std::env::var_os("VESPER_GPUI_DETAIL").is_some() {
            if p == Sheets {
                self.set_page_id(Sheets, "fixture");
                let sheet = json!({
                    "id": "sheet-1",
                    "name": "Q4 Budget",
                    "cells": {
                        "A1": {"raw": "Category", "format": {"bold": true}},
                        "B1": {"raw": "Planned", "format": {"bold": true}},
                        "C1": {"raw": "Actual", "format": {"bold": true}},
                        "A2": {"raw": "Infrastructure"},
                        "B2": {"raw": "4200", "format": {"kind": "currency"}},
                        "C2": {"raw": "3890", "format": {"kind": "currency"}},
                        "A3": {"raw": "Design tools"},
                        "B3": {"raw": "1200", "format": {"kind": "currency"}},
                        "C3": {"raw": "1180", "format": {"kind": "currency"}},
                        "A4": {"raw": "Total", "format": {"bold": true}},
                        "B4": {"raw": "=SUM(B2:B3)", "format": {"bold": true, "kind": "currency"}},
                        "C4": {"raw": "=SUM(C2:C3)", "format": {"bold": true, "kind": "currency"}}
                    }
                });
                let eval = json!({
                    "id": "sheet-1",
                    "name": "Q4 Budget",
                    "cells": {
                        "A1": {"display": "Category"},
                        "B1": {"display": "Planned"},
                        "C1": {"display": "Actual"},
                        "A2": {"display": "Infrastructure"},
                        "B2": {"display": "$4,200"},
                        "C2": {"display": "$3,890"},
                        "A3": {"display": "Design tools"},
                        "B3": {"display": "$1,200"},
                        "C3": {"display": "$1,180"},
                        "A4": {"display": "Total"},
                        "B4": {"display": "$5,400"},
                        "C4": {"display": "$5,070"}
                    }
                });
                self.hub.data.insert(
                    "Sheets",
                    json!({"workbooks":[{"id":"fixture","title":"Q4 Budget","version":3}]}),
                );
                self.hub.data.insert(
                    "Workbook",
                    json!({
                        "workbook": {"id":"fixture","title":"Q4 Budget","version":3,"sheets":[sheet]},
                        "evaluated": {"sheets":[eval]},
                        "proposals": []
                    }),
                );
                return;
            }
            if p == Learn {
                self.set_page_id(Learn, "course");
                self.hub.data.insert("Course",json!({"summary":{"id":"course","topic":"Color and contrast","state":"ready","studyable":true},"goal":"Improve readability","chat_id":"study-chat",
            "lessons":[{"key":"contrast","title":"Contrast","minutes":12,"progress":"new","shaky_prereqs":["Luminance"],"objectives":["Read a contrast ratio"],"body":[{"kind":"paragraph","text":"Check both appearances.","sources":[7]}],
            "checks":[{"kind":"short","id":"check","ungraded_attempt_id":"trial","attempts":1,"ungraded_response":["The contrast can change in dark mode."],"prompt":"Why check both appearances?","reveal":{"rubric":"Should discuss foreground contrast in both modes.","explanation":"Contrast depends on the pair."}}]}],
            "sources":[{"n":7,"title":"Text contrast","url":"https://example.org/contrast"},{"n":13,"title":"Unrelated lesson","url":"https://example.org/size"}]}));
                return;
            }
            if p == Calendar {
                self.hub.tools.pages.section.insert(Calendar, 2);
                self.hub.data.insert("Calendar proposals",json!({"proposals":[
                {"id":"1b63c8a0-4567-40b4-b42d-52e017d59093","status":"pending","kind":"delete_event","target":{"title":"Client review","calendar_name":"Work","start_at":"2026-12-17T17:00:00Z","end_at":"2026-12-17T18:00:00Z"},"payload_json":{"event_id":"6832d758-4ae6-48bd-9a28-6303ee3a44bc"},"reason":"The customer asked to reschedule."},
                {"id":"76719460-45af-4010-a761-e937ff1f1b64","status":"approved","kind":"create_event","payload_json":{"title":"Release review","start_at":"2026-12-17T17:00:00Z","end_at":"2026-12-17T18:00:00Z","location":"Studio"},"reason":"Discuss launch readiness."},
                {"id":"3c2145fc-632d-43c0-bd2c-e152200a59bd","status":"pending","kind":"create_reminder","payload_json":{"title":"Call the designer","due_at":"2026-12-17T17:00:00Z","list_name":"Work"},"reason":"Follow up."}
            ]}));
                return;
            }

            if p == Recorder {
                self.set_page_id(Recorder, "one");
                self.hub.tools.pages.playback = Some(recorder::playback::sample().0);
                self.hub.data.insert("Recording",json!({"id":"one","title":"Weekly team sync","audio_size":8192,"status":"ready","segments":[{"speaker":"Maya","text":"How does the release look?","start_ms":0,"end_ms":9000},{"speaker":"Judy","text":"Ready for design review.","start_ms":10000,"end_ms":16000}]}));
                return;
            }
        }
        let (key, _, list) = p.index();
        let row = json!({"id":"fixture","title":"Release planning","name":"Release planning","topic":"Release planning","instructions":"Summarize changes and open questions.","frequency":"daily","at_time":"09:00","timezone":"UTC","enabled":true,"kind":"prompt","state":"ready","description":"Review the latest work and decide what comes next."});
        let v = match p {
            Reports => {
                let days=(0..7).map(|i|{
                 let a=[750000,1400000,500000,950000,2300000,1600000,680000][i];
                 let b=[330000,450000,1230000,700000,920000,1800000,970000][i];
                 let series=json!([{"key":"Judy","cost_micros":a},{"key":"Iris","cost_micros":b}]);
                 json!({"date":format!("2026-12-{:02}",i+9),"runs":4,"cost_micros":a+b,"agents":series,"models":[{"key":"Assistant","cost_micros":a+b}]})
                }).collect::<Vec<_>>();
                json!({"days":days,"total":{"runs":28,"tokens":215000,"cost_micros":14580000},"agents":[{"key":"Judy","label":"Judy","runs":15,"cost_micros":8180000},{"key":"Iris","label":"Iris","runs":13,"cost_micros":6400000}],"models":[{"label":"Assistant","runs":28,"cost_micros":14580000}]})
            }
            Calendar => {
                json!({"events":[{"id":"one","title":"Design review","start_at":"2026-12-16T17:30:00Z","end_at":"2026-12-16T18:30:00Z","location":"Studio"},{"id":"two","title":"Weekly planning","start_at":"2026-12-16T19:00:00Z","end_at":"2026-12-16T20:00:00Z"}]})
            }
            Desktops => {
                self.desktop.local_machines = json!({"available":true,"machines":[
                    {"id":"local1","name":"Ubuntu 24.04","distribution":"Ubuntu","os":"Linux","state":"Running","cpus":4,"memory_mb":8192},
                    {"id":"local2","name":"Fedora Workstation","distribution":"Fedora","os":"Linux","state":"Suspended","cpus":4,"memory_mb":8192}
                ]});
                json!({"capabilities":{"available":true,"note":"Linux desktops available"},"desktops":[
                    {"id":"one","name":"Design studio","os":"linux","state":"running","cpus":2,"memory_mb":4096},
                    {"id":"two","name":"Build machine","os":"linux","state":"stopped","default_mode":"terminal","cpus":4,"memory_mb":8192}
                ]})
            }
            Clusters => {
                self.sample_releases();
                clusters::sample_snapshot()
            }
            Recorder => {
                json!({"recordings":[{"id":"one","title":"Weekly team sync","status":"ready","summary":"Review the latest milestones and choose the next release date."}]})
            }
            Learn => {
                json!([{"id":"fixture","topic":"Color and contrast","lessons":7,"complete":3,"goal":"Build an accessible color system for a desktop app.","state":"ready"}])
            }
            _ => json!({(list):[row]}),
        };
        self.hub.data.insert(key, v);
    }
}

fn matches_document_filter(v: &Value, filter: &str) -> bool {
    filter.is_empty()
        || [
            "title",
            "summary",
            "type",
            "display_id",
            "kind",
            "chat_title",
        ]
        .iter()
        .any(|key| vesper_client_knowledge::core::types::contains_folded(field(v, key), filter))
}

fn visible_destination_links() -> Vec<(Option<&'static str>, Destination)> {
    let mut out = Vec::new();
    let mut active_group = None;
    for &p in Destination::ALL {
        let next_group = match p {
            Scheduled | Reports | Recorder | Learn => Some("Personal"),
            Evals | Http | Clusters | Desktops => Some("Developer"),
            Calendar => None,
            Artifacts | Canvases | Slides | Designs | Sheets => continue,
        };
        let header = if next_group.is_some() && next_group != active_group {
            active_group = next_group;
            next_group
        } else {
            None
        };
        out.push((header, p));
    }
    out
}

#[cfg(test)]
mod destination_link_tests {
    use super::*;

    #[core::prelude::v1::test]
    fn tool_page_links_leave_documents_to_home_and_knowledge() {
        let links = visible_destination_links();
        assert!(
            !links
                .iter()
                .any(|(_, p)| matches!(p, Artifacts | Canvases | Slides | Designs | Sheets)),
            "documents have dedicated shortcuts"
        );
        assert_eq!(links[0], (None, Calendar));
        assert_eq!(links[1], (Some("Personal"), Scheduled));
        assert!(links.contains(&(Some("Developer"), Evals)));
        assert!(links.iter().any(|(_, p)| *p == Learn));
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn opening_inspector_during_navigation_never_attaches_previous_chat(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for kind in [Designs, Slides, Canvases] {
        let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = sent.clone();
        let mut view = None;
        let handle = cx.open_window(size(px(1280.), px(825.)), |w, cx| {
            let client = crate::live::documents_fixture_result(
                cx,
                move |method, path, body| {
                    if method == Method::POST && path.ends_with("/messages") {
                        log.borrow_mut().push((path.to_string(), body));
                    }
                    Ok(match path {
                        "/api/v1/designs/failed" | "/api/v1/canvases/failed" => {
                            return Err("offline");
                        }
                        "/api/v1/designs/unlinked" | "/api/v1/canvases/unlinked" => {
                            json!({"id":"unlinked","title":"Scratch"})
                        }

                        "/api/v1/designs/a" | "/api/v1/canvases/a" => {
                            json!({"id":"a","title":"Design A","chat_id":"chat-a","seq":1})
                        }
                        "/api/v1/designs/b" | "/api/v1/canvases/b" => {
                            json!({"id":"b","title":"Design B","chat_id":"chat-b","seq":1})
                        }
                        "/api/v1/designs" => {
                            json!({"designs":[{"id":"a","title":"A"},{"id":"b","title":"B"}]})
                        }
                        p if p.ends_with("/versions") => json!({"versions":[{"seq":1}]}),
                        p if p.ends_with("/versions/1") => {
                            json!({"seq":1,"body":"{\"v\":1,\"pages\":[]}"})
                        }
                        _ => json!({"chats":[],"messages":[],"has_more":false}),
                    })
                },
                |_| vec![],
            );
            let ws = cx.new(|cx| Workspace::new(w, cx));
            ws.update(cx, |s, cx| {
                s.client = Some(client);
                s.hub.appearance.still = true;
                s.open_page(kind, "a", w, cx);
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let ws = view.unwrap();
        let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                assert_eq!(
                    s.hub
                        .data(if kind == Designs { "Design" } else { "Canvas" })["id"],
                    "a"
                );
                s.open_page(kind, "b", w, cx);
                s.toggle_doc_inspector(w, cx);
                assert!(s.document_dock_host().is_none());
                s.submit_document_dock_chat(Some("Too soon".into()), w, cx);
            })
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                assert_eq!(s.doc_chat.active_chat_id.as_deref(), Some("chat-b"));
                s.submit_document_dock_chat(Some("For B".into()), w, cx);
            })
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.select_dock_chat(false, "manual-b".into(), w, cx);
                s.sync_document_dock_chat(None, w, cx);
                assert_eq!(s.doc_chat.active_chat_id.as_deref(), Some("manual-b"));
                s.open_page(kind, "a", w, cx);
                s.open_page(kind, "unlinked", w, cx);
                s.submit_document_dock_chat(Some("Too fast".into()), w, cx);
            })
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                assert!(s.document_dock_host().is_some());
                assert!(s.doc_chat.active_chat_id.is_none());
                s.open_page(kind, "failed", w, cx);
            })
        });
        ui.run_until_parked();
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                assert!(s.document_dock_host().is_none());
                s.submit_document_dock_chat(Some("No document".into()), w, cx);
            })
        });
        ui.run_until_parked();
        let sent = sent.borrow();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "/api/v1/chats/chat-b/messages");
        assert_eq!(sent[0].1["context_refs"][0]["id"], "b");
    }
}
