//! Local rendering only. Resolve fonts, typeset and rasterize off the UI
//! thread. Source text never reaches a browser, shell, or HTTP client.
use super::controls::{State, chip};
use super::*;
use crate::shell::palette;
use vesper_client_scenes::embeds::*;

pub(super) struct Drawing {
    kind: EmBlockKind,
    source: Arc<str>,
    captions: Vec<String>,
    count: usize,
}

impl Drawing {
    pub(super) fn new(kind: EmBlockKind, source: &str) -> Self {
        if kind == EmBlockKind::SvgSteps {
            let steps = em_svg_parse_steps_fence(source.into());
            let count =
                em_svg_step_count(steps.svg.clone(), steps.captions.clone()).max(1) as usize;
            Self {
                kind,
                source: steps.svg.into(),
                captions: steps.captions,
                count,
            }
        } else {
            Self {
                kind,
                source: source.into(),
                captions: vec![],
                count: 1,
            }
        }
    }
    pub(super) fn view(
        &self,
        mut base: Div,
        state: &Entity<State>,
        s: &State,
        w: &mut Window,
        cx: &mut App,
    ) -> Div {
        let n = self.count;
        let index = s.index.min(n - 1);
        let math = self.kind == EmBlockKind::Math;
        let request = Request {
            kind: self.kind,
            source: self.source.clone(),
            step: index + 1,
            palette: theme(),
        };
        let mut controls = special::row();
        if n > 1 {
            controls = controls
                .child(
                    chip("back", "Previous", false, state, |s| {
                        s.index = s.index.saturating_sub(1)
                    })
                    .disabled(index == 0),
                )
                .child(muted(format!("{} of {n}", index + 1)))
                .child(
                    chip("forward", "Next", false, state, move |s| {
                        s.index = (s.index + 1).min(n - 1)
                    })
                    .disabled(index + 1 == n),
                );
        }
        match w.use_asset::<Drawing>(&request, cx) {
            None => {
                base = base.child(
                    div()
                        .h(px(if math { 72. } else { 168. }))
                        .rounded_lg()
                        .bg(rgb(style::SUNKEN))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(muted("Rendering…".into())),
                )
            }
            Some(Err(message)) => {
                return base.child(muted(message.to_string())).child(source_code(
                    "literal",
                    &self.source,
                    "text",
                ));
            }
            Some(Ok((image, bytes, width, height))) => {
                let fit = if math {
                    (width as f32 * 0.5).clamp(36., 900.)
                } else {
                    (width as f32).min(1000.)
                };
                let width_px = if s.large {
                    let available = (f32::from(w.viewport_size().width) - 40.).max(1.);
                    let fit = (available / width as f32)
                        .min((s.fullscreen_height - 160.).max(140.) / height as f32);
                    let target = state.clone();
                    controls =
                        controls.child(viewer::zoom_controls(s.zoom, fit, move |zoom, w, cx| {
                            target.update(cx, |s, cx| {
                                s.zoom = zoom;
                                cx.notify()
                            });
                            w.refresh();
                        }));
                    width as f32 * if s.zoom == 0. { fit } else { s.zoom }
                } else {
                    fit
                };
                let picture = style::contain_scroll(
                    "scroll-figure",
                    div()
                        .id("figure")
                        .w_full()
                        .max_h(px(if s.large {
                            (s.fullscreen_height - 160.).max(140.)
                        } else {
                            370.
                        }))
                        .overflow_scroll()
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .justify_center()
                                .when(s.large, |d| d.min_w(px(width_px)))
                                .child(
                                    div()
                                        .w_full()
                                        .max_w(px(width_px))
                                        .aspect_ratio(width as f32 / height as f32)
                                        .child(
                                            img(image).size_full().object_fit(ObjectFit::Contain),
                                        ),
                                ),
                        ),
                );
                base = base.child(picture);
                controls = controls.child(
                    Button::new("copy-figure")
                        .small()
                        .label("Copy image")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_image(&bytes));
                        }),
                );
            }
        }
        base.children(self.captions.get(index).cloned().map(muted))
            .child(controls)
    }
}

pub(super) fn product_svg(source: &str, w: &mut Window, cx: &mut App) -> Option<Arc<RenderImage>> {
    let request = Request {
        kind: EmBlockKind::SvgImage,
        source: source.into(),
        step: 1,
        palette: theme(),
    };
    match w.use_asset::<Drawing>(&request, cx) {
        Some(Ok((raster, _, _, _))) => Some(raster),
        _ => None,
    }
}

fn theme() -> EmVizPalette {
    let hex = |key| format!("#{:06x}", palette::raw(key));
    EmVizPalette {
        surface: hex(SURFACE),
        panel: hex(style::RAISED),
        ink: hex(TEXT),
        muted: hex(MUTED),
        line: hex(BORDER),
        grid: hex(style::LINE),
        series: palette::SERIES.into_iter().map(hex).collect(),
    }
}
#[derive(Clone, Hash, PartialEq, Eq)]
pub(super) struct Request {
    kind: EmBlockKind,
    source: Arc<str>,
    step: usize,
    palette: EmVizPalette,
}

fn typeset(source: &str, ink: &str) -> Option<String> {
    use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
    use ratex_svg::{SvgColorSyntax, SvgOptions, render_to_svg_with_color_syntax};
    use ratex_types::color::Color;
    if source.len() > 8192 {
        return None;
    }
    let ast = ratex_parser::parser::parse(source).ok()?;
    let layout = layout(
        &ast,
        &LayoutOptions::default().with_color(Color::from_hex(ink)?),
    );
    validate_layout(&layout).ok()?;
    let opts = SvgOptions {
        embed_glyphs: true,
        ..Default::default()
    };
    Some(render_to_svg_with_color_syntax(
        &to_display_list(&layout),
        &opts,
        SvgColorSyntax::Rgb,
    ))
}
fn document(r: Request) -> Option<String> {
    let code = r.source.to_string();
    match r.kind {
        EmBlockKind::Mermaid => em_mermaid_render(code, r.palette).ok().map(|d| d.svg),
        EmBlockKind::Math => typeset(&code, &r.palette.ink),
        EmBlockKind::SvgSteps | EmBlockKind::SvgImage => {
            let doc = em_svg_document(em_svg_theme(code, r.palette));
            Some(if r.kind == EmBlockKind::SvgSteps {
                em_svg_step_frame(doc, r.step as i64)
            } else {
                doc
            })
        }
        _ => None,
    }
}
impl Asset for Drawing {
    type Source = Request;
    type Output = Result<(Arc<RenderImage>, Arc<Image>, u32, u32), &'static str>;
    fn load(source: Request, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let svg = std::panic::catch_unwind(|| document(source))
                .ok()
                .flatten()
                .ok_or("Couldn’t render this expression or diagram.")?;
            let crate::live::media::Preview::Png(data) =
                crate::live::media::mockup(svg.as_bytes())?
            else {
                return Err("Drawing unavailable");
            };
            let (width, height) = image::ImageReader::with_format(
                std::io::Cursor::new(&data),
                image::ImageFormat::Png,
            )
            .into_dimensions()
            .map_err(|_| "Invalid drawing size")?;
            let image = Arc::new(Image::from_bytes(ImageFormat::Png, data));
            let raster = image
                .to_image_data(renderer)
                .map_err(|_| "Couldn’t render the drawing.")?;
            Ok((raster, image, width, height))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_typesetting_and_diagrams_generate_local_art() {
        for (kind, source) in [
            (EmBlockKind::Math, r"\frac{a}{b}+\sqrt{x}"),
            (EmBlockKind::Mermaid, "flowchart LR\nA-->B"),
            (
                EmBlockKind::SvgSteps,
                "<svg width='50' height='20'><circle data-step='1' cx='10' cy='10' r='6'/></svg>",
            ),
        ] {
            let svg = document(Request {
                kind,
                source: source.into(),
                step: 1,
                palette: theme(),
            })
            .unwrap();
            assert!(svg.contains("<svg"));
            assert!(crate::live::media::mockup(svg.as_bytes()).is_ok());
        }
    }
}
