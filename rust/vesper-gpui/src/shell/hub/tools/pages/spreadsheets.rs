//! Native GPUI Sheets Workbook Editor (`/sheets/:id`, `/apps/sheets/:id`, and Knowledge
//! Sheet pages), backed by `/api/v1/sheets/*` and `vesper_client_workbenches::personal::sheets`.
use super::*;
use crate::shell::style as hig;
use gpui_component::input::InputEvent;
use vesper_client_workbenches::personal::sheets::pe_sheets_call;

type CellKey = (String, String, String);

// Match the server's A1 parser (XFD1048576).
const LAST_COL: usize = 16_383;
const LAST_ROW: usize = 1_048_575;
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(in crate::shell) struct CellDraft {
    raw: String,
    base: String,
    version: i64,
    conflict: bool,
}

struct CellEdit {
    sheet: String,
    address: String,
    before: String,
    after: String,
}

enum History {
    Edit(CellEdit),
    Undo,
    Redo,
}

#[derive(Default)]
pub(in crate::shell::hub::tools) struct SpreadsheetState {
    pub workbook_id: String,
    pub sheet_idx: usize,
    pub selected_col: usize,
    pub selected_row: usize,
    pub formula: Option<Entity<InputState>>,
    pub loaded_cell_key: String,
    undo: Vec<CellEdit>,
    redo: Vec<CellEdit>,
    pub show_proposals: bool,
    local_overrides: HashMap<CellKey, CellDraft>,
    loaded: Option<(CellKey, String)>,
    saving: bool,
    serial: u64,

    loaded_base: (i64, String),
    grid: ScrollHandle,
}

impl Workspace {
    pub(in crate::shell) fn sheet_drafts(&self, cx: &App) -> Vec<Value> {
        let st = &self.hub.tools.pages.spreadsheet;
        let mut drafts = st.local_overrides.clone();
        if let (Some((key, last)), Some(input)) = (&st.loaded, &st.formula) {
            let raw = input.read(cx).value().to_string();
            if raw != *last {
                drafts
                    .entry(key.clone())
                    .or_insert_with(|| CellDraft {
                        raw: String::new(),
                        base: st.loaded_base.1.clone(),
                        version: st.loaded_base.0,
                        conflict: false,
                    })
                    .raw = raw;
            }
        }
        let mut drafts = drafts.into_iter().collect::<Vec<_>>();
        drafts.sort_by(|a, b| a.0.cmp(&b.0));
        drafts.into_iter().map(|entry| json!(entry)).collect()
    }
    pub(in crate::shell) fn restore_sheet_drafts(&mut self, drafts: Vec<Value>) {
        let st = &mut self.hub.tools.pages.spreadsheet;
        for entry in drafts {
            if let Ok((key, draft)) = serde_json::from_value::<(CellKey, CellDraft)>(entry) {
                st.local_overrides.insert(key, draft);
            }
        }
    }
}

impl SpreadsheetState {
    // Only the acknowledged mutation can advance the history cursor.
    fn acknowledge(&mut self, history: History) {
        match history {
            History::Edit(edit) => {
                self.undo.push(edit);
                if self.undo.len() > 128 {
                    self.undo.remove(0);
                }
                self.redo.clear();
            }
            History::Undo => self.redo.extend(self.undo.pop()),
            History::Redo => self.undo.extend(self.redo.pop()),
        }
    }
    fn conflict(&self) -> Option<&CellKey> {
        self.local_overrides
            .iter()
            .find_map(|(key, draft)| (key.0 == self.workbook_id && draft.conflict).then_some(key))
    }
    fn capture(&mut self, cx: &App) {
        if let (Some((key, last)), Some(input)) = (&mut self.loaded, &self.formula) {
            let raw = input.read(cx).value().to_string();
            if raw != *last {
                self.local_overrides
                    .entry(key.clone())
                    .or_insert_with(|| CellDraft {
                        raw: String::new(),
                        base: self.loaded_base.1.clone(),
                        version: self.loaded_base.0,
                        conflict: false,
                    })
                    .raw = raw.clone();
                *last = raw;
            }
        }
    }
}

pub(in crate::shell) fn col_label(index: usize) -> String {
    let raw = pe_sheets_call(
        "sheets.column_label".into(),
        json!({ "index": index }).to_string(),
    );
    serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|v| v["label"].as_str().map(str::to_owned))
        .unwrap_or_else(|| {
            let mut n = index;
            let mut out = Vec::new();
            loop {
                out.push((b'A' + (n % 26) as u8) as char);
                if n < 26 {
                    break;
                }
                n = n / 26 - 1;
            }
            out.into_iter().rev().collect()
        })
}

pub(in crate::shell) fn cell_ref(col: usize, row: usize) -> String {
    format!("{}{}", col_label(col), row + 1)
}

pub(in crate::shell) fn parse_a1(a1: &str) -> Option<(usize, usize)> {
    let trimmed = a1.trim();
    let split = trimmed.find(|c: char| c.is_ascii_digit())?;
    if split == 0 {
        return None;
    }
    let (letters, digits) = trimmed.split_at(split);
    let mut col = 0usize;
    for b in letters.bytes() {
        let up = b.to_ascii_uppercase();
        if !up.is_ascii_uppercase() {
            return None;
        }
        col = col * 26 + usize::from(up - b'A') + 1;
        if col > LAST_COL + 1 {
            return None;
        }
    }
    let row = digits.parse::<usize>().ok()?.checked_sub(1)?;
    (row <= LAST_ROW).then_some((col - 1, row))
}

fn visible_cells(last: usize, offset: f32, extent: f32, step: f32) -> std::ops::Range<usize> {
    let start = ((offset / step) as usize).saturating_sub(3).min(last);
    start..(start + (extent / step).ceil() as usize + 6).min(last + 1)
}

fn sheet_identity(sheet: &Value) -> String {
    let id = field(sheet, "id");
    if id.is_empty() {
        string(sheet, "name")
    } else {
        id.to_owned()
    }
}

fn describe_operation(op: &Value) -> String {
    let name = field(op, "op").replace('_', " ");
    let mut parts = vec![name];
    for key in [
        "sheet", "cell", "raw", "name", "new_name", "row", "count", "column", "width", "format",
        "csv",
    ] {
        if let Some(value) = op.get(key) {
            let text = value
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| value.to_string());
            parts.push(format!("{} {text}", key.replace('_', " ")));
        }
    }
    parts.join(" · ")
}

fn live_formula_preview(raw: &str, sheet: &Value) -> Option<String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('=') {
        return None;
    }
    let mut cells = serde_json::Map::new();
    if let Some(obj) = sheet["cells"].as_object() {
        for (k, v) in obj {
            let cell_raw = v["raw"].as_str().unwrap_or("");
            if let Ok(num) = cell_raw.parse::<f64>() {
                cells.insert(k.clone(), json!(num));
            } else if !cell_raw.starts_with('=') {
                cells.insert(k.clone(), json!(cell_raw));
            }
        }
    }
    let out = pe_sheets_call(
        "formula.evaluate".into(),
        json!({ "formula": trimmed, "cells": cells }).to_string(),
    );
    serde_json::from_str::<Value>(&out)
        .ok()
        .and_then(|v| v["display"].as_str().map(str::to_owned))
}

impl Workspace {
    #[cfg(all(test, feature = "snapshots"))]
    pub(in crate::shell) fn exercise_sheet_drafts(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Entity<InputState> {
        let input = self.hub.tools.pages.spreadsheet.formula.clone().unwrap();
        input.update(cx, |s, cx| s.set_value("A1 unsaved", w, cx));
        self.select_spreadsheet_cell(1, 0, w, cx);
        self.select_spreadsheet_cell(0, 0, w, cx);
        assert_eq!(input.read(cx).value().as_ref(), "A1 unsaved");
        input.update(cx, |s, cx| s.set_value("Changed", w, cx));
        self.commit_spreadsheet_cell(w, cx);
        self.select_spreadsheet_cell(1, 0, w, cx);
        input.update(cx, |s, cx| s.set_value("B1 in progress", w, cx));
        input
    }
    pub(in crate::shell) fn sheets_companion_context(&self, doc_id: &str, title: &str) -> String {
        let st = &self.hub.tools.pages.spreadsheet;
        let detail = self.hub.data("Workbook");
        let wb = &detail["workbook"];
        let sheets = array(wb, "sheets");
        let active_sheet = sheets
            .get(st.sheet_idx.min(sheets.len().saturating_sub(1)))
            .map(|s| string(s, "name"))
            .unwrap_or_else(|| "Sheet 1".into());
        let a1 = cell_ref(st.selected_col, st.selected_row);
        let ver = n(wb, "version");
        format!(
            "\n\n<!-- vesper:sheets-context -->\nViewing workbook \"{title}\" (id: {doc_id}, v{ver}), worksheet \"{active_sheet}\", selected cell {a1}."
        )
    }

    pub(in crate::shell::hub::tools) fn ensure_spreadsheet_editor(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let id = self.selected(Sheets).to_owned();
        let st = &mut self.hub.tools.pages.spreadsheet;
        if st.formula.is_none() {
            let input = cx.new(|cx| {
                InputState::new(w, cx).placeholder("Value or =FORMULA (e.g. =SUM(A1:A5))")
            });
            cx.subscribe_in(&input, w, |ws, _, ev: &InputEvent, w, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    ws.commit_spreadsheet_cell(w, cx);
                } else if matches!(ev, InputEvent::Change) {
                    ws.hub.tools.pages.spreadsheet.capture(cx);
                    cx.notify();
                }
            })
            .detach();
            st.formula = Some(input);
        }
        if st.workbook_id != id {
            st.workbook_id = id.clone();
            st.sheet_idx = 0;
            st.selected_col = 0;
            st.selected_row = 0;
            st.loaded_cell_key.clear();
            st.undo.clear();
            st.redo.clear();
            st.capture(cx);
            st.loaded = None;
            st.saving = false;
            st.serial += 1;
            st.show_proposals = false;
            st.grid = ScrollHandle::default();
        }
        self.sync_spreadsheet_formula_bar(w, cx);
    }

    pub(in crate::shell::hub::tools) fn sync_spreadsheet_formula_bar(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let (ver, sheet_count, resolved_sheet_idx, sheet_name, cell_raw) = {
            let detail = self.hub.data("Workbook");
            let wb = &detail["workbook"];
            if wb.is_null() || wb["id"] != self.hub.tools.pages.spreadsheet.workbook_id {
                return;
            }
            let sheets = array(wb, "sheets");
            if sheets.is_empty() {
                return;
            }
            let st = &self.hub.tools.pages.spreadsheet;
            let s_idx = st.sheet_idx.min(sheets.len() - 1);
            let s_name = sheet_identity(&sheets[s_idx]);
            let a1 = cell_ref(st.selected_col, st.selected_row);
            let raw = sheets[s_idx]["cells"][&a1]["raw"]
                .as_str()
                .unwrap_or("")
                .to_owned();
            (n(wb, "version"), sheets.len(), s_idx, s_name, raw)
        };
        if sheet_count == 0 {
            return;
        }
        let st = &mut self.hub.tools.pages.spreadsheet;
        st.sheet_idx = resolved_sheet_idx;
        let a1 = cell_ref(st.selected_col, st.selected_row);
        let key = format!("{}:{}@{}:{}", st.workbook_id, ver, sheet_name, a1);
        if st.loaded_cell_key == key {
            return;
        }
        st.capture(cx);
        st.loaded_cell_key = key;
        let address = (st.workbook_id.clone(), sheet_name, a1);
        st.loaded_base = (ver, cell_raw.clone());
        if let Some(draft) = st.local_overrides.get_mut(&address) {
            if draft.raw == cell_raw && !st.saving && !draft.conflict {
                st.local_overrides.remove(&address);
            } else if draft.version != ver && draft.base != cell_raw {
                draft.conflict = true;
            }
        }
        let raw = st
            .local_overrides
            .get(&address)
            .map(|d| d.raw.clone())
            .unwrap_or(cell_raw);
        st.loaded = Some((address, raw.clone()));
        if let Some(input) = &st.formula {
            input.update(cx, |s, cx| s.set_value(raw, w, cx));
        }
    }

    pub(in crate::shell::hub::tools) fn select_spreadsheet_cell(
        &mut self,
        col: usize,
        row: usize,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let st = &mut self.hub.tools.pages.spreadsheet;
        st.selected_col = col;
        st.selected_row = row;
        let size = st.grid.bounds().size;
        let offset = st.grid.offset();
        let reveal = |pos: Pixels, extent: Pixels, edge: f32, width: f32| {
            let start = px(edge);
            let end = start + px(width);
            if start + pos < px(0.) {
                -start
            } else if end + pos > extent && extent > px(width) {
                extent - end
            } else {
                pos
            }
        };
        st.grid.set_offset(point(
            reveal(offset.x, size.width, 44. + 108. * col as f32, 108.),
            reveal(offset.y, size.height, 28. + 28. * row as f32, 28.),
        ));
        st.loaded_cell_key.clear();
        self.sync_spreadsheet_formula_bar(w, cx);
        if let Some(input) = &self.hub.tools.pages.spreadsheet.formula {
            input.update(cx, |s, cx| s.focus(w, cx));
        }
        cx.notify();
    }

    pub(in crate::shell::hub::tools) fn commit_spreadsheet_cell(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.write_spreadsheet_cell(false, w, cx)
    }
    fn write_spreadsheet_cell(&mut self, resolve: bool, w: &mut Window, cx: &mut Cx) {
        let Some(input) = self.hub.tools.pages.spreadsheet.formula.clone() else {
            return;
        };
        let raw = input.read(cx).value().to_string();
        let detail = self.hub.data("Workbook").clone();
        let wb = &detail["workbook"];
        let id = string(wb, "id");
        if !valid(&id) {
            return;
        }
        let sheets = array(wb, "sheets");
        if sheets.is_empty() {
            return;
        }
        let st = &mut self.hub.tools.pages.spreadsheet;
        let s_idx = st.sheet_idx.min(sheets.len() - 1);
        let sheet_name = string(&sheets[s_idx], "name");
        let a1 = cell_ref(st.selected_col, st.selected_row);
        let prev = sheets[s_idx]["cells"][&a1]["raw"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        st.capture(cx);
        if st.saving || st.workbook_id != id {
            self.hub.notice = Some("Saving previous change. Press Return again when saved.".into());
            cx.notify();
            return;
        }
        let key = (id.clone(), sheet_identity(&sheets[s_idx]), a1.clone());
        if st.loaded_base != (n(wb, "version"), prev.clone()) {
            st.loaded_cell_key.clear();
            self.sync_spreadsheet_formula_bar(w, cx);
            self.hub.notice = Some("Workbook changed. Review the refreshed cell.".into());
            cx.notify();
            return;
        }
        if resolve != st.conflict().is_some()
            || st.conflict().is_some_and(|k| k != &key)
            || st.loaded.as_ref().is_none_or(|(k, _)| k != &key)
            || self.hub.pending.contains_key("Workbook")
        {
            self.hub.notice = Some("Review the refreshed cell before applying your edit.".into());
            cx.notify();
            return;
        }
        if prev == raw {
            st.local_overrides
                .remove(&(id.clone(), sheet_identity(&sheets[s_idx]), a1));
            return;
        }
        let history = History::Edit(CellEdit {
            sheet: sheet_identity(&sheets[s_idx]),
            address: a1.clone(),
            before: prev,
            after: if raw.trim().is_empty() {
                String::new()
            } else {
                raw.clone()
            },
        });
        let base_version = n(wb, "version");
        let op = if raw.trim().is_empty() {
            json!({ "op": "clear_cell", "sheet": sheet_name, "cell": a1 })
        } else {
            json!({ "op": "set_cell", "sheet": sheet_name, "cell": a1, "raw": raw })
        };
        self.send_sheet_ops(&id, base_version, vec![op], Some(history), w, cx);
    }

    pub(in crate::shell::hub::tools) fn spreadsheet_undo(
        &mut self,
        redo: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let detail = self.hub.data("Workbook").clone();
        let wb = &detail["workbook"];
        let id = string(wb, "id");
        if !valid(&id) {
            return;
        }
        let base_version = n(wb, "version");
        let sheets = array(wb, "sheets");
        let st = &mut self.hub.tools.pages.spreadsheet;
        if st.saving || st.workbook_id != id {
            return;
        }
        st.capture(cx);
        if st.conflict().is_some() {
            self.hub.notice = Some("Resolve the cell conflict before undoing changes.".into());
            return;
        }
        let Some(entry) = (if redo { st.redo.last() } else { st.undo.last() }) else {
            return;
        };
        let Some(idx) = sheets.iter().position(|s| sheet_identity(s) == entry.sheet) else {
            self.hub.notice = Some("The original worksheet no longer exists.".into());
            return;
        };
        let sheet_name = string(&sheets[idx], "name");
        let a1 = entry.address.clone();
        let (expected, target_raw) = if redo {
            (&entry.before, &entry.after)
        } else {
            (&entry.after, &entry.before)
        };
        if field(&sheets[idx]["cells"][&a1], "raw") != expected
            || st
                .local_overrides
                .contains_key(&(id.clone(), entry.sheet.clone(), a1.clone()))
        {
            self.hub.notice = Some("This cell has changed. Review it before editing again.".into());
            cx.notify();
            return;
        }
        let target_raw = target_raw.clone();
        let history = if redo { History::Redo } else { History::Undo };
        st.sheet_idx = idx;
        if let Some((c, r)) = parse_a1(&a1) {
            st.selected_col = c;
            st.selected_row = r;
        }
        self.sync_spreadsheet_formula_bar(w, cx);
        let op = if target_raw.trim().is_empty() {
            json!({ "op": "clear_cell", "sheet": sheet_name, "cell": a1 })
        } else {
            json!({ "op": "set_cell", "sheet": sheet_name, "cell": a1, "raw": target_raw })
        };
        self.send_sheet_ops(&id, base_version, vec![op], Some(history), w, cx);
    }

    fn mutate_spreadsheet(
        &mut self,
        id: &str,
        base_version: i64,
        ops: Vec<Value>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        self.send_sheet_ops(id, base_version, ops, None, w, cx)
    }

    fn send_sheet_ops(
        &mut self,
        id: &str,
        base_version: i64,
        ops: Vec<Value>,
        history: Option<History>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let st = &mut self.hub.tools.pages.spreadsheet;
        if st.saving || st.workbook_id != id {
            self.hub.notice = Some("Wait for the previous save to finish.".into());
            cx.notify();
            return;
        }
        st.saving = true;
        st.serial += 1;
        let serial = st.serial;
        let wb_id = id.to_owned();
        let acknowledged = ops
            .iter()
            .filter(|op| matches!(field(op, "op"), "set_cell" | "clear_cell"))
            .map(|op| {
                (
                    (
                        wb_id.clone(),
                        array(&self.hub.data("Workbook")["workbook"], "sheets")
                            .iter()
                            .find(|s| s["name"] == op["sheet"])
                            .map(sheet_identity)
                            .unwrap_or_default(),
                        string(op, "cell"),
                    ),
                    string(op, "raw"),
                )
            })
            .collect::<Vec<_>>();
        self.request(
            Method::POST,
            format!("/api/v1/sheets/{wb_id}/mutate"),
            Some(json!({ "base_version": base_version, "ops": ops })),
            w,
            cx,
            move |ws, res, w, cx| {
                let st = &mut ws.hub.tools.pages.spreadsheet;
                if st.serial != serial || st.workbook_id != wb_id {
                    return;
                }
                st.saving = false;
                st.capture(cx);
                if ws.selected(Sheets) != wb_id {
                    return;
                }
                match res {
                    Ok(updated) => {
                        if updated["workbook"]["id"] != wb_id
                            || n(&updated["workbook"], "version")
                                < n(&ws.hub.data("Workbook")["workbook"], "version")
                        {
                            ws.fetch_hub("Workbook", format!("sheets/{wb_id}"), w, cx);
                            return;
                        }
                        let st = &mut ws.hub.tools.pages.spreadsheet;
                        if let Some(action) = history {
                            st.acknowledge(action);
                        }
                        for (key, raw) in acknowledged {
                            if let Some(draft) = st.local_overrides.get_mut(&key) {
                                if draft.raw == raw
                                    || (draft.raw.trim().is_empty() && raw.is_empty())
                                {
                                    st.local_overrides.remove(&key);
                                } else {
                                    // A second edit arrived during this save.
                                    draft.base = raw;
                                    draft.version = n(&updated["workbook"], "version");
                                    draft.conflict = false;
                                }
                            }
                        }
                        st.loaded_cell_key.clear();
                        ws.hub.data.insert("Workbook", updated);
                        ws.sync_spreadsheet_formula_bar(w, cx);
                        ws.hub.notice = Some("Saved".into());
                    }
                    Err(e) => {
                        if matches!(history, Some(History::Edit(_)))
                            && (e.to_ascii_lowercase().contains("conflict")
                                || e.to_ascii_lowercase().contains("version"))
                            && let Some((key, _)) = acknowledged.first()
                            && let Some(draft) =
                                ws.hub.tools.pages.spreadsheet.local_overrides.get_mut(key)
                        {
                            draft.conflict = true;
                        }
                        ws.hub.notice = Some(e.into());
                        ws.fetch_hub("Workbook", format!("sheets/{wb_id}"), w, cx);
                    }
                }
                cx.notify();
            },
        );
    }

    fn new_workbook_dialog(&mut self, starter: &'static str, w: &mut Window, cx: &mut Cx) {
        let default_title = match starter {
            "budget" => "Monthly Budget",
            "tracker" => "Project Tracker",
            _ => "Untitled Sheet",
        };
        self.form(
            "New workbook",
            "Create workbook",
            vec![item("Title", default_title), item("Description", "")],
            w,
            cx,
            move |ws, f, w, cx| {
                let title = f["Title"].trim();
                let clean_title = if title.is_empty() {
                    default_title
                } else {
                    title
                };
                let sheets = match starter {
                    "budget" => json!([{
                        "name": "Budget",
                        "cells": {
                            "A1": {"raw": "Category", "format": {"bold": true}},
                            "B1": {"raw": "Planned", "format": {"bold": true}},
                            "C1": {"raw": "Actual", "format": {"bold": true}},
                            "D1": {"raw": "Delta", "format": {"bold": true}},
                            "A2": {"raw": "Infrastructure"},
                            "B2": {"raw": "450"},
                            "C2": {"raw": "410"},
                            "D2": {"raw": "=B2-C2"},
                            "A3": {"raw": "Total", "format": {"bold": true}},
                            "B3": {"raw": "=SUM(B2:B2)"},
                            "C3": {"raw": "=SUM(C2:C2)"},
                            "D3": {"raw": "=B3-C3"}
                        }
                    }]),
                    "tracker" => json!([{
                        "name": "Tasks",
                        "cells": {
                            "A1": {"raw": "Milestone", "format": {"bold": true}},
                            "B1": {"raw": "Owner", "format": {"bold": true}},
                            "C1": {"raw": "Status", "format": {"bold": true}},
                            "A2": {"raw": "GPUI Documents Parity"},
                            "B2": {"raw": "Judy"},
                            "C2": {"raw": "In Progress"}
                        }
                    }]),
                    _ => json!([]),
                };
                ws.hub_write(
                    Method::POST,
                    "sheets".into(),
                    Some(json!({
                        "title": clean_title,
                        "description": f["Description"].trim(),
                        "sheets": sheets,
                    })),
                    w,
                    cx,
                );
                Ok(())
            },
        );
    }

    pub(super) fn spreadsheets_page(&self, _width: f32, cx: &Cx) -> Div {
        let id = self.selected(Sheets);
        if id.is_empty() {
            return stack()
                .gap_3()
                .child(
                    row()
                        .flex_wrap()
                        .child(heading("Sheets"))
                        .child(
                            link("new-sheet-blank", "New workbook…", cx, |ws, w, cx| {
                                ws.new_workbook_dialog("blank", w, cx)
                            })
                            .primary(),
                        )
                        .child(link("new-sheet-budget", "Budget starter", cx, |ws, w, cx| {
                            ws.new_workbook_dialog("budget", w, cx)
                        }))
                        .child(link("new-sheet-tracker", "Tracker starter", cx, |ws, w, cx| {
                            ws.new_workbook_dialog("tracker", w, cx)
                        }))
                        .child(self.tool_actions(Route::Page(Sheets), cx)),
                )
                .child(muted(
                    "Spreadsheets with live formulas, agent edit proposals, CSV import/export, and Knowledge embeds.",
                ))
                .child(self.index_cards(Sheets, cx));
        }

        let detail = self.hub.data("Workbook");
        let wb = &detail["workbook"];
        if wb["id"].as_str() != Some(id) {
            return card().child(muted("Loading workbook…"));
        }
        let st = &self.hub.tools.pages.spreadsheet;
        let wb_id = id.to_owned();
        let ver = n(wb, "version");
        let sheets = array(wb, "sheets");
        let eval_sheets = array(&detail["evaluated"], "sheets");
        let s_idx = st.sheet_idx.min(sheets.len().saturating_sub(1));
        let active_sheet = sheets.get(s_idx).unwrap_or(&Value::Null);
        let active_eval = eval_sheets.get(s_idx).unwrap_or(&Value::Null);
        let sheet_id = sheet_identity(active_sheet);
        let sheet_name = string(active_sheet, "name");
        let a1 = cell_ref(st.selected_col, st.selected_row);
        let pending_proposals: Vec<&Value> = array(detail, "proposals")
            .iter()
            .filter(|p| p["status"] == "pending")
            .collect();

        // Compute grid dimensions dynamically from populated cells (minimum 10 cols x 20 rows).
        let (mut max_col, mut max_row) = (9usize, 19usize);
        if let Some(cells) = active_sheet["cells"].as_object() {
            for cell_key in cells.keys() {
                if let Some((c, r)) = parse_a1(cell_key) {
                    max_col = max_col.max(c + 3).min(LAST_COL);
                    max_row = max_row.max(r + 6).min(LAST_ROW);
                }
            }
        }
        max_col = max_col.max(st.selected_col + 2).min(LAST_COL);
        max_row = max_row.max(st.selected_row + 4).min(LAST_ROW);

        let current_cell = &active_sheet["cells"][&a1];
        let is_bold = current_cell["format"]["bold"] == true;
        let current_kind = current_cell["format"]["kind"].as_str().unwrap_or("auto");

        // Top workbook header + actions
        let mut actions = row()
            .w_full()
            .min_h(px(42.))
            .flex_shrink_0()
            .flex_wrap()
            .px_3()
            .py(px(6.))
            .gap_2()
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .child(link("back-index", "‹ Sheets", cx, |s, w, cx| {
                s.open_page(Sheets, "", w, cx)
            }))
            .child(div().w(px(1.)).h(px(16.)).bg(rgb(hig::LINE)))
            .child(label(title(wb)).text_size(px(14.)).min_w_0().truncate())
            .child(chip(format!("v{ver}"), BLUE))
            .child(
                link("sheet-undo", "Undo", cx, |ws, w, cx| {
                    ws.spreadsheet_undo(false, w, cx)
                })
                .disabled(st.saving || st.conflict().is_some() || st.undo.is_empty()),
            )
            .child(
                link("sheet-redo", "Redo", cx, |ws, w, cx| {
                    ws.spreadsheet_undo(true, w, cx)
                })
                .disabled(st.saving || st.conflict().is_some() || st.redo.is_empty()),
            )
            .child({
                let wb_id = wb_id.clone();
                let next_num = sheets.len() + 1;
                link("sheet-add-tab", "+ Sheet", cx, move |ws, w, cx| {
                    ws.mutate_spreadsheet(
                        &wb_id,
                        ver,
                        vec![json!({ "op": "add_sheet", "name": format!("Sheet {next_num}") })],
                        w,
                        cx,
                    );
                })
            })
            .child({
                let wb_id = wb_id.clone();
                let sheet_name = sheet_name.clone();
                link("sheet-import-csv", "Import CSV…", cx, move |ws, w, cx| {
                    let wb_id = wb_id.clone();
                    let sname = sheet_name.clone();
                    ws.form(
                        "Import CSV into sheet",
                        "Import",
                        vec![
                            item("Sheet name", sname),
                            area("CSV data", "Column A,Column B\n10,20\n30,=SUM(A2:B2)"),
                        ],
                        w,
                        cx,
                        move |ws, f, w, cx| {
                            ws.hub_write(
                                Method::POST,
                                format!("sheets/{wb_id}/import-csv"),
                                Some(json!({
                                    "sheet_name": f["Sheet name"].trim(),
                                    "csv": f["CSV data"],
                                    "base_version": ver,
                                })),
                                w,
                                cx,
                            );
                            Ok(())
                        },
                    );
                })
            })
            .child({
                let wb_id = wb_id.clone();
                let sheet_name = sheet_name.clone();
                let wb_title = title(wb);
                link("sheet-export-csv", "Export CSV…", cx, move |ws, w, cx| {
                    let qs = url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("sheet", &sheet_name)
                        .finish();
                    let Some(client) = ws.client.clone() else {
                        return;
                    };
                    let rx = client.request(
                        Method::GET,
                        format!("/api/v1/sheets/{wb_id}/export-csv?{qs}"),
                        None,
                    );
                    let fname = format!("{wb_title} - {sheet_name}.csv");
                    cx.spawn_in(w, async move |this, cx| {
                        if let Ok(Ok(val)) = rx.recv().await {
                            let bytes = val
                                .as_str()
                                .map(|s| s.as_bytes().to_vec())
                                .unwrap_or_else(|| val.to_string().into_bytes());
                            let _ = this.update_in(cx, |ws, w, cx| {
                                ws.export_artwork(fname, bytes, w, cx);
                            });
                        }
                    })
                    .detach();
                })
            });

        if !pending_proposals.is_empty() {
            actions = actions.child(
                link(
                    "sheet-proposals-btn",
                    format!("Proposals ({})", pending_proposals.len()),
                    cx,
                    |ws, _, cx| {
                        ws.hub.tools.pages.spreadsheet.show_proposals ^= true;
                        cx.notify();
                    },
                )
                .primary(),
            );
        }

        actions = actions
            .child(link(
                "sheet-companion-chat",
                "Companion Chat",
                cx,
                |ws, w, cx| {
                    ws.toggle_doc_inspector(w, cx);
                },
            ))
            .child(clear("delete-workbook", format!("sheets/{wb_id}"), wb, cx))
            .child(self.tool_actions(Route::Page(Sheets), cx));

        let mut root = div()
            .debug_selector(|| "native-sheets-editor".into())
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(actions);

        if let Some(key) = st.conflict() {
            let (_, sheet, address) = key;
            let selected = st
                .loaded
                .as_ref()
                .is_some_and(|(current, _)| current == key);
            let mut conflict = card()
                .border_color(rgb(hig::ORANGE))
                .child(label(format!("{sheet}!{address} changed on the server")))
                .child(muted(
                    "Your draft is preserved. Review the latest value before saving.",
                ));
            if let Some(idx) = sheets.iter().position(|s| sheet_identity(s) == *sheet)
                && let Some((c, r)) = parse_a1(address)
            {
                let raw = field(&sheets[idx]["cells"][address], "raw");
                conflict = conflict.child(lines_view(format!("Server value · {raw}")));
                if let Some(draft) = st.local_overrides.get(key) {
                    conflict = conflict.child(lines_view(format!("Your edit · {}", draft.raw)));
                }
                if selected {
                    let key = key.clone();
                    conflict = conflict.child(
                        row()
                            .child(
                                link("sheet-conflict-apply", "Apply my edit", cx, |ws, w, cx| {
                                    ws.write_spreadsheet_cell(true, w, cx)
                                })
                                .primary(),
                            )
                            .child(link(
                                "sheet-conflict-reload",
                                "Use server value",
                                cx,
                                move |ws, w, cx| {
                                    let st = &mut ws.hub.tools.pages.spreadsheet;
                                    if st.loaded.as_ref().is_none_or(|(loaded, _)| loaded != &key) {
                                        return;
                                    }
                                    st.loaded = None;
                                    st.local_overrides.remove(&key);
                                    st.loaded_cell_key.clear();
                                    ws.sync_spreadsheet_formula_bar(w, cx);
                                    cx.notify();
                                },
                            )),
                    );
                } else {
                    conflict = conflict.child(link(
                        "review-sheet-conflict",
                        "Review cell",
                        cx,
                        move |ws, w, cx| {
                            ws.hub.tools.pages.spreadsheet.sheet_idx = idx;
                            ws.select_spreadsheet_cell(c, r, w, cx);
                        },
                    ));
                }
            }
            root = root.child(conflict);
        }

        // Formula & formatting bar
        let live_preview = st
            .formula
            .as_ref()
            .and_then(|f| live_formula_preview(&f.read(cx).value(), active_sheet));

        let mut formula_row = row()
            .flex_wrap()
            .id("formula-navigation")
            // macOS dispatches Option-Left/Right as word actions before raw keys.
            // Intercept them only inside the formula bar.
            .when(cfg!(target_os = "macos"), |bar| {
                bar.capture_action(cx.listener(
                    |ws, _: &gpui_component::input::MoveToPreviousWord, w, cx| {
                        let st = &ws.hub.tools.pages.spreadsheet;
                        ws.select_spreadsheet_cell(
                            st.selected_col.saturating_sub(1),
                            st.selected_row,
                            w,
                            cx,
                        );
                        cx.stop_propagation();
                    },
                ))
                .capture_action(cx.listener(
                    |ws, _: &gpui_component::input::MoveToNextWord, w, cx| {
                        let st = &ws.hub.tools.pages.spreadsheet;
                        ws.select_spreadsheet_cell(
                            (st.selected_col + 1).min(LAST_COL),
                            st.selected_row,
                            w,
                            cx,
                        );
                        cx.stop_propagation();
                    },
                ))
            })
            .capture_key_down(cx.listener(|ws, event: &KeyDownEvent, w, cx| {
                if !event.keystroke.modifiers.alt {
                    return;
                }
                let st = &ws.hub.tools.pages.spreadsheet;
                let (c, r) = (st.selected_col, st.selected_row);
                let (c, r) = match event.keystroke.key.as_str() {
                    "left" => (c.saturating_sub(1), r),
                    "right" => ((c + 1).min(LAST_COL), r),
                    "up" => (c, r.saturating_sub(1)),
                    "down" => (c, (r + 1).min(LAST_ROW)),
                    _ => return,
                };
                cx.stop_propagation();
                ws.select_spreadsheet_cell(c, r, w, cx);
            }))
            .px_3()
            .py(px(6.))
            .flex_shrink_0()
            .bg(rgb(BG))
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .child(
                link("sheet-address", a1.clone(), cx, |ws, w, cx| {
                    let st = &ws.hub.tools.pages.spreadsheet;
                    let current = cell_ref(st.selected_col, st.selected_row);
                    let sheet =
                        Sheet::new("Go to cell", "Enter a cell address from A1 to XFD1048576.")
                            .line("Address", current, w, cx)
                            .action("Go", |ws, values, w, cx| {
                                let (c, r) =
                                    parse_a1(&values[0]).ok_or("Enter a valid cell address.")?;
                                ws.close_sheet(cx);
                                ws.select_spreadsheet_cell(c, r, w, cx);
                                Ok(())
                            });
                    ws.show_sheet(sheet, w, cx)
                })
                .tooltip("Go to cell")
                .accessibility_label(format!("Go to cell · {a1}"))
                .border_1()
                .border_color(rgb(BORDER)),
            )
            .child(muted("fx").font_weight(FontWeight::BOLD));

        if let Some(formula_input) = &st.formula {
            formula_row = formula_row.child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .child(Input::new(formula_input).aria_label(format!("{sheet_name} {a1}, {}. Option arrows move between cells. Return saves.",formula_input.read(cx).value())).small()),
            );
        }
        if let Some(preview_val) = live_preview {
            formula_row = formula_row.child(chip(format!("= {preview_val}"), GREEN));
        }
        formula_row = formula_row
            .child(
                link("sheet-apply-cell", "Apply", cx, |ws, w, cx| {
                    ws.commit_spreadsheet_cell(w, cx)
                })
                .primary(),
            )
            .child({
                let wb_id = wb_id.clone();
                let sheet_name = sheet_name.clone();
                let a1 = a1.clone();
                let current_kind_owned = current_kind.to_owned();
                link(
                    "sheet-fmt-bold",
                    if is_bold { "✓ Bold" } else { "Bold" },
                    cx,
                    move |ws, w, cx| {
                        ws.mutate_spreadsheet(
                            &wb_id,
                            ver,
                            vec![json!({
                                "op": "set_format",
                                "sheet": sheet_name,
                                "cell": a1,
                                "format": { "bold": !is_bold, "kind": current_kind_owned }
                            })],
                            w,
                            cx,
                        );
                    },
                )
            });

        for (fmt_idx, (fmt_id, fmt_label)) in [
            ("auto", "Auto"),
            ("currency", "$"),
            ("percent", "%"),
            ("number", "1.0"),
        ]
        .into_iter()
        .enumerate()
        {
            let wb_id = wb_id.clone();
            let sheet_name = sheet_name.clone();
            let a1 = a1.clone();
            let selected_fmt = current_kind == fmt_id;
            formula_row = formula_row.child(
                link(("sheet-fmt", fmt_idx), fmt_label, cx, move |ws, w, cx| {
                    ws.mutate_spreadsheet(
                        &wb_id,
                        ver,
                        vec![json!({
                            "op": "set_format",
                            "sheet": sheet_name,
                            "cell": a1,
                            "format": { "bold": is_bold, "kind": fmt_id }
                        })],
                        w,
                        cx,
                    );
                })
                .when(selected_fmt, |b| b.primary()),
            );
        }

        root = root.child(formula_row);

        // Proposals drawer
        if st.show_proposals {
            for (p_idx, prop) in pending_proposals.iter().enumerate() {
                let pid = string(prop, "id");
                let summary = string(prop, "summary");
                let mut p_card = card().border_color(rgb(hig::VIOLET)).child(
                    row().child(chip("Agent Proposal", hig::VIOLET)).child(
                        label(if summary.is_empty() {
                            "Proposed cell edits".into()
                        } else {
                            summary
                        })
                        .flex_1(),
                    ),
                );
                let count = array(prop, "ops").len();
                let cells = array(prop, "diff").len();
                let actor = ["persona_name", "persona_id", "session_id", "user_id"]
                    .iter()
                    .map(|key| field(prop, key))
                    .find(|s| !s.is_empty())
                    .unwrap_or("Unknown");
                let summary = format!(
                    "{} · v{ver} · {count} operations · {cells} cell changes",
                    field(wb, "title")
                );
                p_card = p_card.child(label(summary.clone())).child(muted(format!(
                    "Requested by {actor} · Proposed at v{}",
                    n(prop, "base_version")
                )));
                let mut detail = div()
                    .id(("sheet-diff", p_idx))
                    .max_h(px(300.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2();
                for (idx, op) in array(prop, "ops").iter().enumerate() {
                    detail = detail.child(
                        lines_view(format!("{}. {}", idx + 1, describe_operation(op)))
                            .flex_shrink_0(),
                    );
                }
                for diff in array(prop, "diff") {
                    detail = detail.child(
                        lines_view(format!(
                            "{}!{} · {} → {} ({} → {})",
                            field(diff, "sheet"),
                            field(diff, "cell"),
                            field(diff, "old_display"),
                            field(diff, "new_display"),
                            field(diff, "old_raw"),
                            field(diff, "new_raw")
                        ))
                        .flex_shrink_0(),
                    );
                }
                let wb_apply = wb_id.clone();
                let pid_apply = pid.clone();
                let wb_reject = wb_id.clone();
                let pid_reject = pid;
                p_card = p_card.child(detail).child(
                    row()
                        .child(
                            change(("sheet-prop-apply",p_idx),format!("Apply {count} operations…"),cx,format!("Apply the reviewed edits to {summary}?"),Method::POST,
                                format!("sheets/{wb_apply}/proposals/{pid_apply}/apply?reviewed_version={ver}"),Some(json!({}))).disabled(count==0 || st.saving)
                            .primary(),
                        )
                        .child(link(
                            ("sheet-prop-reject", p_idx),
                            "Reject",
                            cx,
                            move |ws, w, cx| {
                                ws.hub_write(
                                    Method::POST,
                                    format!("sheets/{wb_reject}/proposals/{pid_reject}/reject"),
                                    Some(json!({})),
                                    w,
                                    cx,
                                );
                            },
                        )),
                );
                root = root.child(p_card);
            }
        }

        // Reserve the entire sparse sheet's scroll extent, but only materialize
        // the viewport and a small overscan margin on each axis.
        let offset = st.grid.offset();
        let size = st.grid.bounds().size;
        let cols = visible_cells(
            max_col,
            -f32::from(offset.x),
            f32::from(size.width).max(1024.),
            108.,
        );
        let rows = visible_cells(
            max_row,
            -f32::from(offset.y),
            f32::from(size.height).max(768.),
            28.,
        );
        let inset = px(cols.start as f32 * 108.);
        // Grid header row (A, B, C...)
        let mut header_cells = div()
            .flex()
            .bg(rgb(SIDE))
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .child(
                div()
                    .w(px(44.))
                    .h(px(28.))
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(rgb(hig::LINE)),
            );
        header_cells = header_cells.child(div().w(inset).flex_shrink_0());
        for c in cols.clone() {
            let active_c = c == st.selected_col;
            header_cells = header_cells.child(
                div()
                    .w(px(108.))
                    .h(px(28.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_r_1()
                    .border_color(rgb(hig::LINE))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if active_c { BLUE } else { MUTED }))
                    .when(active_c, |d| d.bg(rgb(hig::SELECTED)))
                    .child(col_label(c)),
            );
        }

        let mut grid_rows = div().flex().flex_col();
        grid_rows = grid_rows.child(div().h(px(rows.start as f32 * 28.)).flex_shrink_0());
        for r in rows {
            let active_r = r == st.selected_row;
            let mut line = div()
                .flex()
                .border_b_1()
                .border_color(rgb(hig::LINE))
                .child(
                    div()
                        .w(px(44.))
                        .h(px(28.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgb(SIDE))
                        .border_r_1()
                        .border_color(rgb(hig::LINE))
                        .text_xs()
                        .text_color(rgb(if active_r { BLUE } else { MUTED }))
                        .when(active_r, |d| d.bg(rgb(hig::SELECTED)))
                        .child((r + 1).to_string()),
                );

            line = line
                .h(px(28.))
                .flex_shrink_0()
                .child(div().w(inset).flex_shrink_0());
            for c in cols.clone() {
                let cell_id = cell_ref(c, r);
                let selected = c == st.selected_col && r == st.selected_row;
                let raw_val = st
                    .local_overrides
                    .get(&(wb_id.clone(), sheet_id.clone(), cell_id.clone()))
                    .map(|draft| draft.raw.as_str())
                    .unwrap_or_else(|| {
                        active_sheet["cells"][&cell_id]["raw"]
                            .as_str()
                            .unwrap_or("")
                    });
                let eval_cell = &active_eval["cells"][&cell_id];
                let display = if st.local_overrides.contains_key(&(
                    wb_id.clone(),
                    sheet_id.clone(),
                    cell_id.clone(),
                )) {
                    live_formula_preview(raw_val, active_sheet)
                        .unwrap_or_else(|| raw_val.to_owned())
                } else {
                    eval_cell["display"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(raw_val)
                        .to_owned()
                };
                let is_err = !eval_cell["error"].as_str().unwrap_or("").is_empty()
                    || display.starts_with('#');
                let cell_bold = active_sheet["cells"][&cell_id]["format"]["bold"] == true;
                let is_formula = raw_val.trim_start().starts_with('=');

                line = line.child(
                    div()
                        .id(SharedString::from(format!("sheet-cell-{cell_id}")))
                        .debug_selector(move || format!("sheet-cell-{}", cell_ref(c, r)))
                        .aria_label(format!(
                            "{sheet_name} {cell_id}, {display}{}{}",
                            if selected { ", selected" } else { "" },
                            if is_err { ", error" } else { "" }
                        ))
                        .w(px(108.))
                        .h(px(28.))
                        .px_2()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .border_r_1()
                        .border_color(rgb(if selected { BLUE } else { hig::LINE }))
                        .when(selected, |d| {
                            d.bg(rgb(hig::SELECTED)).border_2().border_color(rgb(BLUE))
                        })
                        .when(!selected, |d| d.hover(|h| h.bg(rgb(hig::HOVER))))
                        .cursor_pointer()
                        .text_xs()
                        .when(cell_bold, |d| d.font_weight(FontWeight::BOLD))
                        .when(is_err, |d| d.text_color(rgb(RED)))
                        .child(div().truncate().flex_1().child(display))
                        .when(is_formula && !selected, |d| {
                            d.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(hig::VIOLET))
                                    .child("ƒ"),
                            )
                        })
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.select_spreadsheet_cell(c, r, w, cx);
                        })),
                );
            }
            grid_rows = grid_rows.child(line);
        }

        let grid_box = div()
            .id("sheets-grid-scroll")
            .track_scroll(&st.grid)
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_scroll()
            .bg(rgb(BG))
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .w(px(44. + 108. * (max_col + 1) as f32))
                    .h(px(28. * (max_row + 2) as f32))
                    .child(header_cells.h(px(28.)).flex_shrink_0())
                    .child(grid_rows.flex_shrink_0()),
            );

        // Worksheet tabs strip at bottom
        let mut sheet_tabs = row()
            .flex_shrink_0()
            .flex_wrap()
            .px_3()
            .py(px(6.))
            .bg(rgb(SURFACE))
            .border_t_1()
            .border_color(rgb(hig::LINE));
        for (idx, sh) in sheets.iter().enumerate() {
            let s_name = string(sh, "name");
            sheet_tabs = sheet_tabs.child(
                tab(
                    ("sheet-tab", idx),
                    if s_name.is_empty() {
                        format!("Sheet {}", idx + 1)
                    } else {
                        s_name
                    },
                    idx == s_idx,
                )
                .on_click(cx.listener(move |ws, _, w, cx| {
                    ws.hub.tools.pages.spreadsheet.sheet_idx = idx;
                    ws.hub.tools.pages.spreadsheet.loaded_cell_key.clear();
                    ws.sync_spreadsheet_formula_bar(w, cx);
                    cx.notify();
                })),
            );
        }
        if sheets.len() > 1 {
            let wb_del = wb_id.clone();
            let del_name = sheet_name;
            sheet_tabs = sheet_tabs.child(change(
                "sheet-delete-tab",
                "Delete sheet…",
                cx,
                format!("Delete worksheet “{del_name}”?"),
                Method::POST,
                format!("sheets/{wb_del}/mutate"),
                Some(json!({
                    "base_version": ver,
                    "ops": [{ "op": "delete_sheet", "sheet": del_name }]
                })),
            ));
        }

        root.child(grid_box).child(sheet_tabs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_retains_a_ninth_destructive_operation() {
        let mut ops = vec![json!({"op":"set_cell","cell":"B1","raw":"=40+2"}); 8];
        ops.push(json!({"op":"delete_sheet","sheet":"Budget"}));
        let rows = ops.iter().map(describe_operation).collect::<Vec<_>>();
        assert!(rows[0].contains("=40+2"));
        assert_eq!(rows[8], "delete sheet · sheet Budget");
    }

    #[test]
    fn a1_coordinates_and_formulas_round_trip() {
        assert_eq!(col_label(0), "A");
        assert_eq!(col_label(25), "Z");
        assert_eq!(col_label(26), "AA");
        assert_eq!(cell_ref(2, 4), "C5");
        assert_eq!(parse_a1("C5"), Some((2, 4)));
        assert_eq!(parse_a1("AA12"), Some((26, 11)));
        assert!(parse_a1("12").is_none());

        let sheet = json!({
            "cells": {
                "A1": { "raw": "12" },
                "A2": { "raw": "30" }
            }
        });
        assert_eq!(
            live_formula_preview("=SUM(A1:A2)", &sheet).as_deref(),
            Some("42")
        );
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn conflicted_cell_is_not_undoable_or_implicitly_retried(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let writes = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = writes.clone();
    let handle = cx.open_window(size(px(1280.), px(825.)), |w,cx| {
        let client = crate::live::documents_fixture_result(cx, move |_, path, _| {
            if path=="/api/v1/sheets/wb2"{return Ok(json!({"workbook":{"id":"wb2","version":1,"sheets":[{"id":"s2","name":"Other","cells":{}}]}}));}
            if path == "/api/v1/sheets/wb/mutate" {
                count.set(count.get()+1);
                match count.get() {
                    1 => return Err("version conflict"),
                    2 => {},
                    3 => return Err("offline"),
                    _ => panic!("unexpected write"),
                }
            } else if path != "/api/v1/sheets/wb" {
                return Ok(json!({"workbooks":[],"proposals":[]}));
            }
            let (version,raw) = match count.get() {0=>(1,"10"),1=>(2,"20"),_=>(3,"11")};
            let sheet = json!({"id":"s","name":"Budget","cells":{"A1":{"raw":raw}}});
            Ok(json!({"workbook":{"id":"wb","title":"Budget","version":version,"sheets":[sheet]}}))
        }, |_| vec![]);
        let ws = cx.new(|cx| Workspace::new(w,cx));
        ws.update(cx, |s,cx| {
            s.client = Some(client);
            s.hub.appearance.still = true;
            s.open_page(Sheets, "wb", w, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws,w,cx)
    });
    let ws = view.unwrap();
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let input = s.hub.tools.pages.spreadsheet.formula.clone().unwrap();
            input.update(cx, |s, cx| s.set_value("11", w, cx));
            s.commit_spreadsheet_cell(w, cx);
        })
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let st = &s.hub.tools.pages.spreadsheet;
            assert!(st.conflict().is_some() && st.undo.is_empty());
            assert_eq!(s.hub.data("Workbook")["workbook"]["version"], 2);
            s.commit_spreadsheet_cell(w, cx);
            s.spreadsheet_undo(false, w, cx);
        })
    });
    ui.run_until_parked();

    for id in ["wb2", "wb"] {
        ui.update(|w, cx| ws.update(cx, |s, cx| s.open_page(Sheets, id, w, cx)));
        ui.run_until_parked();
    }
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            assert!(s.hub.tools.pages.spreadsheet.conflict().is_some());
            s.commit_spreadsheet_cell(w, cx);
            s.spreadsheet_undo(false, w, cx);
        })
    });
    ui.run_until_parked();
    assert_eq!(writes.get(), 1);
    ui.update(|w, cx| ws.update(cx, |s, cx| s.write_spreadsheet_cell(true, w, cx)));
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let st = &s.hub.tools.pages.spreadsheet;
            assert!(st.conflict().is_none());
            assert_eq!(st.undo.last().unwrap().before, "20");
            s.spreadsheet_undo(false, w, cx);
        })
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let st = &s.hub.tools.pages.spreadsheet;
            assert_eq!(st.undo.len(), 1);
            assert!(st.redo.is_empty());
            let workbook = &mut s.hub.data.get_mut("Workbook").unwrap()["workbook"];
            workbook["sheets"][0]["cells"]["A1"]["raw"] = json!("99");
            s.spreadsheet_undo(false, w, cx);
        })
    });
    ui.run_until_parked();
    assert_eq!(writes.get(), 3);
}

#[cfg(test)]
#[test]
fn sparse_viewport_crosses_old_grid_boundary() {
    assert_eq!(parse_a1("BA250"), Some((52, 249)));
    assert_eq!(parse_a1("XFD1048576"), Some((LAST_COL, LAST_ROW)));
    assert_eq!(parse_a1("XFE1"), None);
    let rows = visible_cells(LAST_ROW, 249. * 28., 760., 28.);
    assert!(rows.contains(&249) && rows.len() < 40);
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn refresh_before_first_write_protects_the_original_cell(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let writes = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = writes.clone();
    let handle = cx.open_window(size(px(1280.), px(825.)), |w, cx| {
        let client = crate::live::documents_fixture_result(
            cx,
            move |_, path, _| {
                if path.ends_with("/mutate") {
                    count.set(count.get() + 1);
                }
                let sheet = json!({"id":"s","name":"Budget","cells":{"A1":{"raw":"10"}}});
                let book = json!({"id":"wb","title":"Budget","version":1,"sheets":[sheet]});
                Ok(json!({"workbook":book}))
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.client = Some(client);
            s.hub.appearance.still = true;
            s.open_page(Sheets, "wb", w, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let input = s.hub.tools.pages.spreadsheet.formula.clone().unwrap();
            input.update(cx, |s, cx| s.set_value("11", w, cx));

            let wb = &mut s.hub.data.get_mut("Workbook").unwrap()["workbook"];
            wb["version"] = json!(2);
            wb["sheets"][0]["cells"]["A1"]["raw"] = json!("20");
            s.ensure_spreadsheet_editor(w, cx);
            let st = &s.hub.tools.pages.spreadsheet;
            assert!(st.conflict().is_some());
            assert_eq!(st.formula.as_ref().unwrap().read(cx).value().as_ref(), "11");
            s.commit_spreadsheet_cell(w, cx);
        })
    });
    ui.run_until_parked();
    assert_eq!(writes.get(), 0);
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.select_spreadsheet_cell(52, 249, w, cx);
        })
    });
    ui.run_until_parked();
    ui.simulate_keystrokes("alt-right alt-down");
    ui.run_until_parked();
    ui.read(|cx| {
        let st = &ws.read(cx).hub.tools.pages.spreadsheet;
        assert_eq!(cell_ref(st.selected_col, st.selected_row), "BB251");
    });
    let cell = ui.debug_bounds("sheet-cell-BB251").unwrap();
    ui.read(|cx| {
        assert!(
            ws.read(cx)
                .hub
                .tools
                .pages
                .spreadsheet
                .grid
                .bounds()
                .contains(&cell.center())
        )
    });
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn quit_recovers_conflict_with_original_version(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let tmp = tempfile::tempdir().unwrap();
    let handle=cx.open_window(size(px(1200.),px(840.)), |w,cx| {
        let client=crate::live::documents_fixture_result(cx,|_,path,_|{
          if path.ends_with("/mutate"){return Err("version conflict")}
          if path.ends_with("/sheets/wb"){return Ok(json!({"workbook":{"id":"wb","title":"Work","version":1,"sheets":[{"id":"s","name":"Budget","cells":{"A1":{"raw":"10"}}}]}}))}
          Ok(json!({"workbooks":[],"proposals":[]}))
        },|_|vec![]);
        let ws=cx.new(|cx|Workspace::new(w,cx));
        ws.update(cx,|s,cx|{
          s.desktop.store=Some(crate::desktop::Store::new(tmp.path().to_owned(),[43;32]).unwrap());s.desktop.scope=Some("audit".into());
          s.client=Some(client);s.open_page(Sheets,"wb",w,cx);
        });view=Some(ws.clone());gpui_component::Root::new(ws,w,cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let input = s.hub.tools.pages.spreadsheet.formula.clone().unwrap();
            input.update(cx, |e, cx| e.set_value("UNSENT-AUDIT", w, cx));
            s.commit_spreadsheet_cell(w, cx);
        })
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let conflict = s.hub.tools.pages.spreadsheet.conflict().is_some();
            let ok = s.safe_to_quit(cx);
            let bytes = s
                .desktop
                .store
                .as_ref()
                .unwrap()
                .read("audit")
                .unwrap()
                .unwrap();
            assert!(ok && conflict && String::from_utf8(bytes).unwrap().contains("UNSENT-AUDIT"));
            let other = cx.new(|cx| Workspace::new(w, cx));
            other.update(cx, |t, cx| {
                t.desktop.store = s.desktop.store.clone();
                assert!(t.restore_snapshot("audit".into(), w, cx));
                let state = &t.hub.tools.pages.spreadsheet;
                let draft = state.local_overrides.values().next().unwrap();
                assert!(draft.conflict);
                assert_eq!(draft.raw, "UNSENT-AUDIT");
                assert_eq!(draft.base, "10");
                assert_eq!(draft.version, 1);
                assert_eq!(t.selected(Sheets), "wb");
            });
        })
    });
}
