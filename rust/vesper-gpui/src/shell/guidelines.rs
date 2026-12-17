//! Bundled design reference. Only the checked-in document goes to the browser.
//! User files and assistant output keep their separate preview boundary.
use super::*;
use std::io::{self, Write};
use tempfile::NamedTempFile;

pub(super) const HTML: &str = include_str!("../../../../docs/design-system/hig.html");

// Keep the private file available for reloads until the application exits.
struct Guide(NamedTempFile);
impl Global for Guide {}

impl Guide {
    fn create() -> io::Result<Self> {
        let mut file = tempfile::Builder::new()
            .prefix("vesper-hig-")
            .suffix(".html")
            .tempfile()?;
        file.write_all(HTML.as_bytes())?;
        Ok(Self(file))
    }
    fn url(&self) -> url::Url {
        url::Url::from_file_path(self.0.path()).expect("absolute temporary file path")
    }
}

pub(super) fn open(w: &mut Window, cx: &mut App) {
    if !cx.has_global::<Guide>() {
        match Guide::create() {
            Ok(guide) => cx.set_global(guide),
            Err(error) => {
                drop(w.prompt(
                    PromptLevel::Warning,
                    "Couldn’t open the design guide",
                    Some(&error.to_string()),
                    &["OK"],
                    cx,
                ));
                return;
            }
        }
    }
    let mut url = cx.global::<Guide>().url();
    if !palette::dark() {
        url.query_pairs_mut().append_pair("mode", "light");
    }
    if cfg!(target_os = "linux") {
        url.query_pairs_mut().append_pair("platform", "linux");
    }
    cx.open_url(url.as_str());
}

#[cfg(test)]
#[core::prelude::v1::test]
fn offline_guide_only_contains_bundled_material() {
    assert!(
        !HTML.contains("vesper://"),
        "The bundled guide must work without a workspace"
    );
    let guide = Guide::create().unwrap();
    let path = guide.url().to_file_path().unwrap();
    assert_eq!(path.extension().unwrap(), "html");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), HTML);
    drop(guide);
    assert!(!path.exists());
}
