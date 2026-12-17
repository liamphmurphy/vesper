use super::*;
use controls::{State, chip};
use special::{BLUE, GOLD, GREEN, RED, VIOLET, section};
use tabletop::{RbScene, RbSceneBeatKind};

pub(in crate::shell::rich) fn landscape() -> Arc<Image> {
    static ART: LazyLock<Arc<Image>> = LazyLock::new(|| svg_art(include_str!("landscape.svg")));
    ART.clone()
}

pub(in crate::shell::rich) fn scene(
    base: Div,
    v: &RbScene,
    state: &Entity<State>,
    s: &State,
) -> Div {
    use RbSceneBeatKind::*;

    let show_asides = s.expanded.unwrap_or(true);
    let mut speakers = Vec::new();
    let mut beats = stack().px(px(4.)).pt(px(2.)).pb(px(4.)).gap(px(15.));
    for beat in &v.beats {
        let body = div().child(beat.text.clone());
        let item = match beat.kind {
            Narration => body
                .font_family("Georgia")
                .text_size(px(19.))
                .line_height(px(29.)),
            Dialogue => {
                let speaker = beat.speaker.as_deref();
                let color = speaker_color(&mut speakers, speaker);
                stack()
                    .gap(px(4.))
                    .pl(px(13.))
                    .py(px(2.))
                    .border_l_2()
                    .border_color(rgb(color))
                    .child(
                        row()
                            .children(
                                speaker.map(|name| strong(name.to_owned()).text_color(rgb(color))),
                            )
                            .children(
                                beat.direction
                                    .clone()
                                    .map(|direction| muted(direction).italic()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .line_height(px(22.))
                            .child(format!("“{}”", beat.text)),
                    )
            }
            Action => body
                .font_family("Georgia")
                .italic()
                .text_color(rgb(MUTED))
                .text_size(px(16.))
                .line_height(px(24.)),
            Aside if show_asides => section()
                .rounded(px(11.))
                .child(muted(format!("Table talk · {}", beat.text))),
            Aside => continue,
        };
        beats = beats.child(item);
    }

    base.child(
        row()
            .child(card_heading(
                v.title.as_deref().unwrap_or("Scene"),
                v.setting.clone(),
            ))
            .when(v.beats.iter().any(|beat| beat.kind == Aside), |bar| {
                bar.child(
                    chip("table-talk", "Table talk", show_asides, state, |s| {
                        s.expanded = Some(!s.expanded.unwrap_or(true));
                    })
                    .toggled(show_asides),
                )
            }),
    )
    .child(
        div()
            .rounded(px(11.))
            .overflow_hidden()
            .h(px(110.))
            .w_full()
            .child(img(landscape()).size_full().object_fit(ObjectFit::Cover)),
    )
    .child(beats)
}

fn speaker_color<'a>(speakers: &mut Vec<&'a str>, speaker: Option<&'a str>) -> u32 {
    const COLORS: [u32; 5] = [GOLD, BLUE, GREEN, VIOLET, RED];
    let Some(name) = speaker else { return GOLD };
    let index = match speakers.iter().position(|other| *other == name) {
        Some(index) => index,
        None => {
            speakers.push(name);
            speakers.len() - 1
        }
    };
    COLORS[index % COLORS.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_speakers_keep_their_tone() {
        let mut seen = Vec::new();
        assert_eq!(speaker_color(&mut seen, Some("Ada")), GOLD);
        assert_eq!(speaker_color(&mut seen, Some("Mina")), BLUE);
        assert_eq!(speaker_color(&mut seen, Some("Ada")), GOLD);
    }
}
