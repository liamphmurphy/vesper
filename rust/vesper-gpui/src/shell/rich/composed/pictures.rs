//! Picture templates. The reply picks the template and names what each
//! picture shows; every frame, size and fallback is decided here and in
//! `media_cards::frames`, the same way for every harness.
use super::*;
use crate::shell::rich::briefing::PreviewImageLoad as PictureState;
use gpui_kit_assets::IconName as Glyph;
use media_cards::frames::{self, Kind, Round};
use media_cards::{Pic, gallery::Shape, picture_states};

const GAP: f32 = 14.;

fn heading(title: &str) -> Option<Div> {
    (!title.trim().is_empty()).then(|| {
        strong(title.to_owned())
            .text_size(px(17.))
            .line_height(px(22.))
    })
}

fn badge(label: &str) -> Option<Div> {
    (!label.trim().is_empty()).then(|| {
        div()
            .flex_none()
            .px(px(12.))
            .py(px(3.))
            .rounded_full()
            .bg(rgb(hig::POSITIVE))
            .text_color(rgb(hig::GREEN))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .child(label.to_owned())
    })
}

fn line(text: &str, size: f32, tone: u32) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(size))
        .text_color(rgb(tone))
        .child(text.to_owned())
}

/// A frame of `kind` that fits a box `size` points tall (or wide, for wide
/// kinds), so thumbnails in one template line up.
fn thumb_size(kind: Kind, size: f32, widest: f32) -> (f32, f32) {
    let ratio = kind.ratio();
    if ratio >= 1. {
        let w = (size * ratio).min(widest);
        (w, w / ratio)
    } else {
        (size, size / ratio)
    }
}

/// The Subject card's frame: about 184 points tall, wide kinds wider.
fn subject_size(kind: Kind) -> (f32, f32) {
    match kind {
        Kind::Person => (138., 184.),
        Kind::Poster | Kind::Book => (124., 186.),
        Kind::Album | Kind::Product | Kind::Logo => (168., 168.),
        Kind::Artwork | Kind::Food => (184., 138.),
        Kind::Video => (256., 144.),
        Kind::Photo | Kind::Group | Kind::Place => (240., 160.),
        Kind::Face => (138., 138.),
    }
}

/// A lone Image between paragraphs: as wide as a photo needs, never taller
/// than a portrait card.
fn lone_size(kind: Kind, width: f32) -> (f32, f32) {
    let ratio = kind.ratio();
    if ratio >= 1. {
        let w = width.min(480.);
        (w, w / ratio)
    } else {
        let h = (width / ratio).min(280.);
        (h * ratio, h)
    }
}

impl View<'_> {
    pub(super) fn pic(&self, n: &Part) -> Pic {
        let (url, source, title) = match self.layout.doc.resources.get(&n.id) {
            Some(Resource::Artwork {
                url, source, title, ..
            }) => (url.as_str(), source.as_str(), title.as_str()),
            _ => (n.get("url"), "", n.get("query")),
        };
        let usable = url.starts_with("https://") && safe_link(url);
        Pic {
            url: usable.then(|| url.to_owned()),
            source: source.to_owned(),
            title: title.to_owned(),
            pending: !usable && self.pending_resources && n.get("url").is_empty(),
        }
    }

    fn images(n: &Part) -> impl Iterator<Item = &Part> {
        n.children.iter().filter(|c| c.tag == "Image")
    }

    /// The template's kind, else the kind most of its pictures name. One
    /// template holds one kind, so its frames always match.
    pub(super) fn template_kind(n: &Part) -> Kind {
        if let Some(kind) = Kind::parse(n.get("kind")) {
            return kind;
        }
        let mut seen: Vec<(Kind, usize)> = Vec::new();
        n.walk(&mut |c| {
            if c.tag == "Image" {
                let kind = Kind::of(c.get("kind"), None, c.get("artist"));
                match seen.iter_mut().find(|(k, _)| *k == kind) {
                    Some((_, count)) => *count += 1,
                    None => seen.push((kind, 1)),
                }
            }
        });
        // Ties go to the first kind written.
        let mut best: Option<(Kind, usize)> = None;
        for (kind, count) in seen {
            if best.is_none_or(|(_, top)| count > top) {
                best = Some((kind, count));
            }
        }
        best.map_or(Kind::Photo, |(kind, _)| kind)
    }

    /// The pictures of `n` with their load states, in order.
    fn loaded(&self, n: &Part, w: &mut Window, cx: &mut App) -> Vec<(Pic, PictureState)> {
        let pics: Vec<Pic> = Self::images(n).map(|i| self.pic(i)).collect();
        let states = picture_states(self.reply, &pics.iter().collect::<Vec<_>>(), w, cx);
        pics.into_iter().zip(states).collect()
    }

    /// The picture a slot shows: its first that hasn't failed, so a spare
    /// stands in only for a known-bad one.
    fn chosen(&self, n: &Part, w: &mut Window, cx: &mut App) -> Option<(Pic, PictureState)> {
        let mut loaded = self.loaded(n, w, cx);
        if loaded.is_empty() {
            return None;
        }
        let states: Vec<_> = loaded.iter().map(|(_, s)| s.clone()).collect();
        Some(loaded.swap_remove(frames::first_usable(&states)))
    }

    /// A plain frame for a thumbnail; a click opens the picture's page.
    #[allow(clippy::too_many_arguments)]
    fn thumbnail(
        &self,
        chosen: Option<&(Pic, PictureState)>,
        kind: Kind,
        (width, height): (f32, f32),
        round: Round,
        key: (&'static str, usize),
        w: &mut Window,
        cx: &mut App,
    ) -> Stateful<Div> {
        let failed = PictureState::Failed;
        let state = chosen.map_or(&failed, |(_, s)| s);
        let link = chosen.and_then(|(pic, _)| {
            [pic.source.as_str(), pic.url.as_deref().unwrap_or_default()]
                .into_iter()
                .find(|u| safe_link(u))
                .map(str::to_owned)
        });
        let title = chosen.map(|(pic, _)| pic.title.clone()).unwrap_or_default();
        let (name, index) = key;
        div()
            .id(key)
            .debug_selector(move || format!("{name}-{index}"))
            .flex_none()
            .w(px(width))
            .h(px(height))
            .child(frames::frame(state, kind, round, key.1, w, cx))
            .when_some(link, |d, url| {
                let label = if title.is_empty() {
                    url.clone()
                } else {
                    title.clone()
                };
                d.cursor_pointer()
                    .tooltip(move |w, cx| {
                        gpui_component::tooltip::Tooltip::new(label.clone()).build(w, cx)
                    })
                    .on_click(move |_, _, cx| cx.open_url(&url))
            })
    }

    /// The prose and facts of a Subject or Item.
    fn details(&self, n: &Part, width: f32, w: &mut Window, cx: &mut App) -> Div {
        let mut out = stack().gap_1().min_w_0();
        let facts: Vec<_> = n.children.iter().filter(|c| c.tag == "Fact").collect();
        if !facts.is_empty() {
            let mut grid = stack().gap(px(6.)).min_w_0();
            for fact in facts {
                grid = grid.child(
                    div()
                        .flex()
                        .gap_3()
                        .min_w_0()
                        .text_size(px(15.))
                        .child(
                            div()
                                .flex_none()
                                .min_w(px(74.))
                                .text_color(rgb(MUTED))
                                .child(fact.get("label").to_owned()),
                        )
                        .child(div().flex_1().min_w_0().child(fact.get("value").to_owned())),
                );
            }
            out = out.child(grid);
        }
        for text in n.children.iter().filter(|c| c.tag == "#") {
            out = out.child(self.node(text, width, w, cx));
        }
        out
    }

    pub(super) fn template(&self, n: &Part, width: f32, w: &mut Window, cx: &mut App) -> Div {
        let id = n.id;
        let body = match n.tag.as_str() {
            "Subject" => self.subject(n, width, w, cx),
            "Gallery" => self.gallery(n, w, cx),
            "List" => self.list(n, width, w, cx),
            "Shelf" => self.shelf(n, width, w, cx),
            "People" => self.people(n, width, w, cx),
            _ => self.compare(n, width, w, cx),
        };
        let tag = n.tag.to_lowercase();
        stack()
            .gap(px(10.))
            .min_w_0()
            .children(heading(n.get("title")).filter(|_| n.tag != "Subject"))
            .child(body)
            .debug_selector(move || format!("ui-{tag}-{id}"))
    }

    /// A lone Image. In a Row or Grid every Image shares the most common
    /// kind's frame, so side-by-side pictures always match in height.
    pub(super) fn lone_image(&self, n: &Part, width: f32, w: &mut Window, cx: &mut App) -> Div {
        let shared = self.shared_kind.get();
        let kind = shared.unwrap_or_else(|| Kind::of(n.get("kind"), None, n.get("artist")));
        let pic = self.pic(n);
        let state = picture_states(self.reply, &[&pic], w, cx).remove(0);
        let shape = if shared.is_some() {
            Shape::Fit(kind.ratio())
        } else {
            let (fw, fh) = lone_size(kind, width);
            Shape::Single(fw, fh)
        };
        let id = n.id;
        let image = media_cards::framed(self.reply, vec![(pic, state)], kind, shape, w, cx)
            .debug_selector(move || format!("ui-image-{id}"));
        match self.layout.doc.resources.get(&n.id) {
            Some(Resource::Artwork { artist, .. }) if !artist.is_empty() => {
                stack().child(image).child(muted(artist.clone()))
            }
            _ => image,
        }
    }

    fn subject(&self, n: &Part, width: f32, w: &mut Window, cx: &mut App) -> Div {
        let kind = Self::template_kind(n);
        let (fw, fh) = subject_size(kind);
        let loaded = self.loaded(n, w, cx);
        let photo = (!loaded.is_empty()).then(|| {
            let states: Vec<_> = loaded.iter().map(|(_, s)| s.clone()).collect();
            let first = frames::first_usable(&states);
            let one = loaded.into_iter().nth(first).into_iter().collect();
            media_cards::framed(self.reply, one, kind, Shape::Single(fw, fh), w, cx)
                .debug_selector(|| "subject-photo".into())
        });
        let stacked = photo.is_some() && width < fw + 22. + 240.;
        let text_width = if photo.is_some() && !stacked {
            width - fw - 22.
        } else {
            width
        };
        let title = n.get("title");
        let info = stack()
            .gap(px(4.))
            .flex_1()
            .min_w_0()
            .when(!title.is_empty(), |d| {
                d.child(
                    strong(title.to_owned())
                        .text_size(px(26.))
                        .line_height(px(32.)),
                )
            })
            .when(!n.get("subtitle").is_empty(), |d| {
                d.child(line(n.get("subtitle"), 15., MUTED))
            })
            .children(badge(n.get("badge")).map(|b| div().flex().pt_1().pb_2().child(b)))
            .child(self.details(n, text_width, w, cx).pt_1());
        div()
            .flex()
            .gap(px(22.))
            .min_w_0()
            .items_start()
            .when(stacked, |d| d.flex_col().gap_3())
            .children(photo)
            .child(info)
    }

    fn gallery(&self, n: &Part, w: &mut Window, cx: &mut App) -> Div {
        let kind = Self::template_kind(n);
        let loaded = self.loaded(n, w, cx);
        // Every picture failed: keep the prose and show nothing.
        if loaded.is_empty()
            || loaded
                .iter()
                .all(|(_, s)| matches!(s, PictureState::Failed))
        {
            return div();
        }
        media_cards::framed(self.reply, loaded, kind, Shape::Tiles, w, cx)
    }

    fn list(&self, n: &Part, width: f32, w: &mut Window, cx: &mut App) -> Div {
        let kind = Self::template_kind(n);
        let size = thumb_size(kind, 80., 144.);
        let items: Vec<_> = n.children.iter().filter(|c| c.tag == "Item").collect();
        let chosen: Vec<_> = items.iter().map(|item| self.chosen(item, w, cx)).collect();
        let states: Vec<_> = chosen.iter().map(|c| c.as_ref().map(|(_, s)| s)).collect();
        let any = states.iter().any(Option::is_some);
        let thumbs = any
            && !frames::drop_thumbnails(
                &states
                    .iter()
                    .map(|s| s.unwrap_or(&PictureState::Failed))
                    .collect::<Vec<_>>(),
            );
        let text_width = if thumbs { width - size.0 - 20. } else { width };
        let mut rows = stack().gap(px(20.)).min_w_0();
        for (i, (item, pick)) in items.into_iter().zip(&chosen).enumerate() {
            let mut info = stack()
                .gap(px(3.))
                .flex_1()
                .min_w_0()
                .child(line(item.get("title"), 15.5, TEXT).font_weight(FontWeight::SEMIBOLD))
                .when(!item.get("subtitle").is_empty(), |d| {
                    d.child(line(item.get("subtitle"), 13.5, MUTED))
                })
                .children(badge(item.get("badge")).map(|b| div().flex().pt_1().child(b)));
            info = info.child(self.details(item, text_width, w, cx).text_size(px(14.5)));
            rows = rows.child(
                div()
                    .flex()
                    .gap(px(20.))
                    .items_start()
                    .min_w_0()
                    .when(thumbs, |d| {
                        d.child(self.thumbnail(
                            pick.as_ref(),
                            kind,
                            size,
                            [10.; 4],
                            ("list-thumb", i),
                            w,
                            cx,
                        ))
                    })
                    .child(info),
            );
        }
        rows
    }

    fn shelf(&self, n: &Part, width: f32, w: &mut Window, cx: &mut App) -> Div {
        let kind = Self::template_kind(n);
        let (tw, th) = match kind {
            Kind::Album | Kind::Product | Kind::Logo | Kind::Face => (150., 150.),
            k if k.ratio() < 1. => thumb_size(k, 130., 130.),
            k => (200., 200. / k.ratio()),
        };
        let items: Vec<_> = n.children.iter().filter(|c| c.tag == "Item").collect();
        let count = items.len();
        let mut strip = div()
            .id(("shelf", n.id))
            .flex()
            .gap(px(GAP))
            .min_w_0()
            .w_full()
            .overflow_x_scroll();
        let scroll = w.use_keyed_state("shelf-scroll", cx, |_, _| ScrollHandle::new());
        let handle = scroll.read(cx).clone();
        strip = strip.track_scroll(&handle);
        for (i, item) in items.into_iter().enumerate() {
            let pick = self.chosen(item, w, cx);
            strip = strip.child(
                stack()
                    .flex_none()
                    .w(px(tw))
                    .gap(px(2.))
                    .child(self.thumbnail(
                        pick.as_ref(),
                        kind,
                        (tw, th),
                        [12.; 4],
                        ("shelf-tile", i),
                        w,
                        cx,
                    ))
                    .child(
                        line(item.get("title"), 14.5, TEXT)
                            .pt(px(8.))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(!item.get("subtitle").is_empty(), |d| {
                        d.child(line(item.get("subtitle"), 13., MUTED))
                    }),
            );
        }
        let overflow = count as f32 * (tw + GAP) - GAP > width;
        scrolled(strip, overflow, handle, tw + GAP, th)
    }

    fn people(&self, n: &Part, width: f32, w: &mut Window, cx: &mut App) -> Div {
        let items: Vec<_> = n.children.iter().filter(|c| c.tag == "Item").collect();
        let count = items.len().max(1);
        // Up to five share the width; more scroll sideways like a shelf.
        let col = if count <= 5 {
            (width / count as f32).max(96.)
        } else {
            136.
        };
        let mut strip = div()
            .id(("people", n.id))
            .flex()
            .min_w_0()
            .w_full()
            .overflow_x_scroll();
        let scroll = w.use_keyed_state("people-scroll", cx, |_, _| ScrollHandle::new());
        let handle = scroll.read(cx).clone();
        strip = strip.track_scroll(&handle);
        for (i, item) in items.into_iter().enumerate() {
            let pick = self.chosen(item, w, cx);
            strip = strip.child(
                stack()
                    .flex_none()
                    .w(px(col))
                    .items_center()
                    .gap(px(2.))
                    .px_1()
                    .child(self.thumbnail(
                        pick.as_ref(),
                        Kind::Face,
                        (76., 76.),
                        [38.; 4],
                        ("person", i),
                        w,
                        cx,
                    ))
                    .child(
                        div()
                            .pt(px(10.))
                            .w_full()
                            .text_center()
                            .line_clamp(2)
                            .text_size(px(14.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(item.get("title").to_owned()),
                    )
                    .when(!item.get("subtitle").is_empty(), |d| {
                        d.child(
                            div()
                                .w_full()
                                .text_center()
                                .truncate()
                                .text_size(px(13.))
                                .text_color(rgb(MUTED))
                                .child(item.get("subtitle").to_owned()),
                        )
                    }),
            );
        }
        scrolled(
            strip,
            count > 5 && col * count as f32 > width,
            handle,
            col,
            76.,
        )
    }

    fn compare(&self, n: &Part, width: f32, w: &mut Window, cx: &mut App) -> Div {
        let kind = Self::template_kind(n);
        let items: Vec<_> = n
            .children
            .iter()
            .filter(|c| c.tag == "Item")
            .take(4)
            .collect();
        let count = items.len().max(1) as f32;
        // Spec labels in first-seen order, so every column lines up.
        let mut labels: Vec<&str> = Vec::new();
        for item in &items {
            for fact in item.children.iter().filter(|c| c.tag == "Fact") {
                if !labels.contains(&fact.get("label")) {
                    labels.push(fact.get("label"));
                }
            }
        }
        let gutter = if labels.is_empty() { 0. } else { 150. };
        let col = (width - gutter - 16. * (count - 1.)) / count;
        let stacked = col < 130.;
        // Both columns share one frame, never wider than the column.
        let frame = if kind.ratio() >= 1. {
            let h = (col.clamp(1., 200.) / kind.ratio()).min(120.);
            (h * kind.ratio(), h)
        } else {
            thumb_size(kind, 120., 120.)
        };
        let pictured = items.iter().any(|item| Self::images(item).next().is_some());
        let value = |item: &Part, label: &str| {
            item.children
                .iter()
                .find(|c| c.tag == "Fact" && c.get("label") == label)
                .map(|c| c.get("value").to_owned())
                .unwrap_or_else(|| "—".into())
        };
        let mut heads = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let pick = self.chosen(item, w, cx);
            let mut head = stack()
                .gap(px(2.))
                .min_w_0()
                .when(pictured, |d| {
                    d.child(
                        self.thumbnail(pick.as_ref(), kind, frame, [14.; 4], ("compare", i), w, cx)
                            .mb(px(10.)),
                    )
                })
                .child(line(item.get("title"), 15.5, TEXT).font_weight(FontWeight::SEMIBOLD))
                .when(!item.get("subtitle").is_empty(), |d| {
                    d.child(line(item.get("subtitle"), 13.5, MUTED))
                })
                .children(badge(item.get("badge")).map(|b| div().flex().pt_1().child(b)));
            for text in item.children.iter().filter(|c| c.tag == "#") {
                head = head.child(self.node(text, col, w, cx).text_size(px(14.5)));
            }
            if stacked {
                for label in &labels {
                    head = head.child(
                        div()
                            .flex()
                            .gap_3()
                            .text_size(px(14.5))
                            .child(div().text_color(rgb(MUTED)).child(label.to_string()))
                            .child(div().flex_1().min_w_0().child(value(item, label))),
                    );
                }
            }
            heads.push(head);
        }
        if stacked {
            return stack().gap(px(20.)).min_w_0().children(heads);
        }
        let mut table = stack().min_w_0().child(
            div()
                .flex()
                .gap(px(16.))
                .pb(px(14.))
                .child(div().flex_none().w(px(gutter - 16.).max(px(0.))))
                .children(heads.into_iter().map(|h| h.flex_1().min_w_0())),
        );
        for label in &labels {
            table = table.child(
                div()
                    .flex()
                    .gap(px(16.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(rgb(hig::LINE))
                    .text_size(px(14.5))
                    .child(
                        div()
                            .flex_none()
                            .w(px(gutter - 16.).max(px(0.)))
                            .text_size(px(14.))
                            .text_color(rgb(MUTED))
                            .child(label.to_string()),
                    )
                    .children(
                        items
                            .iter()
                            .map(|item| div().flex_1().min_w_0().child(value(item, label))),
                    ),
            );
        }
        if !labels.is_empty() {
            table = table.child(div().h(px(1.)).bg(rgb(hig::LINE)));
        }
        table
    }
}

/// A sideways strip with an edge fade and an arrow when it overflows.
fn scrolled(
    strip: Stateful<Div>,
    overflow: bool,
    handle: ScrollHandle,
    step: f32,
    tile: f32,
) -> Div {
    let mut clear = rgb(BG);
    clear.a = 0.;
    div()
        .relative()
        .min_w_0()
        .w_full()
        .child(strip)
        .when(overflow, |d| {
            d.child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom_0()
                    .w(px(70.))
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(clear, 0.),
                        linear_color_stop(rgb(BG), 1.),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .right(px(1.))
                    .top(px(tile / 2. - 17.))
                    .child(
                        Button::new("shelf-next")
                            .rounded_full()
                            .size(px(34.))
                            .bg(rgb(hig::CHROME))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .icon(Glyph::ChevronRight)
                            .tooltip("Show more")
                            .accessibility_label("Show more")
                            .on_click(move |_, w, _| {
                                let offset = handle.offset();
                                handle.set_offset(point(offset.x - px(step * 2.), offset.y));
                                w.refresh();
                            }),
                    ),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_follow_the_kind_not_the_picture() {
        assert_eq!(subject_size(Kind::Person), (138., 184.));
        assert_eq!(thumb_size(Kind::Video, 80., 144.), (142.22223, 80.));
        assert_eq!(thumb_size(Kind::Poster, 80., 144.), (80., 120.));
        assert_eq!(thumb_size(Kind::Album, 80., 144.), (80., 80.));
        assert_eq!(lone_size(Kind::Person, 680.), (210., 280.));
        assert_eq!(lone_size(Kind::Video, 300.), (300., 168.75));
    }

    #[test]
    fn a_template_without_a_kind_takes_its_pictures_kind() {
        let doc = ui::parse(
            r#"<Shelf><Item title="A"><Image query="A" artist="X"/></Item><Item title="B"><Image query="B" artist="X"/></Item><Item title="C"><Image url="https://a.example/c" kind="person"/></Item></Shelf><Gallery kind="place"><Image url="https://a.example/p" kind="person"/></Gallery>"#,
            false,
        )
        .unwrap();
        assert_eq!(View::template_kind(&doc.root.children[0]), Kind::Album);
        assert_eq!(View::template_kind(&doc.root.children[1]), Kind::Place);
    }
}
