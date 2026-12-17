use super::*;
use jiff::{Timestamp, Zoned, civil::Date};
use std::ops::Range;

pub(super) fn day(it: &Value) -> Option<Date> {
    field(it, "created_at")
        .parse::<Timestamp>()
        .ok()
        .map(|t| t.to_zoned(jiff::tz::TimeZone::system()).date())
}
fn day_name(date: Date) -> String {
    let today = Zoned::now().date();
    if date == today {
        "Today".into()
    } else if date.tomorrow().ok() == Some(today) {
        "Yesterday".into()
    } else {
        date.strftime("%b %-d, %Y").to_string()
    }
}
pub(super) fn format(it: &Value) -> String {
    let badge = logic::type_badge(field(it, "filename"));
    if badge == "FILE" {
        field(it, "kind").to_uppercase()
    } else {
        badge
    }
}

impl Library {
    pub(super) fn heading(&self) -> &'static str {
        let sections = if self.projects {
            &PROJECTS[..]
        } else {
            &KINDS[..]
        };
        sections
            .iter()
            .find(|(kind, _)| *kind == self.kind)
            .map_or("Library", |(_, name)| name)
    }
    pub(super) fn rows(&self, cols: usize) -> Vec<(Range<usize>, Option<Date>)> {
        let mut rows = Vec::new();
        let mut i = 0;
        while i < self.visible.len() {
            let date = if self.kind == "recent" && !self.list && !self.by_name {
                self.days[i]
            } else {
                None
            };
            let mut end = (i + cols).min(self.visible.len());
            if date.is_some() {
                end = (i + 1..end)
                    .find(|&ix| self.days[ix] != date)
                    .unwrap_or(end);
            }
            rows.push((i..end, date.filter(|_| i == 0 || self.days[i - 1] != date)));
            i = end;
        }
        rows
    }
    pub(super) fn thumbnail_tile(&self, v: &Value, small: bool) -> Div {
        let id = field(v, "id");
        let kind = field(v, "kind");
        let photo = self.thumbnail(id);
        let mut preview = stack()
            .relative()
            .overflow_hidden()
            .rounded(px(if small { 6. } else { 10. }))
            .items_center()
            .justify_center()
            .bg(rgb(hig::SUNKEN));
        if let Some(Ok(image)) = photo {
            preview = preview.child(
                img(image.clone())
                    .size_full()
                    .rounded(px(if small { 6. } else { 10. }))
                    .object_fit(if media::kind(v) == Some(media::Kind::Pdf) {
                        ObjectFit::Contain
                    } else {
                        ObjectFit::Cover
                    }),
            )
        } else if kind == "audio" && !array(v, "peaks").is_empty() {
            let peaks = array(v, "peaks");
            let max = peaks
                .iter()
                .filter_map(Value::as_u64)
                .max()
                .unwrap_or(1)
                .max(1) as f32;
            let bars = if small { 12 } else { 42 };
            let waveform = div()
                .flex()
                .gap(px(2.))
                .items_center()
                .children((0..bars).map(|i| {
                    let peak = peaks[i * peaks.len() / bars].as_u64().unwrap_or(0) as f32;
                    div()
                        .rounded_full()
                        .bg(rgb(GREEN))
                        .w(px(2.))
                        .h(px(3. + peak / max * if small { 20. } else { 60. }))
                }));
            preview = preview.bg(rgb(hig::POSITIVE)).child(waveform)
        } else if !small && (kind == "link" || self.kind == "moment") {
            preview = preview.child(
                muted(string(v, if kind == "link" { "note" } else { "summary" }))
                    .p_3()
                    .overflow_hidden(),
            )
        } else {
            let glyph = match kind {
                "video" => Glyph::Video,
                "image" => Glyph::Images,
                "audio" => Glyph::AudioWaveform,
                "link" => Glyph::Link,
                "diagram" => Glyph::Workflow,
                _ => Glyph::FileText,
            };
            preview = preview
                .gap_2()
                .child(hig::icon(glyph, BLUE, if small { 18. } else { 28. }))
                .when(!small, |p| {
                    p.child(muted(if photo.is_some() {
                        "Preview unavailable".to_owned()
                    } else {
                        format(v)
                    }))
                })
        }
        if matches!(kind, "video" | "audio") {
            let duration = n(v, "duration_ms");
            preview = preview.child(
                row()
                    .absolute()
                    .bottom_1()
                    .right_1()
                    .gap_1()
                    .rounded_md()
                    .px_1()
                    .py(px(2.))
                    .bg(rgb(0x101018).opacity(0.82))
                    .child(hig::icon(Glyph::Play, 0xffffff, 12.))
                    .when(!small && duration > 0, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(rgb(0xffffff))
                                .child(logic::clock(duration)),
                        )
                    }),
            )
        }
        preview
    }
}

impl Workspace {
    pub(super) fn grid_row(
        &mut self,
        range: Range<usize>,
        date: Option<Date>,
        cols: usize,
        width: f32,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Div {
        let l = &self.hub.library;
        let list = l.list || l.projects;
        let grouped = l.kind == "recent" && !list && !l.by_name;
        let mut line = row().w_full().px_6().gap_4().flex_1();
        let tile_width = ((width - 48. - 16. * (cols - 1) as f32) / cols as f32).max(1.);
        let count = range.len();
        for ix in range {
            let l = &self.hub.library;
            let Some(v) = l.visible.get(ix).and_then(|&i| l.items.get(i)) else {
                continue;
            };
            let id = string(v, "id");
            let selected = l.selected.selected.contains(&id);
            let kind = field(v, "kind");
            let meta = if l.projects {
                format!(
                    "{}  ·  {}",
                    field(v, "type").to_uppercase(),
                    field(v, "summary")
                )
            } else if kind == "link" {
                string(v, "url")
            } else if l.kind == "moment" {
                string(v, "summary")
            } else {
                let badge = format(v);
                let detail = v["detail"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&badge);
                logic::file_meta(Some(detail), n(v, "size_bytes"))
            };
            let name = title(v);
            let caption = label(if selected {
                format!("✓  {name}")
            } else {
                name.clone()
            })
            .text_size(px(14.))
            .truncate();
            let mut tile = if list {
                row()
                    .px_2()
                    .gap_3()
                    .when(!l.projects, |d| {
                        d.child(l.thumbnail_tile(v, true).w(px(70.)).h(px(44.)).flex_none())
                    })
                    .child(
                        stack()
                            .flex_1()
                            .child(caption)
                            .when(l.projects || width < 650., |d| {
                                d.child(muted(meta.clone()).truncate())
                            }),
                    )
                    .when(!l.projects && width >= 650., |d| {
                        d.child(muted(format(v)).w(px(72.)).truncate())
                            .child(muted(logic::format_bytes(n(v, "size_bytes"))).w(px(88.)))
                            .when(width >= 840., |d| {
                                d.child(muted(string(v, "chat_title")).w(px(172.)).truncate())
                            })
                            .child(
                                muted(l.days[ix].map(day_name).unwrap_or_default())
                                    .w(px(116.))
                                    .truncate(),
                            )
                    })
            } else {
                stack()
                    .p_1()
                    .gap_1()
                    .child(l.thumbnail_tile(v, false).flex_1())
                    .child(caption)
                    .child(muted(meta).truncate())
            };
            tile = tile
                .w(px(tile_width))
                .flex_none()
                .overflow_hidden()
                .h_full()
                .rounded_lg()
                .border_1()
                .border_color(if selected {
                    rgb(BLUE).into()
                } else {
                    gpui::transparent_black()
                })
                .when(selected, |t| t.bg(rgb(hig::SELECTED)));
            if !l.projects && l.thumbnail(&id).is_none() {
                let poster = v["has_poster"] == true;
                let pdf = media::kind(v) == Some(media::Kind::Pdf);
                if poster
                    || pdf
                    || matches!(media::kind(v), Some(media::Kind::Image | media::Kind::Svg))
                {
                    self.library_preview(&id, poster, w, cx)
                }
            }
            line = line.child(
                tile.id(("library-tile", ix))
                    .aria_label(name)
                    .focus(|v| v.border_color(rgb(BLUE)))
                    .cursor_pointer()
                    .hover(|v| v.bg(rgb(hig::HOVER)))
                    .role(Role::Button)
                    .tab_index(0)
                    .on_click(cx.listener(move |ws, e: &ClickEvent, w, cx| {
                        w.focus(&ws.focus, cx);
                        let l = &mut ws.hub.library;
                        let Some(it) = l.items.iter().find(|v| v["id"] == id) else {
                            return;
                        };
                        let modifier = if l.projects {
                            KlSelectionModifier::None
                        } else {
                            tap_modifier(
                                l.selecting,
                                e.modifiers().platform || e.modifiers().control,
                                e.modifiers().shift,
                            )
                        };
                        l.selected.click(&id, &l.ids(), modifier);
                        if modifier == KlSelectionModifier::None {
                            let item = it.clone();
                            ws.open_from_gallery(item, w, cx)
                        } else {
                            l.selecting = true
                        }
                        cx.notify()
                    })),
            );
        }
        for _ in count..cols {
            line = line.child(div().flex_1())
        }
        stack()
            .w(px(width))
            .h(px(if list {
                74.
            } else if grouped {
                245.
            } else {
                216.
            }))
            .py_1()
            .when(grouped, |d| {
                d.child(row().px_6().h(px(29.)).when_some(date, |d, date| {
                    d.child(label(day_name(date)).text_size(px(16.)).flex_1())
                        .child(muted(date.strftime("%B %-d").to_string()))
                }))
            })
            .child(line)
    }
    pub(super) fn library_layout_controls(&self, cx: &mut Cx) -> Div {
        let l = &self.hub.library;
        let mut modes = row().gap_0().p(px(2.)).rounded_md().bg(rgb(SURFACE));
        for (list, g, label) in [
            (false, Glyph::LayoutGrid, "Grid"),
            (true, Glyph::List, "List"),
        ] {
            modes = modes.child(
                Button::new(label)
                    .small()
                    .ghost()
                    .icon(hig::icon(g, if list == l.list { BLUE } else { MUTED }, 16.))
                    .tooltip(label)
                    .when(list == l.list, |b| b.bg(rgb(hig::SELECTED)))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let l = &mut s.hub.library;
                        l.list = list;
                        l.scroll = UniformListScrollHandle::new();
                        cx.notify()
                    })),
            )
        }
        row().child(modes).when(l.kind != "moment", |d| {
            d.child(
                button("library-sort", if l.by_name { "A–Z" } else { "Newest" })
                    .tooltip("Toggle sorting by name or date for loaded items")
                    .on_click(cx.listener(|s, _, _, cx| {
                        let l = &mut s.hub.library;
                        l.by_name ^= true;
                        l.refilter(cx);
                        l.scroll = UniformListScrollHandle::new();
                        cx.notify()
                    })),
            )
        })
    }
}
