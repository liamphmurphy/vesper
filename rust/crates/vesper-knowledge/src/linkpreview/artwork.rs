use url::Url;

fn compact(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn dimensions(word: &str) -> bool {
    word.split_once('x')
        .is_some_and(|(w, h)| w.parse::<u32>().is_ok() && h.parse::<u32>().is_ok())
}

/// A page can name the subject while its social preview just names the
/// publisher. Compare the whole filename stem, ignoring CMS crop/size
/// decorations. A publisher credit in a portrait filename isn't enough.
pub(crate) fn publisher_art(image: &Url, page: &str, site: &str, subject: &str) -> bool {
    let Some(file) = image.path_segments().and_then(|mut path| path.next_back()) else {
        return false;
    };
    let file = percent_encoding::percent_decode_str(file)
        .decode_utf8_lossy()
        .to_lowercase();
    let stem = file
        .rsplit_once('.')
        .map_or(file.as_str(), |(stem, _)| stem);
    let stem = stem.strip_prefix("cropped-").unwrap_or(stem);
    let stem = stem
        .rsplit_once(['-', '_', ' '])
        .filter(|(_, suffix)| dimensions(suffix))
        .map_or(stem, |(name, _)| name);
    let name = compact(stem);
    if matches!(
        name.as_str(),
        "icon"
            | "siteicon"
            | "appletouchicon"
            | "favicon"
            | "logo"
            | "ogdefault"
            | "defaultog"
            | "defaultogimage"
            | "ogdefaultimage"
            | "defaultimage"
            | "placeholder"
            | "watermark"
    ) {
        return true;
    }
    if name.is_empty() || name == compact(subject) {
        return false;
    }
    // Without og:site_name the preview carries the page's hostname.
    let host = vesper_proto::photos::display_domain(page, site);
    name == compact(site)
        || host
            .split_once('.')
            .is_some_and(|(label, _)| name == compact(label))
}
