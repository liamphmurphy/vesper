use super::*;
use crate::shell::rich::frame::ink as rgb;
use special::{row, stack, strong};

mod dice;
mod handout;
mod initiative;
mod scene;
mod statblock;

pub(super) use self::{
    handout::handout,
    initiative::initiative,
    scene::{landscape, scene},
    statblock::statblock,
};

pub(super) fn card_heading(title: &str, subtitle: Option<String>) -> Div {
    stack()
        .flex_1()
        .min_w(px(128.))
        .gap(px(4.))
        .child(
            strong(title.to_owned())
                .text_size(px(19.))
                .line_height(px(24.)),
        )
        .children(subtitle.filter(|s| !s.is_empty()).map(muted))
}

pub(super) fn card_footer() -> Div {
    row()
        .gap(px(10.))
        .border_t_1()
        .border_color(rgb(BORDER))
        .pt(px(11.))
}

pub(super) fn svg_art(svg: &str) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.as_bytes().to_vec()))
}

const SEAL: &str = include_str!("story/seal.svg");

fn seal() -> &'static Arc<Image> {
    static ART: LazyLock<Arc<Image>> =
        LazyLock::new(|| svg_art(&SEAL.replace("currentColor", "#8b572b")));
    &ART
}

fn button_action<T: 'static>(
    button: Button,
    state: &Entity<T>,
    action: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> Button {
    let state = state.clone();
    button.on_click(move |_, w, cx| {
        cx.stop_propagation();
        state.update(cx, |s, cx| action(s, cx));
        w.refresh();
    })
}
