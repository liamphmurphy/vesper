use super::*;
use gpui_component::input::InputEvent;
use vesper_client_knowledge::editor::table::{
    DEFAULT_COLUMN_WIDTH, TableAlignment, TableCellCoordinate as Cell, TableModel, parse_tables,
};

pub(super) struct Grid {
    table: TableModel,
    active: Cell,
    input: Entity<InputState>,
    scroll: ScrollHandle,
}

#[derive(Clone, Copy)]
enum Change {
    Type,
    Select(Cell),
    Tab(bool),
    AddRow,
    RemoveRow,
    AddColumn,
    RemoveColumn,
    Align,
    Close,
}

const CELL_HEIGHT: f32 = 32.;
const CELL_WIDTH: f32 = DEFAULT_COLUMN_WIDTH as f32;

impl Grid {
    pub(super) fn current(&self, source: &str) -> bool {
        source.get(self.table.utf8_byte_start..self.table.utf8_byte_end)
            == Some(self.table.original_raw_text.as_str())
    }

    fn focus(&self, w: &mut Window, cx: &mut Context<Workspace>) {
        self.input.update(cx, |state, cx| {
            state.set_value(self.table.cell_text(self.active).to_owned(), w, cx);
            state.focus(w, cx);
            state.select_all(w, cx);
        });
        // Rows span every column. Scrolling to the whole row would reset the
        // horizontal offset each time Tab moves to a cell off the right edge.
        let bounds = self.scroll.bounds().size;
        let current = self.scroll.offset();
        let reveal = |offset: Pixels, size: Pixels, index: usize, step: f32| {
            let start = px(index as f32 * step);
            let end = start + px(step);
            if start + offset < px(0.) {
                -start
            } else if end + offset > size {
                size - end
            } else {
                offset
            }
        };
        if bounds.width > px(0.) && bounds.height > px(0.) {
            self.scroll.set_offset(point(
                reveal(current.x, bounds.width, self.active.column, CELL_WIDTH),
                reveal(current.y, bounds.height, self.active.row, CELL_HEIGHT),
            ));
        }
    }
}

impl Workspace {
    pub(super) fn edit_note_table(
        &mut self,
        offset: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.knowledge.editor.read(cx).value();
        let Some(table) = parse_tables(&text)
            .into_iter()
            .find(|t| (t.utf8_byte_start..t.utf8_byte_end).contains(&offset))
        else {
            return;
        };
        let input = cx.new(|cx| InputState::new(w, cx));
        cx.subscribe_in(&input, w, |this, field, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::Change)
                && this
                    .knowledge
                    .edit
                    .grid
                    .as_ref()
                    .is_some_and(|grid| field == &grid.input)
            {
                this.note_grid_change(Change::Type, w, cx);
            }
        })
        .detach();
        let grid = Grid {
            table,
            active: Cell { row: 0, column: 0 },
            input,
            scroll: ScrollHandle::new(),
        };
        self.dismiss_note_menu(cx);
        self.knowledge.edit.link_selection = None;
        grid.focus(w, cx);
        self.knowledge.edit.grid = Some(grid);
        cx.notify();
    }

    fn note_grid_change(&mut self, change: Change, w: &mut Window, cx: &mut Context<Self>) {
        let note = &mut self.knowledge;
        let Some(grid) = &mut note.edit.grid else {
            return;
        };
        if matches!(change, Change::Close) || !grid.current(&note.editor.read(cx).value()) {
            note.edit.grid = None;
            if note.edit.mode != Mode::Preview {
                note.editor.focus_handle(cx).focus(w, cx);
            }
            cx.notify();
            return;
        }
        let table = &mut grid.table;
        let Cell { row, column } = grid.active;
        match change {
            Change::Type => {
                table.set_cell_text(grid.input.read(cx).value().to_string(), grid.active)
            }
            Change::Select(coord) => grid.active = coord,
            Change::Tab(back) => grid.active = table.navigate_tab(grid.active, back),
            Change::AddRow => {
                table.add_row(Some(row), None);
                grid.active.row = row + 1;
            }
            Change::RemoveRow => {
                if row > 0 && table.remove_row(row - 1) {
                    grid.active.row = row.min(table.rows.len());
                }
            }
            Change::AddColumn => {
                table.add_column(
                    Some(column + 1),
                    "Column".into(),
                    TableAlignment::None,
                    DEFAULT_COLUMN_WIDTH,
                );
                grid.active.column += 1;
            }
            Change::RemoveColumn => {
                if table.remove_column(column) {
                    grid.active.column = column.min(table.column_count() - 1);
                }
            }
            Change::Align => table.set_alignment(
                match table.alignments[column] {
                    TableAlignment::None => TableAlignment::Left,
                    TableAlignment::Left => TableAlignment::Center,
                    TableAlignment::Center => TableAlignment::Right,
                    TableAlignment::Right => TableAlignment::None,
                },
                column,
            ),
            Change::Close => return,
        }
        if table.is_dirty {
            // Keep the main editor authoritative even while a cell has focus.
            let markdown = table.serialize_markdown();
            note.editor.update(cx, |state, cx| {
                state.set_selected_range(table.utf8_byte_start..table.utf8_byte_end, cx);
                state.replace(markdown.clone(), w, cx);
                state.set_selected_range(table.utf8_byte_start..table.utf8_byte_start, cx);
            });
            table.utf8_byte_end = table.utf8_byte_start + markdown.len();
            table.original_raw_text = markdown;
            table.is_dirty = false;
        }
        if !matches!(change, Change::Type) {
            grid.focus(w, cx);
        }
        cx.notify();
    }

    pub(super) fn note_table_grid(&self, grid: &Grid, cx: &mut Context<Self>) -> Div {
        let table = &grid.table;
        let button =
            |title: &'static str, action: Change| {
                Button::new(title).small().ghost().label(title).on_click(
                    cx.listener(move |this, _, w, cx| this.note_grid_change(action, w, cx)),
                )
            };
        let bar = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(SURFACE))
            .child(button("+ Row", Change::AddRow))
            .child(button("− Row", Change::RemoveRow).disabled(grid.active.row == 0))
            .child(button("+ Column", Change::AddColumn))
            .child(button("− Column", Change::RemoveColumn).disabled(table.column_count() <= 1))
            .child(
                button(
                    match table.alignments[grid.active.column] {
                        TableAlignment::None => "Align",
                        TableAlignment::Left => "Align left",
                        TableAlignment::Center => "Align center",
                        TableAlignment::Right => "Align right",
                    },
                    Change::Align,
                )
                .tooltip("Cycle column alignment"),
            )
            .child(div().flex_1())
            .child(button("Done", Change::Close));
        let mut body = div()
            .id("note-table-scroll")
            .max_h(px(184.))
            .overflow_scroll()
            .track_scroll(&grid.scroll);
        for row in 0..table.total_row_count() {
            let mut line = div()
                .flex()
                .w(px(CELL_WIDTH * table.column_count() as f32))
                .when(row == 0, |line| {
                    line.bg(rgb(SURFACE)).font_weight(FontWeight::SEMIBOLD)
                });
            for column in 0..table.column_count() {
                let coord = Cell { row, column };
                let cell = div()
                    .w(px(CELL_WIDTH))
                    .h(px(CELL_HEIGHT))
                    .when(table.alignments[column] == TableAlignment::Center, |cell| {
                        cell.text_center()
                    })
                    .when(table.alignments[column] == TableAlignment::Right, |cell| {
                        cell.text_right()
                    })
                    .flex_shrink_0()
                    .border_b_1()
                    .border_r_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .items_center();
                line = if coord == grid.active {
                    line.child(cell.child(Input::new(&grid.input).small().aria_label("Table cell")))
                } else {
                    line.child(
                        cell.id(("note-cell", row * table.column_count() + column))
                            .px_2()
                            .cursor_text()
                            .hover(|v| v.bg(rgb(BORDER)))
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .child(table.cell_text(coord).to_owned()),
                            )
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.note_grid_change(Change::Select(coord), w, cx)
                            })),
                    )
                };
            }
            body = body.child(line);
        }
        div()
            .w_full()
            .text_xs()
            .border_b_1()
            .border_color(rgb(BORDER))
            .capture_action(cx.listener(|this, _: &IndentInline, w, cx| {
                cx.stop_propagation();
                this.note_grid_change(Change::Tab(false), w, cx);
            }))
            .capture_action(cx.listener(|this, _: &OutdentInline, w, cx| {
                cx.stop_propagation();
                this.note_grid_change(Change::Tab(true), w, cx);
            }))
            .capture_action(cx.listener(|this, _: &Escape, w, cx| {
                cx.stop_propagation();
                this.note_grid_change(Change::Close, w, cx);
            }))
            .child(bar)
            .child(body)
    }
}
