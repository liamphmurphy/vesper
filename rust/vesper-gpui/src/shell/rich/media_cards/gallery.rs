//! One photo surface for authored galleries and selected web previews.
use super::*;
mod actions;
mod editorial;
use actions::Region;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::shell::rich) enum PhotoFit {
    Contain,
    Cover,
}

impl PhotoFit {
    fn object_fit(self) -> ObjectFit {
        match self {
            Self::Contain => ObjectFit::Contain,
            Self::Cover => ObjectFit::Cover,
        }
    }
}

pub(in crate::shell::rich) struct Photo {
    // A later preview can change the order of the automatic gallery.
    pub key: String,
    pub item: cards::RbGalleryItem,
    pub picture: PictureState,
    pub reserved: Option<(u32, u32)>,
    pub fit: Option<PhotoFit>,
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
        if self.fit == Some(PhotoFit::Cover) && self.reserved.is_some() {
            return self.reserved;
        }
        match &self.picture {
            PictureState::Ready(_, dims) => dims.filter(|&(x, y)| x > 0 && y > 0),
            _ => self.reserved,
        }
    }

    fn ratio(&self, fallback: f32) -> f32 {
        self.dimensions()
            .map_or(fallback, |(x, y)| x as f32 / y as f32)
    }

    fn placeholder(&self) -> Div {
        let loading = matches!(self.picture, PictureState::Loading);
        div()
            .size_full()
            .bg(rgb(hig::RAISED))
            .flex()
            .flex_col()
            .gap_1()
            .items_center()
            .justify_center()
            .p_2()
            .text_color(rgb(MUTED))
            .text_xs()
            .debug_selector(move || {
                if loading {
                    "photo-loading".into()
                } else {
                    "photo-unavailable".into()
                }
            })
            .child(hig::icon(
                if loading { Glyph::Clock } else { Glyph::Image },
                MUTED,
                20.,
            ))
            .child(div().max_w_full().truncate().child(if loading {
                "Loading…".to_string()
            } else {
                self.caption()
            }))
    }
}

pub(super) struct Album {
    pub photos: Vec<Photo>,
    pub layout: Option<cards::RbGalleryLayout>,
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

const GAP: f32 = 2.;

// A tall headshot in a wide tile or a wide panorama in a narrow tile loses
// critical framing. Keep the whole frame when cover would crop heavily.
fn inline_fit(photo_ratio: f32, tile_ratio: f32) -> ObjectFit {
    if photo_ratio < tile_ratio * (2. / 3.) || photo_ratio > tile_ratio * 1.5 {
        ObjectFit::Contain
    } else {
        ObjectFit::Cover
    }
}

fn corners<T: Styled>(element: T, i: usize, count: usize, columns: bool) -> T {
    let radius = px(16.);
    match (i, count) {
        (_, 1) => element.rounded(radius),
        (0, _) => element.rounded_l(radius),
        (_, 2) => element.rounded_r(radius),
        (1, _) if columns => element,
        (2, _) if columns => element.rounded_r(radius),
        (1, _) => element.rounded_tr(radius),
        _ => element.rounded_br(radius),
    }
}

impl Album {
    pub(super) fn render(self, media: &Media, w: &mut Window, cx: &mut App) -> Div {
        self.render_inner(media, false, w, cx)
    }
    pub(super) fn render_inner(
        self,
        media: &Media,
        profile: bool,
        w: &mut Window,
        cx: &mut App,
    ) -> Div {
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
        let owner = w
            .root::<gpui_component::Root>()
            .flatten()
            .and_then(|root| root.read(cx).view().clone().downcast::<Workspace>().ok());
        // Head-to-toe shots and posters lose most of their content in
        // stacked landscape tiles. Give each portrait the full row height.
        let columns =
            count >= 3 && self.photos[..3].iter().filter(|p| p.ratio(1.) < 1.).count() >= 2;
        let layout = if profile {
            cards::RbGalleryLayout::Mosaic
        } else {
            self.composition(media, cx)
        };
        let custom = layout != cards::RbGalleryLayout::Mosaic;
        let marks = state.clone();
        let tile = |index: usize, ratio: f32| {
            let photo = &self.photos[index];
            let label = format!("View photo {} of {count} · {}", index + 1, photo.caption());
            let key = photo.key.clone();
            let state = state.clone();
            let open = viewer.clone();
            let content = match &photo.picture {
                PictureState::Ready(image, _) => corners(
                    img(image.clone())
                        .opacity(owner.as_ref().map_or(1., |owner| {
                            let ws = owner.read(cx);
                            ws.media.previews.opacity(
                                image,
                                ws.hub.appearance.still || cx.reduce_motion(),
                                w,
                                cx,
                            )
                        }))
                        .size_full()
                        .bg(rgb(hig::RAISED))
                        .object_fit(if let Some(fit) = photo.fit {
                            fit.object_fit()
                        } else if custom || count == 1 {
                            ObjectFit::Contain
                        } else {
                            inline_fit(photo.ratio(ratio), ratio)
                        })
                        .debug_selector(|| format!("media-photo-{index}")),
                    index,
                    if custom { 1 } else { count },
                    columns,
                )
                .into_any_element(),
                _ => corners(photo.placeholder(), index, count, columns).into_any_element(),
            };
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
                    count > 1 && index + 1 == if custom { count } else { count.min(3) },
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
        let grid = div()
            .flex()
            .w_full()
            .flex_none()
            .gap(px(GAP))
            .min_w_0()
            .max_w_full()
            .min_h(px(96.))
            .max_h(px(400.));
        let lead = self.photos[0].ratio(1.2);
        let grid = match self.photos.as_slice() {
            _ if custom => self.editorial(layout, &tile),
            [_] => {
                let ratio = if profile {
                    lead.clamp(0.6, 2.6)
                } else {
                    lead.clamp(1.3, 2.6)
                };
                grid.max_w(px(400. * ratio))
                    .aspect_ratio(ratio)
                    .child(tile(0, ratio))
            }
            [_, right] => {
                let sum = lead + right.ratio(1.2);
                let ratio = sum.clamp(1.55, 2.55);
                let split = (lead / sum).clamp(0.4, 0.6);
                grid.max_w(px(400. * ratio))
                    .aspect_ratio(ratio)
                    .child(
                        div()
                            .min_w_0()
                            .w(relative(split))
                            .child(tile(0, ratio * split)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(tile(1, ratio * (1. - split))),
                    )
            }
            [_, second, third, ..] if columns => {
                let widths = [lead, second.ratio(1.), third.ratio(1.)].map(|r| r.clamp(0.6, 1.2));
                let sum = widths.iter().sum::<f32>();
                grid.max_w(px(400. * sum))
                    .aspect_ratio(sum)
                    .debug_selector(|| "gallery-columns".into())
                    .children(widths.into_iter().enumerate().map(|(i, width)| {
                        div()
                            .min_w_0()
                            .w(relative(width / sum))
                            .child(tile(i, width))
                    }))
            }
            [_, top, bottom, ..] => {
                // Side photos share a width, so the taller one needs more height.
                let (a, b) = (top.ratio(1.6), bottom.ratio(1.6));
                let fraction = (b / (a + b)).clamp(0.4, 0.6);
                // Keep the 60/40 composition near the approved 680 × 338
                // layout, allowing a little extra width for wide lead photos.
                let lead_fraction = (0.596 + 0.08 * (lead - 1.2)).clamp(0.55, 0.64);
                let ratio = 680. / 338.;
                let side = ratio * (1. - lead_fraction);
                grid.max_w(px(400. * ratio))
                    .aspect_ratio(ratio)
                    .debug_selector(|| "gallery-mosaic".into())
                    .child(
                        div()
                            .min_w_0()
                            .w(relative(lead_fraction))
                            .child(tile(0, ratio * lead_fraction)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(GAP))
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .h(relative(fraction))
                                    .min_h_0()
                                    .child(tile(1, side / fraction)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .child(tile(2, side / (1. - fraction))),
                            ),
                    )
            }
            [] => unreachable!(),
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
            .children(self.title.map(|title| {
                div()
                    .mt_2()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title)
            }))
            .children(self.subtitle.map(muted));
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
        viewer.wrap(inline, cx)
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
    use super::{ObjectFit, inline_fit};
    #[test]
    fn portrait_in_wide_side_tile_and_panorama_in_narrow_tile_keep_the_whole_frame() {
        assert!(matches!(inline_fit(0.75, 1.6), ObjectFit::Contain));
        assert!(matches!(inline_fit(3.0, 1.6), ObjectFit::Contain));
        assert!(matches!(inline_fit(0.8, 1.1), ObjectFit::Cover));
        assert!(matches!(inline_fit(1.5, 1.6), ObjectFit::Cover));
    }
}
