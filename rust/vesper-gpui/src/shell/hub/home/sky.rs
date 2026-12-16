//! A quiet, local-time landscape. Only numeric geometry and colors enter this image.
use super::*;
use crate::shell::palette::{dark, raw, revision};
use std::{cell::RefCell, fmt::Write as _, sync::Arc};

type Layer = ((u64, i8), Arc<RenderImage>);
thread_local! {static SKY:RefCell<Option<Layer>>=const{RefCell::new(None)};}

pub(super) fn view(width: f32) -> Div {
    let hour = jiff::Zoned::now().hour();
    #[cfg(feature = "snapshots")]
    let hour = if std::env::var_os("VESPER_GPUI_DAY").is_some() {
        8
    } else {
        hour
    };
    let phase = match hour {
        5..=9 => 0,
        10..=16 => 1,
        17..=20 => 2,
        _ => 3,
    };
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
            v.opacity(if width < 500. { 0.24 } else { 0.55 })
        })
}
fn landscape(phase: i8) -> Arc<RenderImage> {
    let bg = raw(BG);
    let accent = raw(BLUE);
    let (glow, halo, orb) = match phase {
        0 => (0xffb39a, 0xc6789c, 0xfff0cd),
        1 => (0xffebc0, 0x8abbea, 0xfff8dd),
        2 => (0xff926c, 0x9b5d9c, 0xffddaa),
        _ => (0xa0abef, 0x565696, 0xe9efff),
    };
    let mut body = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1800" height="408" viewBox="0 0 900 204">
    <defs>
    <radialGradient id="sky" gradientUnits="userSpaceOnUse" cx="690" cy="102" r="460">
    <stop stop-color="#{glow:06x}"/><stop offset=".22" stop-color="#{halo:06x}"/>
    <stop offset=".58" stop-color="#{accent:06x}" stop-opacity=".43"/><stop offset="1" stop-color="#{bg:06x}"/></radialGradient>
    <linearGradient id="bottom" x2="0" y2="1"><stop offset=".59" stop-color="#{bg:06x}" stop-opacity="0"/><stop offset="1" stop-color="#{bg:06x}"/></linearGradient>
    <linearGradient id="left"><stop offset=".12" stop-color="#{bg:06x}"/><stop offset=".57" stop-color="#{bg:06x}" stop-opacity="0"/></linearGradient>
    </defs><rect width="900" height="204" fill="#{bg:06x}"/><rect width="900" height="204" fill="url(#sky)"/>"##
    );
    let mut seed = 1537u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as f32 / u32::MAX as f32
    };
    if phase != 1 {
        for _ in 0..152 {
            let _ = write!(
                body,
                "<circle cx='{:.1}' cy='{:.1}' r='{:.1}' fill='white' opacity='.65'/>",
                random() * 900.,
                random() * 110.,
                0.2 + random() * 0.64
            );
        }
    }
    let _ = write!(body, "<circle cx='690' cy='87' r='29' fill='#{orb:06x}'/>");
    let hills = if dark() {
        [0x815889, 0x54457d, 0x352d60, 0x221f3e]
    } else {
        [0xc69cbb, 0xaea0d0, 0x8689b5, 0x696e96]
    };
    for (i, color) in hills.into_iter().enumerate() {
        let mut noise = 0.;
        let _ = write!(body, "<path fill='#{color:06x}' d='M0 204");
        for x in (0..=900).step_by(2) {
            noise = noise * 0.93 + random() * 3.5 - 1.75;
            let f = x as f32;
            let j = i as f32;
            let y = 95.
                + 18. * j
                + 14. * (f * 0.018 + 1.2 * j).sin()
                + 7.5 * (f * 0.042 + j).sin()
                + noise
                + 30. * ((f - 690.) / 67.).cos();
            let _ = write!(body, "L{x} {y:.1}");
        }
        body.push_str("L900 204Z'/>");
    }
    body.push_str("<rect width='900' height='204' fill='url(#left)'/><rect width='900' height='204' fill='url(#bottom)'/></svg>");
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
