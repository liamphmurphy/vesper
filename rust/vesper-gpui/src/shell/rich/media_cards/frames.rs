//! Fixed picture frames. A reply says what a picture shows (`kind`) and which
//! template holds it; the frame, crop, fit and failure tile all come from
//! here, so a portrait can never sit beside album art at another height.
use super::*;
use std::collections::HashMap;

/// What a picture shows. Each kind has one frame and one fit everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell::rich) enum Kind {
    Photo,
    Person,
    Group,
    Place,
    Poster,
    Book,
    Album,
    Product,
    Artwork,
    Food,
    Video,
    Logo,
    /// A square crop of a person for round portraits. Never written by a
    /// reply: the People template picks it.
    Face,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
    /// Cropped to fill the frame.
    Fill,
    /// Whole, on a darkened copy of itself.
    Backdrop,
    /// Whole, padded on a light tile.
    Tile,
}

impl Kind {
    pub(in crate::shell::rich) fn parse(kind: &str) -> Option<Self> {
        Some(match kind {
            "person" => Self::Person,
            "group" => Self::Group,
            "place" => Self::Place,
            "film" | "show" => Self::Poster,
            "book" => Self::Book,
            "album" | "song" | "podcast" => Self::Album,
            "product" => Self::Product,
            "artwork" => Self::Artwork,
            "food" => Self::Food,
            "video" => Self::Video,
            "logo" => Self::Logo,
            _ => return None,
        })
    }

    /// An Image's own kind, else its template's. An Image naming an artist
    /// is album art, as the catalog lookup already assumes.
    pub(in crate::shell::rich) fn of(own: &str, template: Option<Self>, artist: &str) -> Self {
        Self::parse(own)
            .or(template)
            .unwrap_or(if artist.trim().is_empty() {
                Self::Photo
            } else {
                Self::Album
            })
    }

    /// The frame's width over its height.
    pub(in crate::shell::rich) fn ratio(self) -> f32 {
        match self {
            Self::Photo | Self::Group | Self::Place => 1.5,
            Self::Person => 0.75,
            Self::Poster | Self::Book => 2. / 3.,
            Self::Album | Self::Product | Self::Logo | Self::Face => 1.,
            Self::Artwork | Self::Food => 4. / 3.,
            Self::Video => 16. / 9.,
        }
    }

    /// Where a crop of a tall picture keeps its rows: faces sit high.
    fn anchor(self) -> f32 {
        match self {
            Self::Person => 0.18,
            Self::Face => 0.12,
            Self::Group => 0.3,
            Self::Photo | Self::Video => 0.35,
            _ => 0.5,
        }
    }

    /// Photos are cropped to fill a gallery tile; objects keep their frame.
    pub(in crate::shell::rich) fn photographic(self) -> bool {
        matches!(
            self,
            Self::Photo
                | Self::Person
                | Self::Face
                | Self::Group
                | Self::Place
                | Self::Food
                | Self::Video
        )
    }

    fn fit(self, source: Option<(u32, u32)>) -> Fit {
        match self {
            Self::Product | Self::Logo => Fit::Tile,
            Self::Artwork => Fit::Backdrop,
            // A poster close to 2:3 fills its frame; a wide still stays whole.
            Self::Poster | Self::Book
                if source.is_some_and(|(w, h)| {
                    h > 0 && ((w as f32 / h as f32) / self.ratio() - 1.).abs() > 0.12
                }) =>
            {
                Fit::Backdrop
            }
            _ => Fit::Fill,
        }
    }

    pub(in crate::shell::rich) fn glyph(self) -> Glyph {
        match self {
            Self::Photo => Glyph::Image,
            Self::Person | Self::Face => Glyph::User,
            Self::Group => Glyph::Users,
            Self::Place => Glyph::MapPin,
            Self::Poster => Glyph::Film,
            Self::Book => Glyph::BookOpen,
            Self::Album => Glyph::Music,
            Self::Product => Glyph::Package,
            Self::Artwork => Glyph::Palette,
            Self::Food => Glyph::Utensils,
            Self::Video => Glyph::Play,
            Self::Logo => Glyph::Shapes,
        }
    }
}

/// The pixels of a `w`×`h` picture a `ratio` frame keeps: centered across,
/// and `anchor` of the way down when the picture is taller than the frame.
fn crop_rect(w: u32, h: u32, ratio: f32, anchor: f32) -> (u32, u32, u32, u32) {
    if w == 0 || h == 0 {
        return (0, 0, w, h);
    }
    if w as f32 / h as f32 > ratio {
        let cw = ((h as f32 * ratio).round() as u32).clamp(1, w);
        ((w - cw) / 2, 0, cw, h)
    } else {
        let ch = ((w as f32 / ratio).round() as u32).clamp(1, h);
        let y = ((h - ch) as f32 * anchor.clamp(0., 1.)).round() as u32;
        (0, y, w, ch)
    }
}

fn crop(bytes: &[u8], ratio: f32, anchor: f32) -> Option<RenderImage> {
    let pixels = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (x, y, w, h) = crop_rect(pixels.width(), pixels.height(), ratio, anchor);
    let mut out = image::imageops::crop_imm(&pixels, x, y, w, h).to_image();
    // GPUI rasters are BGRA.
    for pixel in out.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(RenderImage::new(vec![image::Frame::new(out)]))
}

enum Crop {
    Pending,
    Ready(Arc<RenderImage>),
    Failed,
}

/// Crops shared by every view, so reopening a chat reuses its rasters.
#[derive(Default)]
struct Crops(HashMap<(u64, u32, u32), Crop>);
impl Global for Crops {}

/// GPUI rounds an image's own corners, not the clip around it, so a picture
/// scaled past its frame shows square corners. Crop the pixels to the frame
/// instead, off the main thread. `None` while the crop is being made.
fn cropped(
    image: &Arc<Image>,
    ratio: f32,
    anchor: f32,
    cx: &mut App,
) -> Option<Result<Arc<RenderImage>, ()>> {
    let key = (
        image.id,
        (ratio * 1000.).round() as u32,
        (anchor * 1000.).round() as u32,
    );
    match cx.default_global::<Crops>().0.get(&key) {
        Some(Crop::Ready(raster)) => return Some(Ok(raster.clone())),
        Some(Crop::Failed) => return Some(Err(())),
        Some(Crop::Pending) => return None,
        None => {}
    }
    cx.default_global::<Crops>().0.insert(key, Crop::Pending);
    let image = image.clone();
    let task = cx
        .background_executor()
        .spawn(async move { crop(&image.bytes, ratio, anchor) });
    cx.spawn(async move |cx| {
        let raster = task.await;
        cx.update(|cx| {
            cx.default_global::<Crops>().0.insert(
                key,
                raster.map_or(Crop::Failed, |r| Crop::Ready(Arc::new(r))),
            );
            cx.refresh_windows();
        });
    })
    .detach();
    None
}

fn fade(image: &Image, w: &mut Window, cx: &mut App) -> f32 {
    let Some(owner) = w
        .root::<gpui_component::Root>()
        .flatten()
        .and_then(|root| root.read(cx).view().clone().downcast::<Workspace>().ok())
    else {
        return 1.;
    };
    let ws = owner.read(cx);
    ws.media
        .previews
        .opacity(image, ws.hub.appearance.still || cx.reduce_motion(), w, cx)
}

/// Corner radii, clockwise from the top left.
pub(in crate::shell::rich) type Round = [f32; 4];

fn rounded<T: Styled>(element: T, [tl, tr, br, bl]: Round) -> T {
    element
        .rounded_tl(px(tl))
        .rounded_tr(px(tr))
        .rounded_br(px(br))
        .rounded_bl(px(bl))
}

/// The picture cropped to fill, or scaled to cover when it can't be decoded.
fn filled(image: &Arc<Image>, kind: Kind, anchor: f32, round: Round, cx: &mut App) -> AnyElement {
    match cropped(image, kind.ratio(), anchor, cx) {
        Some(Ok(raster)) => rounded(img(raster).size_full(), round).into_any_element(),
        Some(Err(())) => img(image.clone())
            .size_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        None => div().into_any_element(),
    }
}

/// An object kept whole at its own shape.
fn whole(image: &Arc<Image>, index: usize) -> Img {
    img(image.clone())
        .w_full()
        .flex_1()
        .min_h_0()
        .object_fit(ObjectFit::Contain)
        .debug_selector(move || format!("media-object-{index}"))
}

/// Light tile for products and logos, in both appearances.
const TILE: u32 = 0xeeedf3;

/// A picture in its kind's frame, filling the size the caller gives it. A
/// failed picture is a plain tile with the kind's glyph, never a hole.
pub(in crate::shell::rich) fn frame(
    picture: &PictureState,
    kind: Kind,
    round: Round,
    index: usize,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let radius = round.into_iter().fold(0., f32::max);
    let base = rounded(div(), round)
        .relative()
        .size_full()
        .overflow_hidden()
        .bg(rgb(hig::RAISED));
    let PictureState::Ready(image, dims) = picture else {
        let loading = matches!(picture, PictureState::Loading);
        return base
            .flex()
            .items_center()
            .justify_center()
            .debug_selector(move || {
                if loading {
                    "photo-loading".into()
                } else {
                    "photo-unavailable".into()
                }
            })
            .when(!loading, |d| {
                d.child(hig::icon(kind.glyph(), MUTED, 22.).opacity(0.7))
            });
    };
    let alpha = fade(image, w, cx);
    let layer = || div().absolute().inset_0();
    let photo = layer()
        .opacity(alpha)
        .debug_selector(move || format!("media-photo-{index}"));
    let framed = match kind.fit(*dims) {
        Fit::Fill => base.child(photo.child(filled(image, kind, kind.anchor(), round, cx))),
        Fit::Backdrop => {
            let mut veil = rgb(BG);
            veil.a = 0.62;
            base.child(
                layer()
                    .opacity(alpha * 0.6)
                    .child(filled(image, kind, 0.5, round, cx)),
            )
            .child(layer().bg(veil))
            .child(
                photo
                    .flex()
                    .flex_col()
                    .p(px(radius * 0.5))
                    .child(whole(image, index)),
            )
        }
        Fit::Tile => base
            .bg(gpui::rgb(TILE))
            .border_1()
            .border_color(rgb(hig::LINE))
            .child(
                photo
                    .flex()
                    .flex_col()
                    .p(px(radius.max(8.)))
                    .child(whole(image, index)),
            ),
    };
    framed.when(kind == Kind::Video, |d| {
        d.child(
            layer().flex().items_center().justify_center().child(
                div()
                    .size(px(34.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(hig::CHROME))
                    .child(hig::icon(Glyph::Play, TEXT, 15.)),
            ),
        )
    })
}

/// The first picture that hasn't failed: a spare stands in only once the
/// one before it is known to be bad, so a shown picture never swaps.
pub(in crate::shell::rich) fn first_usable(states: &[PictureState]) -> usize {
    states
        .iter()
        .position(|s| !matches!(s, PictureState::Failed))
        .unwrap_or(0)
}

/// Once every thumbnail has settled, a list where most failed reads better
/// as plain rows than as a column of glyph tiles.
pub(in crate::shell::rich) fn drop_thumbnails(states: &[&PictureState]) -> bool {
    !states.is_empty()
        && !states.iter().any(|s| matches!(s, PictureState::Loading))
        && states
            .iter()
            .filter(|s| matches!(s, PictureState::Failed))
            .count()
            * 2
            > states.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portraits_keep_the_top_and_wide_pictures_crop_both_sides() {
        // A 2:3 portrait in a 3:4 frame keeps its top rows, not its middle.
        assert_eq!(
            crop_rect(600, 900, 0.75, Kind::Person.anchor()),
            (0, 18, 600, 800)
        );
        // A 3:2 photo in a square frame loses equal strips on both sides.
        assert_eq!(crop_rect(1200, 800, 1., 0.5), (200, 0, 800, 800));
        // A picture already the frame's shape is untouched.
        assert_eq!(crop_rect(800, 450, 16. / 9., 0.5), (0, 0, 800, 450));
        assert_eq!(crop_rect(0, 10, 1., 0.5), (0, 0, 0, 10));
    }

    #[test]
    fn photos_fill_and_objects_stay_whole() {
        assert_eq!(Kind::Person.fit(Some((600, 900))), Fit::Fill);
        assert_eq!(Kind::Product.fit(Some((600, 900))), Fit::Tile);
        assert_eq!(Kind::Artwork.fit(None), Fit::Backdrop);
        assert_eq!(Kind::Poster.fit(Some((1000, 1500))), Fit::Fill);
        assert_eq!(
            Kind::Poster.fit(Some((1600, 900))),
            Fit::Backdrop,
            "a wide still is shown whole"
        );
        assert_eq!(Kind::of("", None, "Dua Lipa"), Kind::Album);
        assert_eq!(Kind::of("", Some(Kind::Place), ""), Kind::Place);
        assert_eq!(Kind::of("person", Some(Kind::Place), ""), Kind::Person);
        assert_eq!(Kind::of("", None, ""), Kind::Photo);
    }

    #[test]
    fn spares_stand_in_only_for_failures_and_lists_drop_mostly_failed_thumbnails() {
        use PictureState::{Failed, Loading};
        assert_eq!(first_usable(&[Failed, Loading, Failed]), 1);
        assert_eq!(first_usable(&[Loading, Failed]), 0);
        assert_eq!(first_usable(&[Failed, Failed]), 0);
        assert!(drop_thumbnails(&[&Failed, &Failed, &Failed]));
        assert!(
            !drop_thumbnails(&[&Failed, &Failed, &Loading]),
            "wait for every row"
        );
        assert!(!drop_thumbnails(&[]));
    }
}
