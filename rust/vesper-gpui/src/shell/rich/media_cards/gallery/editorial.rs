use super::*;
use cards::RbGalleryLayout as Layout;

impl Album {
    pub(super) fn composition(&self, media: &Media, cx: &App) -> Layout {
        if let Some(layout) = self.layout {
            return layout;
        }
        let Some(reply) = media.reply else {
            return Layout::Mosaic;
        };
        let Some(owner) = reply.owner.upgrade() else {
            return Layout::Mosaic;
        };
        let Some(doc) = reply.current(owner.read(cx)) else {
            return Layout::Mosaic;
        };
        let question = doc
            .items
            .iter()
            .take(reply.position())
            .rev()
            .find(|item| item.role == "user");
        Layout::infer(
            question.map_or("", |item| &item.body_md),
            self.title.as_deref().unwrap_or_default(),
        )
    }

    pub(super) fn editorial(&self, layout: Layout, tile: &impl Fn(usize, f32) -> Div) -> Div {
        let label = |p: &Photo| {
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(p.caption()),
                )
                .children(
                    p.item
                        .source
                        .as_ref()
                        .filter(|s| **s != p.caption())
                        .cloned()
                        .map(muted),
                )
        };
        let frame = |n, aspect| {
            div()
                .w_full()
                .aspect_ratio(aspect)
                .overflow_hidden()
                .rounded(px(12.))
                .child(tile(n, aspect))
        };
        let stack = || div().w_full().min_w_0().flex().flex_col().gap_2();
        match layout {
            Layout::Posters | Layout::Albums => {
                let ratio = if layout == Layout::Albums {
                    1.
                } else {
                    2. / 3.
                };
                let strip = div()
                    .id("editorial-covers")
                    .flex()
                    .gap_3()
                    .w_full()
                    .overflow_x_scroll()
                    .pb_1()
                    .children(self.photos.iter().enumerate().map(|(i, p)| {
                        stack()
                            .flex_none()
                            .w(px(146.))
                            .child(frame(i, ratio))
                            .child(label(p))
                    }));
                stack()
                    .debug_selector(|| "gallery-covers".into())
                    .child(style::contain_scroll("cover-scroll", strip))
            }
            Layout::Story | Layout::Timeline => {
                let timeline = layout == Layout::Timeline;
                stack()
                    .debug_selector(|| "gallery-story".into())
                    .gap_4()
                    .children(self.photos.iter().enumerate().map(|(i, p)| {
                        let info = label(p);
                        if timeline {
                            div()
                                .flex()
                                .gap_3()
                                .items_start()
                                .child(
                                    div()
                                        .w(relative(0.34))
                                        .child(frame(i, p.ratio(1.).clamp(0.75, 1.6))),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .border_l_2()
                                        .border_color(rgb(hig::VIOLET))
                                        .pl_3()
                                        .child(info),
                                )
                        } else {
                            stack()
                                .child(frame(i, p.ratio(1.75).clamp(1.6, 2.5)))
                                .child(info)
                        }
                    }))
            }
            Layout::Landscape => {
                let mut result = stack()
                    .debug_selector(|| "gallery-landscape".into())
                    .child(frame(0, 2.15));
                if let Some(p) = self.photos.first() {
                    result = result.child(label(p))
                }
                if self.photos.len() > 1 {
                    let strip = div()
                        .id("landscape-strip")
                        .flex()
                        .gap_2()
                        .w_full()
                        .overflow_x_scroll()
                        .children(self.photos.iter().enumerate().skip(1).map(|(i, p)| {
                            stack()
                                .flex_none()
                                .w(px(176.))
                                .child(frame(i, 1.6))
                                .child(label(p))
                        }));
                    result = result.child(style::contain_scroll("landscape-scroll", strip));
                }
                result
            }
            _ => {
                let ratio = if layout == Layout::Compare { 1.25 } else { 1. };
                let n = if layout == Layout::Compare || self.photos.len() <= 2 {
                    2
                } else {
                    3
                };
                stack()
                    .debug_selector(|| "gallery-labeled".into())
                    .children(self.photos.chunks(n).enumerate().map(|(group, items)| {
                        div()
                            .w_full()
                            .flex()
                            .gap_2()
                            .children(items.iter().enumerate().map(|(i, p)| {
                                stack()
                                    .flex_1()
                                    .child(frame(group * n + i, ratio))
                                    .child(label(p))
                            }))
                            .children((items.len()..n).map(|_| div().flex_1()))
                    }))
            }
        }
    }
}
