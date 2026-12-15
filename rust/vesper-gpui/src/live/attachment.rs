//! Files retain their original paths. Pasted pixels live with the draft and are
//! uploaded only on Send. Keep the old string representation for file paths.
use gpui::{Image, ImageFormat};
use std::{io::Cursor, path::PathBuf, sync::Arc};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum Attachment {
    File(PathBuf),
    Paste {
        paste: String,
        #[serde(skip)]
        image: Option<Arc<Image>>,
    },
}

impl Attachment {
    pub const LIMIT: usize = 25 * 1024 * 1024;

    pub fn pasted(mut bytes: Vec<u8>) -> Result<Self, &'static str> {
        use image::ImageFormat as F;
        if bytes.len() > Self::LIMIT {
            return Err("Paste an image smaller than 25 MB");
        }
        let reader = image::ImageReader::new(Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|_| "Unreadable clipboard image")?;
        let format = reader.format();
        let (width, height) = reader
            .into_dimensions()
            .map_err(|_| "Unsupported clipboard image")?;
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 32_000_000 {
            return Err("Paste an image up to 32 megapixels");
        }
        let kind = match format {
            Some(F::Png) => ImageFormat::Png,
            Some(F::Jpeg) => ImageFormat::Jpeg,
            Some(F::Gif) => ImageFormat::Gif,
            Some(F::WebP) => ImageFormat::Webp,
            Some(F::Tiff | F::Bmp) => {
                let frame =
                    image::load_from_memory(&bytes).map_err(|_| "Cannot decode clipboard image")?;
                let mut png = Cursor::new(Vec::new());
                frame
                    .write_to(&mut png, F::Png)
                    .map_err(|_| "Cannot convert clipboard image")?;
                bytes = png.into_inner();
                ImageFormat::Png
            }
            _ => return Err("Paste a PNG, JPEG, GIF, WebP, BMP or TIFF image"),
        };
        if bytes.len() > Self::LIMIT {
            return Err("Converted image exceeds 25 MB");
        }
        let image = Image::from_bytes(kind, bytes);
        let paste = format!("pasted-{:016x}.{}", image.id, kind.extension());
        Ok(Self::Paste {
            paste,
            image: Some(Arc::new(image)),
        })
    }

    pub fn name(&self) -> &str {
        match self {
            Self::File(path) => path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Attachment"),
            Self::Paste { paste, .. } => paste,
        }
    }
}
impl From<&str> for Attachment {
    fn from(path: &str) -> Self {
        Self::File(path.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipboard_tiff_becomes_png_and_file_drafts_stay_compatible() {
        let mut tiff = Cursor::new(vec![]);
        image::DynamicImage::new_rgb8(3, 2)
            .write_to(&mut tiff, image::ImageFormat::Tiff)
            .unwrap();
        let pasted = Attachment::pasted(tiff.into_inner()).unwrap();
        assert!(pasted.name().ends_with(".png"));
        let Attachment::Paste {
            image: Some(image), ..
        } = pasted
        else {
            panic!()
        };
        assert_eq!(image::load_from_memory(image.bytes()).unwrap().width(), 3);
        assert!(Attachment::pasted(b"not an image".to_vec()).is_err());
        let old: Attachment = serde_json::from_str(r#""/tmp/file.pdf""#).unwrap();
        assert_eq!(old.name(), "file.pdf");
    }
}
