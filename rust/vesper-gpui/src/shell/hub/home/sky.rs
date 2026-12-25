//! A quiet, local-time landscape, shared with the phone through `vesper_client_scenes::sky`.
//! Only numeric geometry and colors enter this image.
use super::*;
use crate::shell::palette::{dark, raw, revision};
use std::{cell::RefCell, sync::Arc};
use vesper_client_scenes::sky::{ScSkyPhase, sc_sky_opacity, sc_sky_phase, sc_sky_scene, sky_svg};

type Layer = ((u64, ScSkyPhase), Arc<RenderImage>);
thread_local! {static SKY:RefCell<Option<Layer>>=const{RefCell::new(None)};}

pub(super) fn view(width: f32, hour: i8) -> Div {
    let phase = sc_sky_phase(hour);
    let key = (revision(), phase);
    let image = SKY.with_borrow_mut(|cache| {
        if let Some((prev, image)) = cache
            && *prev == key
        {
            return image.clone();
        }
        let image = landscape(phase);
        *cache = Some((key, image.clone()));
        image
    });
    div()
        .absolute()
        .right_0()
        .top_0()
        .w(px(width.min(900.)))
        .h(px(width.min(900.) * 204. / 900.))
        .overflow_hidden()
        .child(img(image).size_full().object_fit(ObjectFit::Fill))
        .when(width < 760., |v| {
            v.opacity(sc_sky_opacity(width.into()) as f32)
        })
}
fn landscape(phase: ScSkyPhase) -> Arc<RenderImage> {
    let body = sky_svg(&sc_sky_scene(phase, dark()), raw(BG), raw(BLUE), 2.);
    let tree =
        usvg::Tree::from_str(&body, &usvg::Options::default()).expect("internal landscape SVG");
    let mut bitmap = resvg::tiny_skia::Pixmap::new(1800, 408).unwrap();
    resvg::render(&tree, usvg::Transform::identity(), &mut bitmap.as_mut());
    for pixel in bitmap.data_mut().as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let image = image::RgbaImage::from_raw(1800, 408, bitmap.take()).unwrap();
    Arc::new(RenderImage::new(vec![image::Frame::new(image)]))
}
