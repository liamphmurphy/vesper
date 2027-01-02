use super::*;
use crate::shell::style as hig;
use vesper_client_knowledge::core::{
    bases::{
        self as logic, KnowledgeBaseColumnWire as Column, KnowledgeBaseQueryResultWire as Table,
        KnowledgeBaseRowWire as Record, KnowledgeBaseSortWire as Sort,
    },
    types::normalize_folder_path,
};

#[derive(Clone)]
struct PageDrag {
    id: String,
    ticket: u64,
    title: String,
}
impl Render for PageDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded_md()
            .bg(rgb(SURFACE))
            .p_2()
            .child(self.title.clone())
    }
}
enum Source {
    Saved(String),
    Query(Value),
}

impl Source {
    fn request(&self) -> (Method, String, Option<Value>) {
        match self {
            Self::Saved(id) => (
                Method::GET,
                format!(
                    "/api/v1{}",
                    logic::build_base_path("base_rows", Some(id)).unwrap()
                ),
                None,
            ),
            Self::Query(spec) => (
                Method::POST,
                format!("{API}/bases/query"),
                Some(json!({"spec":spec})),
            ),
        }
    }
}

pub(super) struct Bases {
    folder: Entity<InputState>,
    query: Entity<InputState>,
    name: Entity<InputState>,
    value: Entity<InputState>,
    layout: Option<String>,
    group: Option<String>,
    source: Option<Source>,
    table: Option<Table>,
    sort: Option<Sort>,
    editing: Option<(String, usize)>,
    ticket: u64,
    loading: bool,
}

impl Bases {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            folder: field(
                "Folder (all notes if blank)",
                w,
                cx,
                Some(Workspace::home_query),
            ),
            query: field("Search text", w, cx, Some(Workspace::home_query)),
            name: field("Base name", w, cx, Some(Workspace::home_save_base)),
            value: field("Property value", w, cx, Some(Workspace::home_save_cell)),
            layout: None,
            group: None,
            source: None,
            table: None,
            sort: None,
            editing: None,
            ticket: 0,
            loading: false,
        }
    }

    pub(super) fn close(&mut self) {
        self.ticket += 1;
        self.loading = false;
        self.table = None;
        self.layout = None;
        self.group = None;
        self.source = None;
        self.sort = None;
        self.editing = None;
    }

    fn cell(&self) -> Option<(&Record, &Column)> {
        let table = self.table.as_ref()?;
        let (id, i) = self.editing.as_ref()?;
        let record = table.rows.iter().find(|r| r.id == *id)?;
        Some((record, table.columns.get(*i)?))
    }
}

fn read_table(value: Value) -> Result<Table, &'static str> {
    let Some(rows) = value["rows"].as_array() else {
        return Err("Missing Base results.");
    };
    if !value["columns"].is_array() {
        return Err("Missing Base columns.");
    }
    // The shared DTO defaults absent properties to an empty map. Never let a
    // partial server response silently turn an edit into a property deletion.
    if rows
        .iter()
        .any(|r| !r["properties"].is_object() || !r["kind"].is_string())
    {
        return Err("Incomplete Base rows. Refresh to try again.");
    }
    serde_json::from_value(value).map_err(|_| "Couldn’t read the Base table.")
}

fn editable(record: &Record, col: &Column) -> bool {
    if record.kind != "document"
        || !valid(&record.id)
        || !record.version_id.as_deref().is_some_and(valid)
        || !logic::is_editable_column(col)
        || col.hidden == Some(true)
        || col.formula.is_some()
        || record.computed.contains_key(&col.key)
        || col.key.is_empty()
        || col.key.trim() != col.key
        || matches!(
            col.key.as_str(),
            "tags" | "aliases" | "zettel_id" | "id" | "version_id"
        )
    {
        return false;
    }
    let old = record.properties.get(&col.key);
    match col.r#type.as_str() {
        "text" | "select" | "date" => {
            old.is_none_or(|v| v.as_str().is_some_and(|s| !s.contains(['\r', '\n'])))
        }
        "number" => old.is_none_or(Value::is_number),
        "checkbox" | "bool" | "boolean" => old.is_none_or(Value::is_boolean),
        _ => false,
    }
}

// PATCH /bases/cells has no compare-and-swap field. Query rows carry the full property
// map and version, so PUT only that map with the version the person actually saw.
fn edit_body(record: &Record, col: &Column, raw: &str) -> Result<Value, &'static str> {
    if !editable(record, col) {
        return Err("This property is read-only.");
    }
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Enter a value. Clearing properties is available in the page editor.");
    }
    let value = match col.r#type.as_str() {
        "number" => logic::parse_edit_value(raw, "number")
            .filter(Value::is_number)
            .ok_or("Enter a finite number.")?,
        "checkbox" | "bool" | "boolean" => match raw.to_ascii_lowercase().as_str() {
            "true" | "false" => Value::Bool(raw.eq_ignore_ascii_case("true")),
            _ => return Err("Enter true or false."),
        },
        "date" if raw.parse::<jiff::civil::Date>().is_err() || !kn::is_iso_date(raw) => {
            return Err("Use YYYY-MM-DD.");
        }
        _ => Value::String(raw.into()),
    };
    if record.properties.get(&col.key) == Some(&value) {
        return Err("The value hasn’t changed.");
    }
    let mut properties = record.properties.clone();
    properties.insert(col.key.clone(), value);
    Ok(
        json!({"base_version_id":record.version_id,"properties":properties,"note":"Updated property from Base"}),
    )
}

fn width(c: &Column) -> f32 {
    c.width
        .unwrap_or(if c.key == "title" { 240 } else { 155 })
        .clamp(90, 380) as f32
}

impl Workspace {
    pub(in crate::shell::knowledge) fn open_bases(
        &mut self,
        all: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let h = &mut self.knowledge.home;
        h.navigate(Pane::Bases, w, cx);
        if all {
            h.bases.folder.update(cx, |s, cx| s.set_value("", w, cx));
            h.bases.query.update(cx, |s, cx| s.set_value("", w, cx));
            self.home_query(w, cx);
        }
    }

    pub(in crate::shell::knowledge) fn open_saved_base(
        &mut self,
        id: String,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let h = &mut self.knowledge.home;
        h.navigate(Pane::Table, w, cx);
        h.bases.source = Some(Source::Saved(id));
        self.home_run_base(w, cx);
    }
    fn home_query(&mut self, w: &mut Window, cx: &mut Cx) {
        let h = &mut self.knowledge.home;
        let folder = normalize_folder_path(h.bases.folder.read(cx).value().trim());
        let query = h.bases.query.read(cx).value();
        let spec = json!({"view":"table","folder":folder,"text":query.trim(),"limit":500});
        h.navigate(Pane::Table, w, cx);
        h.bases.source = Some(Source::Query(spec));
        self.home_run_base(w, cx);
    }

    fn home_run_base(&mut self, w: &mut Window, cx: &mut Cx) {
        let h = &mut self.knowledge.home;
        let b = &mut h.bases;
        let Some(source) = &b.source else {
            return;
        };
        let (method, path, body) = source.request();
        h.error = None;
        b.loading = true;
        b.editing = None;
        b.table = None;
        b.ticket += 1;
        let ticket = b.ticket;
        self.note_request(method, path, body, w, cx, move |ws, result, _, _| {
            let h = &mut ws.knowledge.home;
            let b = &mut h.bases;
            if ticket != b.ticket {
                return;
            }
            b.loading = false;
            match result.and_then(read_table) {
                Ok(table) => b.table = Some(table),
                Err(e) => h.error = Some(e.into()),
            }
        });
        cx.notify();
    }

    fn home_save_base(&mut self, w: &mut Window, cx: &mut Cx) {
        let h = &mut self.knowledge.home;
        let b = &h.bases;
        let Some(table) = &b.table else {
            return;
        };
        let name = b.name.read(cx).value();
        if name.trim().is_empty() || h.writing || b.table.is_none() || b.editing.is_some() {
            return;
        }
        let mut spec = match &b.source {
            Some(Source::Query(spec)) => spec.clone(),
            _ => json!(table.spec),
        };
        let layout = b
            .layout
            .as_deref()
            .or(table.spec.view.as_deref())
            .unwrap_or(&table.view_type);
        spec["view"] = json!(layout);
        if layout == "board" {
            spec["group_by"] = json!(
                b.group
                    .clone()
                    .or_else(|| table.spec.group_by.clone())
                    .or_else(|| logic::group_by_options(table).into_iter().next())
                    .unwrap_or_else(|| "status".into())
            );
        }
        if let Some(sort) = &b.sort {
            spec["sort"] = json!([sort]);
        }
        let body =
            json!({"name":name.trim(),"folder":spec["folder"],"view_type":layout,"spec":spec});
        h.writing = true;
        h.error = None;
        let ticket = b.ticket;
        self.note_request(
            Method::POST,
            format!("{API}/bases"),
            Some(body),
            w,
            cx,
            move |ws, res, w, cx| {
                let h = &mut ws.knowledge.home;
                h.writing = false;
                match res.and_then(|v| {
                    serde_json::from_value::<data::SavedBase>(v).map_err(|_| "Missing saved Base.")
                }) {
                    Ok(base) => {
                        if h.bases.ticket == ticket {
                            h.bases.name.update(cx, |s, cx| s.set_value("", w, cx));
                            h.bases.source = Some(Source::Saved(base.id.clone()));
                            h.notice = Some("Base saved".into());
                            ws.home_run_base(w, cx);
                        }
                        ws.home_load(w, cx);
                    }
                    Err(e) => h.error = Some(e.into()),
                }
            },
        );
    }

    fn home_save_cell(&mut self, w: &mut Window, cx: &mut Cx) {
        let h = &mut self.knowledge.home;
        if h.writing {
            return;
        }
        let b = &h.bases;
        let Some((record, col)) = b.cell() else {
            return;
        };
        let body = match edit_body(record, col, &b.value.read(cx).value()) {
            Ok(body) => body,
            Err(e) => {
                h.error = Some(e.into());
                return;
            }
        };
        h.writing = true;
        h.error = None;
        let ticket = b.ticket;
        let id = record.id.clone();
        self.note_request(
            Method::PUT,
            format!("{API}/pages/{id}"),
            Some(body),
            w,
            cx,
            move |ws, result, w, cx| {
                let h = &mut ws.knowledge.home;
                h.writing = false;
                match result.and_then(|page| check_page(page, Some(&id))) {
                    Ok(_) => {
                        if h.bases.ticket == ticket {
                            h.notice = Some("Property saved".into());
                            ws.home_run_base(w, cx);
                        }
                        ws.refresh_explorer(w, cx);
                        ws.home_load(w, cx);
                    }
                    Err(e) => {
                        h.error = Some(format!("{e} Refresh the table to check for newer changes."))
                    }
                }
            },
        );
    }

    pub(super) fn home_bases(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        let b = &h.bases;
        let mut page = stack()
            .gap(px(20.))
            .child(
                row()
                    .justify_between()
                    .child(heading("Bases"))
                    .child(go("bases-home", "Home", Pane::Home, cx).icon(Glyph::ArrowLeft)),
            )
            .child(
                stack().child(section("NEW TABLE")).child(
                    row()
                        .flex_wrap()
                        .child(input(&b.folder, false).min_w(px(150.)))
                        .child(input(&b.query, false).min_w(px(120.)))
                        .child(action("bases-query", "Run query", cx, Self::home_query).primary()),
                ),
            )
            .child(section("SAVED BASES"));
        if h.vault.bases.is_empty() {
            page = page.child(muted(if h.loading > 0 {
                "Loading Bases…"
            } else {
                "Run a query above to save your first Base."
            }));
        }
        for base in &h.vault.bases {
            let id = base.id.clone();
            let folder = if base.folder.is_empty() {
                "All notes"
            } else {
                &base.folder
            };
            page = page.child(
                card()
                    .id(format!("base-{id}"))
                    .flex()
                    .items_center()
                    .p_3()
                    .gap_3()
                    .cursor_pointer()
                    .hover(|v| v.bg(rgb(HOVER)))
                    .child(
                        Icon::new(Glyph::Table)
                            .size(px(16.))
                            .text_color(rgb(ACCENT)),
                    )
                    .child(
                        stack()
                            .flex_1()
                            .gap_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(base.name.clone()),
                            )
                            .child(
                                muted(if base.description.is_empty() {
                                    folder.to_owned()
                                } else {
                                    format!("{folder} · {}", base.description)
                                })
                                .truncate(),
                            ),
                    )
                    .child(Glyph::ChevronRight)
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.open_saved_base(id.clone(), w, cx);
                    })),
            );
        }
        page
    }

    // Keep the active cell visible when editing a row far below the first screen.
    pub(super) fn home_cell_editor(&self, cx: &mut Cx) -> Option<Div> {
        let h = &self.knowledge.home;
        let b = &h.bases;
        let (record, col) = b.cell()?;
        Some(
            div().flex_shrink_0().px_4().pt_2().child(
                card().p_3().child(
                    stack()
                        .child(section(format!(
                            "{} · {} ({})",
                            record.title, col.label, col.r#type
                        )))
                        .child(
                            row()
                                .child(input(&b.value, h.writing))
                                .child(
                                    action("base-save-cell", "Save", cx, Self::home_save_cell)
                                        .primary()
                                        .disabled(h.writing),
                                )
                                .child(
                                    action("base-cancel", "Cancel", cx, |ws, _, _| {
                                        ws.knowledge.home.bases.editing = None;
                                        ws.knowledge.home.error = None;
                                    })
                                    .disabled(h.writing),
                                ),
                        ),
                ),
            ),
        )
    }

    pub(super) fn home_table(&self, cx: &mut Cx) -> Div {
        let h = &self.knowledge.home;
        let b = &h.bases;
        let title = b
            .table
            .as_ref()
            .and_then(|t| t.name.clone())
            .unwrap_or_else(|| "Table".into());
        let mut page = stack().gap(px(12.)).child(
            row()
                .child(
                    go("back-bases", "Bases", Pane::Bases, cx)
                        .icon(Glyph::ArrowLeft)
                        .disabled(h.writing),
                )
                .child(heading(title).truncate().flex_1())
                .child(
                    action("base-reload", "Refresh", cx, Self::home_run_base)
                        .icon(Glyph::RefreshCw)
                        .disabled(h.writing || b.loading),
                ),
        );
        let Some(table) = &b.table else {
            return page.child(muted(if b.loading {
                "Running query…"
            } else {
                "No results available. Try refreshing."
            }));
        };
        let layout = b
            .layout
            .as_deref()
            .or(table.spec.view.as_deref())
            .unwrap_or(&table.view_type);
        let mut modes = style::segmented_bar().flex_wrap();
        for (mode, name) in [
            ("table", "Table"),
            ("board", "Board"),
            ("gallery", "Gallery"),
        ] {
            modes = modes.child(
                style::segmented_item(mode, name, mode == layout)
                    .disabled(b.editing.is_some() || h.writing)
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.knowledge.home.bases.layout = Some(mode.into());
                        cx.notify()
                    })),
            );
        }
        page = page.child(modes);
        if matches!(b.source, Some(Source::Query(_)))
            || b.layout.is_some()
            || b.group.is_some()
            || b.sort.is_some()
        {
            page = page.child(
                row().child(input(&b.name, h.writing)).child(
                    action("base-save", "Save as Base", cx, Self::home_save_base)
                        .primary()
                        .disabled(
                            h.writing
                                || b.editing.is_some()
                                || b.name.read(cx).value().trim().is_empty(),
                        ),
                ),
            );
        }
        let mut rows = logic::filter_rows(&table.rows, &h.filter.read(cx).value());
        if let Some(sort) = &b.sort {
            rows = logic::sort_rows(&rows, sort, &table.columns);
        }
        let count = if table.has_more {
            format!(
                "{} matches · first {} rows loaded",
                rows.len(),
                table.rows.len()
            )
        } else {
            format!("{} rows", rows.len())
        };
        page = page.child(
            row()
                .flex_wrap()
                .child(input(&h.filter, false).min_w(px(130.)))
                .child(muted(count))
                .when_some(table.spec.folder.clone(), |r, f| {
                    r.child(muted(f).truncate())
                }),
        );
        if rows.is_empty() {
            return page.child(muted("No matching rows."));
        }
        let columns: Vec<_> = table
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.hidden != Some(true))
            .collect();
        if matches!(layout, "board" | "gallery") {
            let mut options = logic::group_by_options(table);
            for (_, c) in &columns {
                if matches!(c.r#type.as_str(), "select" | "text")
                    && logic::is_editable_column(c)
                    && !options.contains(&c.key)
                {
                    options.push(c.key.clone())
                }
            }
            let group = b
                .group
                .as_ref()
                .or(table.spec.group_by.as_ref())
                .or(options.first())
                .map(String::as_str)
                .unwrap_or("status");
            let board = layout == "board";
            let mut groups = Vec::<String>::new();
            let group_col = columns.iter().find(|(_, c)| c.key == group).copied();
            let category = |r: &Record| {
                logic::format_value(r.properties.get(group).or_else(|| r.computed.get(group)))
            };
            if board {
                let mut bar = row().flex_wrap().child(muted("Group by"));
                for (i, option) in options.iter().enumerate() {
                    let name = option.clone();
                    bar = bar.child(
                        style::quiet_filter_chip(
                            SharedString::from(format!("group-{i}")),
                            name.clone(),
                            group == option,
                        )
                        .disabled(h.writing || b.editing.is_some())
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.knowledge.home.bases.group = Some(name.clone());
                            cx.notify()
                        })),
                    );
                }
                page = page.child(bar);
                if table.spec.group_by.as_deref() == Some(group) {
                    groups = table.spec.board_columns.clone().unwrap_or_default();
                }
                for r in &table.rows {
                    let key = category(r);
                    if !groups.contains(&key) {
                        groups.push(key)
                    }
                }
            } else {
                groups.push(String::new());
            }
            let mut lanes = row().items_start().gap_3();
            for (i, key) in groups.into_iter().enumerate() {
                let mut lane = div()
                    .flex()
                    .gap_2()
                    .when(board, |v| {
                        v.flex_col()
                            .w(px(238.))
                            .flex_shrink_0()
                            .min_h(px(116.))
                            .bg(rgb(hig::HOVER))
                            .rounded_lg()
                            .p_2()
                            .child(heading(if key.is_empty() {
                                "Ungrouped".into()
                            } else {
                                key.clone()
                            }))
                    })
                    .when(!board, |v| v.flex_wrap().flex_1())
                    .id(("base-lane", i));
                let ticket = b.ticket;
                if board
                    && !key.is_empty()
                    && !h.writing
                    && b.editing.is_none()
                    && let Some((index, c)) = group_col
                    && matches!(c.r#type.as_str(), "select" | "text")
                {
                    let value = key.clone();
                    lane = lane.on_drop(cx.listener(move |ws, d: &PageDrag, w, cx| {
                        let h = &mut ws.knowledge.home;
                        if h.writing
                            || d.ticket != ticket
                            || h.bases.ticket != ticket
                            || h.bases.editing.is_some()
                        {
                            return;
                        }
                        h.bases.editing = Some((d.id.clone(), index));
                        h.bases
                            .value
                            .update(cx, |s, cx| s.set_value(value.clone(), w, cx));
                        ws.home_save_cell(w, cx)
                    }));
                }
                for record in rows
                    .iter()
                    .filter(|r| !board || category(r) == key)
                    .take(h.visible)
                {
                    let id = record.id.clone();
                    let title = record.title.clone();
                    let mut tile = stack()
                        .p_3()
                        .rounded_lg()
                        .gap_2()
                        .border_1()
                        .border_color(rgb(LINE))
                        .bg(rgb(SURFACE))
                        .when(!board, |v| v.w(px(220.)))
                        .child(
                            action(format!("open-{id}"), title.clone(), cx, move |ws, w, cx| {
                                ws.open_note(id.clone(), w, cx)
                            })
                            .ghost(),
                        );
                    for (_, c) in columns
                        .iter()
                        .filter(|(_, c)| c.key != "title" && (!board || c.key != group))
                        .take(4)
                    {
                        let value = logic::format_value(logic::cell_value(record, c).as_ref());
                        if !value.is_empty() {
                            tile = tile.child(muted(format!("{} · {value}", c.label)).truncate())
                        }
                    }
                    lane = lane.child(tile.id(format!("base-card-{}", record.id)).when(
                        board && group_col.is_some_and(|(_, c)| editable(record, c)),
                        |v| {
                            v.on_drag(
                                PageDrag {
                                    id: record.id.clone(),
                                    ticket,
                                    title,
                                },
                                |d, _, _, cx| cx.new(|_| d.clone()),
                            )
                        },
                    ));
                }
                lanes = lanes.child(lane);
            }
            return page
                .child(div().id("base-cards").overflow_x_scroll().child(lanes))
                .when(rows.len() > h.visible, |v| {
                    v.child(action("cards-more", "Show more", cx, |ws, _, cx| {
                        ws.knowledge.home.visible += 50;
                        cx.notify()
                    }))
                });
        }
        let total_width = columns.iter().map(|(_, c)| width(c)).sum::<f32>() + 36.;
        let line = || {
            row()
                .gap_0()
                .w(px(total_width))
                .h(px(34.))
                .border_b_1()
                .border_color(rgb(LINE))
        };
        let mut header = line().bg(rgb(SURFACE)).child(div().w(px(36.)));
        for &(i, col) in &columns {
            let key = col.key.clone();
            let sorted = b.sort.as_ref().filter(|s| s.field == key);
            let arrow = sorted.map_or("", |s| if s.dir == "asc" { " ↑" } else { " ↓" });
            let descending = sorted.is_some_and(|s| s.dir == "asc");
            header = header.child(
                div()
                    .id(("base-col", i))
                    .w(px(width(col)))
                    .px_2()
                    .truncate()
                    .cursor_pointer()
                    .hover(|v| v.text_color(rgb(ACCENT)))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{}{arrow}", col.label))
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.knowledge.home.bases.sort = Some(Sort {
                            field: key.clone(),
                            dir: if descending { "desc" } else { "asc" }.into(),
                        });
                        cx.notify();
                    })),
            );
        }
        let now = Zoned::now();
        let mut grid = stack().gap_0().w(px(total_width)).child(header);
        for record in rows.iter().take(h.visible) {
            let id = record.id.clone();
            let mut line = line().hover(|v| v.bg(rgb(hig::HOVER))).child(
                action(format!("base-open-{id}"), "", cx, move |ws, w, cx| {
                    ws.open_note(id.clone(), w, cx)
                })
                .icon(Glyph::FileText)
                .ghost()
                .w(px(36.))
                .tooltip("Open page")
                .accessibility_label("Open page"),
            );
            for &(i, col) in &columns {
                let id = record.id.clone();
                let value = if col.key == "updated_at" {
                    data::edited(&record.updated_at, &now, false).1
                } else {
                    logic::format_value(logic::cell_value(record, col).as_ref())
                };
                let cell = row()
                    .id(format!("cell-{id}-{i}"))
                    .h_full()
                    .w(px(width(col)))
                    .px_2()
                    .border_l_1()
                    .border_color(rgb(hig::LINE))
                    .child(div().flex_1().truncate().child(if value.is_empty() {
                        "—".into()
                    } else {
                        value.clone()
                    }));
                let cell = if col.key == "title" {
                    cell.cursor_pointer()
                        .text_color(rgb(ACCENT))
                        .on_click(cx.listener(move |ws, _, w, cx| ws.open_note(id.clone(), w, cx)))
                } else if editable(record, col) && !h.writing && b.editing.is_none() {
                    cell.cursor_pointer()
                        .hover(|v| v.bg(rgb(HOVER)))
                        .child(Icon::new(Glyph::Pencil).size(px(10.)).text_color(rgb(DIM)))
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            let h = &mut ws.knowledge.home;
                            h.error = None;
                            h.bases.editing = Some((id.clone(), i));
                            h.bases.value.update(cx, |s, cx| {
                                s.set_value(value.clone(), w, cx);
                                s.focus(w, cx);
                            });
                            cx.notify();
                        }))
                } else {
                    cell.text_color(rgb(MUTED))
                };
                line = line.child(cell);
            }
            grid = grid.child(line);
        }
        page.child(
            div()
                .id("base-horizontal")
                .w_full()
                .overflow_x_scroll()
                .child(grid),
        )
        .when(rows.len() > h.visible, |v| {
            v.child(action("base-more", "Show more", cx, |ws, _, _| {
                ws.knowledge.home.visible += 50
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_requests_use_saved_rows_or_an_explicit_spec() {
        let (_, path, body) = Source::Saved("id/path".into()).request();
        assert_eq!(path, "/api/v1/knowledge/bases/id%2Fpath/rows");
        assert!(body.is_none());
        let spec = json!({"view":"table","folder":"Trips"});
        let (_, path, body) = Source::Query(spec.clone()).request();
        assert_eq!(path, "/api/v1/knowledge/bases/query");
        assert_eq!(body, Some(json!({"spec":spec})));
    }

    #[test]
    fn partial_records_are_never_used_for_full_property_replacement() {
        let mut table =
            json!({"columns":[],"rows":[{"id":"x","kind":"document","version_id":"v1"}]});
        assert!(read_table(table.clone()).is_err());
        table["rows"][0]["properties"] = json!({});
        assert!(read_table(table).is_ok());
    }

    #[test]
    fn cell_edits_are_versioned_and_keep_unrelated_properties_and_text_types() {
        let record: Record = serde_json::from_value(json!({"id":"one","version_id":"v1",
            "properties":{"code":"001","count":3,"tags":["alpha"]}}))
        .unwrap();
        let col = serde_json::from_value(json!({"key":"code","type":"text"})).unwrap();
        let update = edit_body(&record, &col, "002").unwrap();
        assert_eq!(update["base_version_id"], "v1");
        assert_eq!(
            update["properties"],
            json!({"code":"002","count":3,"tags":["alpha"]})
        );
        assert!(update.get("body_md").is_none());
        let col = serde_json::from_value(json!({"key":"count","type":"number"})).unwrap();
        assert!(edit_body(&record, &col, "NaN").is_err());
        assert!(edit_body(&record, &col, "").is_err());
        assert_eq!(
            edit_body(&record, &col, "4").unwrap()["properties"]["count"],
            4
        );
    }

    #[test]
    fn computed_columns_assets_and_versionless_rows_are_read_only() {
        let mut record: Record = serde_json::from_value(json!({"id":"one","version_id":"v1",
            "computed":{"age":4},"properties":{"list":["item"]}}))
        .unwrap();
        for key in [
            "title",
            "age",
            "tags",
            "list",
            "aliases",
            "path",
            "word_count",
        ] {
            let col = serde_json::from_value(json!({"key":key})).unwrap();
            assert!(!editable(&record, &col));
        }
        let col = serde_json::from_value(json!({"key":"status"})).unwrap();
        assert!(editable(&record, &col));
        record.kind = "design".into();
        assert!(!editable(&record, &col));
        record.kind = "document".into();
        record.version_id = None;
        assert!(!editable(&record, &col));
    }
}
