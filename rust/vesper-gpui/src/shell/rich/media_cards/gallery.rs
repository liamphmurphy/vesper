//! One photo surface for authored galleries, picture templates and stored
//! previews: framed tiles inline, and the fullscreen viewer behind them.
use super::*;
mod actions;
use actions::Region;
use frames::{Kind, frame};

pub(in crate::shell::rich) struct Photo {
    // A later preview can change the order of the automatic gallery.
    pub key: String,
    pub item: cards::RbGalleryItem,
    pub picture: PictureState,
}

impl Photo {
    fn link(&self) -> Option<&str> {
        self.item
            .url
            .as_deref()
            .or(self.item.image.as_deref())
            .filter(|url| safe_link(url))
    }

    fn caption(&self) -> String {
        self.item
            .caption
            .clone()
            .unwrap_or_else(|| host(self.link().unwrap_or_default()))
    }

    fn dimensions(&self) -> Option<(u32, u32)> {
        match &self.picture {
            PictureState::Ready(_, dims) => dims.filter(|&(x, y)| x > 0 && y > 0),
            _ => None,
        }
    }
}

/// How the inline photos sit in the reply.
#[derive(Clone, Copy)]
pub(in crate::shell::rich) enum Shape {
    /// The Gallery template: tiles chosen by count, the rest behind +N.
    Tiles,
    /// One framed photo at a fixed size, as in a Subject card.
    Single(f32, f32),
    /// One framed photo across the width the caller gives it.
    Fit(f32),
}

pub(super) struct Album {
    pub photos: Vec<Photo>,
    pub kind: Kind,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub automatic: bool,
}

#[derive(Default)]
struct Selection {
    key: String,
    zoom: f32,
    pan: Point<Pixels>,
    drag: Option<Point<Pixels>>,
    marking: bool,
    region: Option<Region>,
    marked: std::collections::BTreeSet<String>,
}

impl Selection {
    fn select(state: &Entity<Self>, key: &str, cx: &mut App) {
        state.update(cx, |s, cx| {
            *s = Self {
                key: key.to_owned(),
                marked: std::mem::take(&mut s.marked),
                ..Self::default()
            };
            cx.notify();
        })
    }

    fn zoom(&mut self, value: f32) {
        self.zoom = value;
        self.drag = None;
        if value == 0. {
            self.pan = Point::default();
        }
    }
}

const GAP: f32 = 4.;
const RADIUS: f32 = 16.;
/// The transcript column the approved layouts are drawn for.
const MAX_WIDTH: f32 = 680.;

/// Tile frames by count. Photos share one shape chosen for the count so
/// every tile in a row has the same height; objects keep their own frame.
fn tile_ratio(kind: Kind, count: usize) -> f32 {
    if !kind.photographic() {
        return kind.ratio();
    }
    match count {
        1 => 16. / 9.,
        2 => 4. / 3.,
        3 => 5. / 4.,
        _ => 16. / 9.,
    }
}

/// Rows of tile indices: 2×2 for four or more photos, one row otherwise.
fn rows(kind: Kind, count: usize) -> Vec<Vec<usize>> {
    match count {
        0 => vec![],
        n if n >= 4 && kind.photographic() => vec![vec![0, 1], vec![2, 3]],
        n => vec![(0..n.min(4)).collect()],
    }
}

/// Outer corners of the whole block are rounded; inner ones stay square.
fn corners(row: usize, col: usize, rows: usize, cols: usize) -> [f32; 4] {
    let (top, bottom) = (row == 0, row + 1 == rows);
    let (left, right) = (col == 0, col + 1 == cols);
    [
        if top && left { RADIUS } else { 0. },
        if top && right { RADIUS } else { 0. },
        if bottom && right { RADIUS } else { 0. },
        if bottom && left { RADIUS } else { 0. },
    ]
}

impl Album {
    pub(super) fn render(self, media: &Media, shape: Shape, w: &mut Window, cx: &mut App) -> Div {
        if self.photos.is_empty() {
            return div();
        }
        let viewer = w.with_id("gallery", |w| viewer::Viewer::new(w, cx));
        let state = w.use_keyed_state("gallery-selection", cx, |_, _| Selection::default());
        // Keep keyboard origins alive while the overlay reserves the inline height.
        let focus = w.use_keyed_state("gallery-focus", cx, |_, cx| {
            std::array::from_fn::<_, 12, _>(|_| cx.focus_handle())
        });
        if viewer.full {
            return self.fullscreen(media, &viewer, &state, w, cx);
        }
        let count = self.photos.len();
        let layout = match shape {
            Shape::Tiles => rows(self.kind, count),
            Shape::Single(..) | Shape::Fit(_) => vec![vec![0]],
        };
        let last = layout.iter().flatten().copied().max().unwrap_or(0);
        let marks = state.clone();
        let tile = |index: usize, round: [f32; 4], w: &mut Window, cx: &mut App| {
            let photo = &self.photos[index];
            let label = format!("View photo {} of {count} · {}", index + 1, photo.caption());
            let key = photo.key.clone();
            let state = state.clone();
            let open = viewer.clone();
            let content = frame(&photo.picture, self.kind, round, index, w, cx);
            let opener = Button::new(("gallery-photo", index))
                .ghost()
                .cursor_pointer()
                .size_full()
                .p_0()
                .border_0()
                .rounded(px(0.))
                .when_some(focus.read(cx).get(index), |b, h| b.track_focus(h))
                .accessibility_label(label.clone())
                .tooltip(label)
                .debug_selector(|| {
                    if self.automatic {
                        format!("topic-image-tile-{index}")
                    } else {
                        format!("frame-{index}")
                    }
                })
                .child(div().relative().size_full().child(content).when(
                    count > 1 && index == last,
                    |d| {
                        d.child(
                            div()
                                .absolute()
                                .bottom_3()
                                .right_3()
                                .rounded_full()
                                .px_2()
                                .py_1()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .bg(rgb(hig::CHROME))
                                .text_color(rgb(TEXT))
                                .debug_selector(|| format!("gallery-count-{count}"))
                                .child(hig::icon(Glyph::Images, TEXT, 15.))
                                .child(count.to_string()),
                        )
                    },
                ))
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    Selection::select(&state, &key, cx);
                    open.toggle(w, cx);
                });
            let mut tile = div()
                .group("gallery-tile")
                .relative()
                .size_full()
                .child(opener);
            if let (Some(reply), Some(target)) = (media.reply, photo.target(None)) {
                let ask = Button::new(("ask-photo", index))
                    .small()
                    .rounded_full()
                    .icon(Glyph::MessageCircle)
                    .bg(rgb(hig::CHROME))
                    .debug_selector(move || format!("ask-photo-{index}"))
                    .accessibility_label("Ask about this photo")
                    .tooltip("Ask about this photo")
                    .opacity(0.)
                    .group_hover("gallery-tile", |b| b.opacity(1.))
                    .focus(|b| b.opacity(1.));
                let controls = div()
                    .absolute()
                    .top_1()
                    .left_1()
                    .right_1()
                    .flex()
                    .justify_between()
                    .child(actions::ask(ask, reply, vec![target], "", None));
                tile = tile.child(
                    controls.when(count > 1, |v| v.child(photo.pick(index, &marks, true, cx))),
                );
            }
            tile
        };
        let grid = match shape {
            Shape::Single(width, height) => div()
                .w(px(width))
                .h(px(height))
                .flex_none()
                .child(tile(0, [RADIUS.min(width / 8.); 4], w, cx)),
            Shape::Fit(ratio) => {
                div()
                    .w_full()
                    .aspect_ratio(ratio)
                    .child(tile(0, [RADIUS; 4], w, cx))
            }
            Shape::Tiles => {
                let ratio = tile_ratio(self.kind, count);
                let cols = layout.first().map_or(1, Vec::len);
                let lines = layout.len();
                // Objects keep their own frame, so a lone poster stays poster-sized.
                let max = if self.kind.photographic() {
                    MAX_WIDTH
                } else {
                    (220. * ratio.max(0.75) * cols as f32).min(MAX_WIDTH)
                };
                let mut grid = div()
                    .flex()
                    .flex_col()
                    .gap(px(GAP))
                    .w_full()
                    .max_w(px(max))
                    .debug_selector(move || format!("gallery-rows-{lines}"));
                for (r, line) in layout.iter().enumerate() {
                    let mut strip = div().flex().gap(px(GAP)).w_full().min_w_0();
                    for (c, &index) in line.iter().enumerate() {
                        let round = corners(r, c, layout.len(), line.len());
                        strip = strip.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .aspect_ratio(ratio)
                                .child(tile(index, round, w, cx)),
                        );
                    }
                    grid = grid.child(strip);
                }
                grid
            }
        };
        let chosen = self
            .photos
            .iter()
            .filter(|photo| {
                state.read(cx).marked.contains(&photo.key) && photo.target(None).is_some()
            })
            .collect::<Vec<_>>();
        let mut inline = div()
            .flex()
            .flex_col()
            .w_full()
            .gap_2()
            .debug_selector(|| {
                if self.automatic {
                    "topic-images-strip".into()
                } else {
                    "gallery-strip".into()
                }
            })
            .child(grid)
            .children(self.title.clone().map(|title| {
                div()
                    .mt_2()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title)
            }))
            .children(self.subtitle.clone().map(muted));
        if !chosen.is_empty()
            && let Some(reply) = media.reply
        {
            let targets = chosen
                .iter()
                .filter_map(|p| p.target(None))
                .collect::<Vec<_>>();
            inline = inline.child(
                row()
                    .child(strong(format!("{} selected", chosen.len())))
                    .child(actions::ask(
                        Button::new("ask-selected").small().label("Ask"),
                        reply,
                        targets.clone(),
                        "",
                        None,
                    ))
                    .when(targets.len() > 1, |d| {
                        d.child(actions::ask(
                            Button::new("compare-selected")
                                .small()
                                .label("Compare")
                                .debug_selector(|| "compare-selected".into()),
                            reply,
                            targets,
                            "Compare these photos.",
                            None,
                        ))
                    })
                    .child(media.bookmark(
                        "save-selection",
                        chosen.iter().filter_map(|p| p.link()),
                        false,
                        cx,
                    ))
                    .child(
                        Button::new("clear-selected")
                            .small()
                            .ghost()
                            .label("Clear")
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| {
                                    s.marked.clear();
                                    cx.notify()
                                })
                            }),
                    ),
            );
        }
        let inline = viewer.wrap(inline, cx);
        // A fixed frame keeps its own width so text can sit beside it.
        match shape {
            Shape::Single(width, _) => div().flex_none().w(px(width)).child(inline),
            Shape::Tiles | Shape::Fit(_) => inline,
        }
    }
}

impl Album {
    fn fullscreen(
        &self,
        media: &Media,
        viewer: &viewer::Viewer,
        state: &Entity<Selection>,
        w: &mut Window,
        cx: &mut App,
    ) -> Div {
        use gpui_component::menu::{DropdownMenu, PopupMenuItem};
        let count = self.photos.len();
        let current = state.read(cx);
        let index = self
            .photos
            .iter()
            .position(|p| p.key == current.key)
            .unwrap_or(0);
        let zoom = current.zoom;
        let region = current.region;
        let marking = current.marking;
        let photo = &self.photos[index];
        let previous = self.photos[(index + count - 1) % count].key.clone();
        let next = self.photos[(index + 1) % count].key.clone();
        let source = photo.link().unwrap_or_default();
        let original = photo.item.image.as_deref().filter(|url| safe_link(url));
        let has_original = original.is_some();
        let original = original.unwrap_or(source);
        let title = self.title.clone().unwrap_or_else(|| photo.caption());
        let caption = photo.caption();
        let original_link = original.to_owned();
        let menu = viewer::more().dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let link = original_link.clone();
            menu.item(
                PopupMenuItem::new(if has_original {
                    "Copy original link"
                } else {
                    "Copy source link"
                })
                .disabled(original_link.is_empty())
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                }),
            )
        });

        let (stage, fit) = photo.stage(state, w, cx);
        let focus = viewer.clone();
        let stage = stage.on_mouse_down(MouseButton::Left, move |_, w, cx| focus.focus(w, cx));
        let change = state.clone();
        let zoom_focus = viewer.clone();
        let toolbar = viewer::toolbar()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .when_some(fit, |d, fit| {
                d.child(viewer::zoom_menu(
                    zoom,
                    fit,
                    viewer.size.width < px(560.),
                    move |z, w, cx| {
                        zoom_focus.focus(w, cx);
                        change.update(cx, |s, cx| {
                            s.zoom(z);
                            cx.notify();
                        })
                    },
                ))
            })
            .child(div().flex_1().min_w_0())
            .child(viewer::exit_controls(viewer, menu));

        let nav = |id: &'static str, name: &'static str, icon: Glyph, target: String| {
            let state = state.clone();
            Button::new(id)
                .debug_selector(|| id.into())
                .small()
                .ghost()
                .icon(icon)
                .accessibility_label(name)
                .tooltip(name)
                .on_click(move |_, _, cx| Selection::select(&state, &target, cx))
        };
        let open = |id: &'static str, label: &'static str, url: &str| {
            let url = url.to_owned();
            Button::new(id)
                .debug_selector(|| id.into())
                .small()
                .ghost()
                .label(label)
                .tooltip(url.clone())
                .disabled(!safe_link(&url))
                .on_click(move |_, _, cx| cx.open_url(&url))
        };
        let credit = photo.item.source.clone().unwrap_or_else(|| host(source));
        let mut footer = div()
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .flex_wrap()
            .gap_2()
            .p_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(180.))
                    .flex_1()
                    .when(viewer.size.width < px(800.), |d| d.flex_none().w_full())
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(caption.clone()),
                    )
                    .when(credit != caption && !credit.is_empty(), |d| {
                        d.child(muted(credit))
                    }),
            )
            .when(count > 1, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_sm()
                        .child(nav(
                            "gallery-prev",
                            "Previous image",
                            Glyph::ChevronLeft,
                            previous.clone(),
                        ))
                        .child(format!("{} of {count}", index + 1))
                        .child(nav(
                            "gallery-next",
                            "Next image",
                            Glyph::ChevronRight,
                            next.clone(),
                        )),
                )
            })
            .when(original != source, |d| {
                d.child(open("gallery-source", "Source", source))
            })
            .child(open(
                "gallery-original",
                if has_original {
                    "Open original"
                } else {
                    "Open source"
                },
                original,
            ))
            .child(
                media
                    .bookmark("save", photo.link().into_iter(), false, cx)
                    .debug_selector(|| "gallery-save".into()),
            )
            .when(count > 1, |d| {
                d.child(media.bookmark(
                    "album-save",
                    self.photos.iter().filter_map(Photo::link),
                    false,
                    cx,
                ))
            });
        if let (Some(reply), Some(target)) = (media.reply, photo.target(region)) {
            let change = state.clone();

            footer = footer
                .when(count > 1 && !marking, |v| {
                    let label = if state.read(cx).marked.contains(&photo.key) {
                        "Selected"
                    } else {
                        "Select"
                    };
                    v.child(
                        photo
                            .pick(index, state, false, cx)
                            .rounded(px(8.))
                            .label(label),
                    )
                })
                .when(fit.is_some(), |v| {
                    v.child(
                        Button::new("crop-mode")
                            .small()
                            .label(if marking {
                                "Cancel region"
                            } else {
                                "Select region"
                            })
                            .debug_selector(|| "crop-mode".into())
                            .on_click(move |_, _, cx| {
                                change.update(cx, |s, cx| {
                                    s.marking = !marking;
                                    s.region = None;
                                    s.zoom(0.);
                                    cx.notify()
                                })
                            }),
                    )
                })
                .when(!marking || region.is_some(), |v| {
                    v.child(actions::ask(
                        Button::new("ask-current")
                            .small()
                            .label(if marking {
                                "Ask about region"
                            } else {
                                "Ask about this"
                            })
                            .debug_selector(|| "ask-current".into()),
                        reply,
                        vec![target],
                        "",
                        Some(viewer.clone()),
                    ))
                })
                .when(!marking, |v| {
                    v.child(actions::ask(
                        Button::new("similar").small().label("More like this"),
                        reply,
                        photo.target(None).into_iter().collect(),
                        "Find more photos like this one from other sources or angles.",
                        Some(viewer.clone()),
                    ))
                });
        }
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .debug_selector(|| {
                if self.automatic {
                    "topic-images-fullscreen".into()
                } else {
                    "gallery-fullscreen".into()
                }
            })
            .child(stage.debug_selector(|| format!("gallery-photo-{index}")))
            .when(count > 1, |v| {
                let film = div()
                    .id("gallery-filmstrip")
                    .flex()
                    .flex_none()
                    .gap_1()
                    .p_1()
                    .overflow_x_scroll()
                    .children(self.photos.iter().enumerate().map(|(n, p)| {
                        let change = state.clone();
                        let key = p.key.clone();
                        Button::new(("film", n))
                            .ghost()
                            .flex_none()
                            .p_0()
                            .w(px(56.))
                            .h(px(44.))
                            .debug_selector(move || format!("film-{n}"))
                            .accessibility_label(format!("Photo {} · {}", n + 1, p.caption()))
                            .tooltip(p.caption())
                            .when(n == index, |b| b.border_2().border_color(rgb(hig::VIOLET)))
                            .child(match &p.picture {
                                PictureState::Ready(im, _) => img(im.clone())
                                    .size_full()
                                    .rounded_md()
                                    .object_fit(ObjectFit::Cover)
                                    .into_any_element(),
                                _ => div().child((n + 1).to_string()).into_any_element(),
                            })
                            .on_click(move |_, _, cx| Selection::select(&change, &key, cx))
                    }));
                v.child(film)
            })
            // Long captions at large text sizes must leave room for the photo.
            .child(
                div()
                    .id(("gallery-details", index))
                    .w_full()
                    .flex_none()
                    .max_h(relative(0.45))
                    .overflow_y_scroll()
                    .child(footer),
            );

        let keys = state.clone();
        viewer.wrap_toolbar_keys(toolbar, body, cx, move |key, _, cx| {
            match (key, fit) {
                ("left" | "right", _) if count > 1 => {
                    Selection::select(&keys, if key == "left" { &previous } else { &next }, cx)
                }
                ("+" | "=" | "-" | "0" | "1", Some(fit)) => {
                    let z = match key {
                        "0" => 0.,
                        "1" => 1.,
                        "-" => viewer::zoom_step(zoom, fit, 0.8),
                        _ => viewer::zoom_step(zoom, fit, 1.25),
                    };
                    keys.update(cx, |s, cx| {
                        s.zoom(z);
                        cx.notify();
                    });
                }
                _ => return,
            }
            cx.stop_propagation();
        })
    }
}

impl Photo {
    fn pick(&self, index: usize, state: &Entity<Selection>, hover: bool, cx: &App) -> Button {
        let key = self.key.clone();
        let marked = state.read(cx).marked.contains(&key);
        let name = if marked {
            "Deselect photo"
        } else {
            "Select photo"
        };
        let state = state.clone();
        Button::new(("pick-photo", index))
            .small()
            .rounded_full()
            .debug_selector(move || format!("pick-photo-{index}"))
            .bg(rgb(if marked { hig::SELECTED } else { hig::CHROME }))
            .when(hover && !marked, |b| {
                b.opacity(0.)
                    .group_hover("gallery-tile", |b| b.opacity(1.))
                    .focus(|b| b.opacity(1.))
            })
            .icon(if marked { Glyph::Check } else { Glyph::Plus })
            .tooltip(name)
            .accessibility_label(name)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                state.update(cx, |s, cx| {
                    if !s.marked.remove(&key) {
                        s.marked.insert(key.clone());
                    }
                    cx.notify();
                })
            })
    }
    fn stage(&self, state: &Entity<Selection>, w: &mut Window, cx: &mut App) -> (Div, Option<f32>) {
        let stage = div()
            .relative()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_hidden();
        let PictureState::Ready(image, _) = &self.picture else {
            return (
                stage.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(MUTED))
                        .text_sm()
                        .debug_selector(|| "gallery-placeholder".into())
                        .child(if matches!(self.picture, PictureState::Loading) {
                            "Loading photo…"
                        } else {
                            "Preview unavailable"
                        }),
                ),
                None,
            );
        };
        let Some((x, y)) = self.dimensions() else {
            return (
                stage.child(
                    img(image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                ),
                None,
            );
        };

        // Measure the remaining space after the toolbar and reflowing caption.
        let size_state = w.use_keyed_state("gallery-stage", cx, |_, _| Size::<Pixels>::default());
        let available = *size_state.read(cx);
        let measure = canvas(
            move |bounds, w, cx| {
                if available != bounds.size {
                    w.defer(cx, move |w, cx| {
                        size_state.update(cx, |s, cx| {
                            *s = bounds.size;
                            cx.notify();
                        });
                        w.refresh();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let stage = stage.child(measure);
        let fit =
            (f32::from(available.width) / x as f32).min(f32::from(available.height) / y as f32);
        if fit <= 0. {
            return (
                stage.child(
                    img(image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                ),
                None,
            );
        }
        let selected = state.read(cx);
        let scale = if selected.zoom == 0. {
            fit
        } else {
            selected.zoom
        };
        let width = px(x as f32 * scale);
        let height = px(y as f32 * scale);
        let left = (available.width - width) * 0.5;
        let top = (available.height - height) * 0.5;
        let clamp = move |p: Point<Pixels>| {
            let dx = (-left).max(px(0.));
            let dy = (-top).max(px(0.));
            point(p.x.clamp(-dx, dx), p.y.clamp(-dy, dy))
        };
        let pan = clamp(selected.pan);
        if selected.marking {
            let start = state.clone();
            let drag = state.clone();
            let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
            let measure = bounds.clone();
            let relative_point = move |position: Point<Pixels>| {
                let pos = position - bounds.get().origin;
                point(
                    (f32::from(pos.x) / f32::from(width)).clamp(0., 1.),
                    (f32::from(pos.y) / f32::from(height)).clamp(0., 1.),
                )
            };
            let down = relative_point.clone();
            let layer = div()
                .absolute()
                .left(left + pan.x)
                .top(top + pan.y)
                .w(width)
                .h(height)
                .debug_selector(|| "region-image".into())
                .cursor_crosshair()
                .child(
                    img(image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                )
                .child(
                    canvas(move |b, _, _| measure.set(b), |_, _, _, _| {})
                        .absolute()
                        .inset_0(),
                )
                .when_some(selected.region, |v, r| {
                    let (x, y, dx, dy) = r.rect();
                    v.child(
                        div()
                            .absolute()
                            .left(width * x)
                            .top(height * y)
                            .w(width * dx)
                            .h(height * dy)
                            .bg(rgb(hig::VIOLET).opacity(0.18))
                            .border_2()
                            .border_color(rgb(hig::VIOLET)),
                    )
                })
                .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                    start.update(cx, |s, cx| {
                        let a = down(e.position);
                        s.region = Some(Region(a, a));
                        cx.notify()
                    })
                })
                .on_mouse_move(move |e, _, cx| {
                    if e.dragging() {
                        drag.update(cx, |s, cx| {
                            if let Some(region) = &mut s.region {
                                region.1 = relative_point(e.position);
                                cx.notify()
                            }
                        })
                    }
                });
            return (stage.child(layer), Some(fit));
        }
        let pinch = state.clone();
        let stage = stage
            .on_pinch(move |event, _, cx| {
                pinch.update(cx, |s, cx| {
                    s.zoom(viewer::zoom_step(s.zoom, fit, 1. + event.delta));
                    cx.notify();
                });
                cx.stop_propagation();
            })
            .when(left < px(0.) || top < px(0.), |d| {
                let down = state.clone();
                let drag = state.clone();
                let scroll = state.clone();
                let end = state.clone();
                let release = move |_: &MouseUpEvent, _: &mut Window, cx: &mut App| {
                    end.update(cx, |s, cx| {
                        if s.drag.take().is_some() {
                            cx.notify();
                        }
                    })
                };
                d.cursor_grab()
                    .when(selected.drag.is_some(), |d| d.cursor_grabbing())
                    .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                        down.update(cx, |s, cx| {
                            s.drag = Some(e.position - pan);
                            cx.notify();
                        });
                    })
                    .on_mouse_move(move |e, _, cx| {
                        if e.dragging()
                            && let Some(start) = drag.read(cx).drag
                        {
                            drag.update(cx, |s, cx| {
                                s.pan = clamp(e.position - start);
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }
                    })
                    .on_mouse_up(MouseButton::Left, release.clone())
                    .on_mouse_up_out(MouseButton::Left, release)
                    .on_scroll(move |e, _, cx| {
                        scroll.update(cx, |s, cx| {
                            s.pan = clamp(pan + e.delta.pixel_delta(px(16.)));
                            cx.notify();
                        });
                        cx.stop_propagation();
                    })
            })
            .child(
                div()
                    .absolute()
                    .left(left + pan.x)
                    .top(top + pan.y)
                    .w(width)
                    .h(height)
                    .debug_selector(|| "gallery-image".into())
                    .child(
                        img(image.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        (stage, Some(fit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn photo_tiles_share_one_shape_by_count_and_objects_keep_their_frame() {
        assert_eq!(rows(Kind::Group, 4), [vec![0, 1], vec![2, 3]]);
        assert_eq!(
            rows(Kind::Group, 13),
            [vec![0, 1], vec![2, 3]],
            "the rest open in the viewer"
        );
        assert_eq!(rows(Kind::Group, 3), [vec![0, 1, 2]]);
        assert_eq!(rows(Kind::Poster, 6), [vec![0, 1, 2, 3]]);
        assert_eq!(tile_ratio(Kind::Person, 3), 5. / 4.);
        assert_eq!(tile_ratio(Kind::Poster, 3), 2. / 3.);
        assert_eq!(corners(0, 0, 2, 2), [RADIUS, 0., 0., 0.]);
        assert_eq!(corners(1, 1, 2, 2), [0., 0., RADIUS, 0.]);
        assert_eq!(corners(0, 0, 1, 1), [RADIUS; 4]);
    }
}
