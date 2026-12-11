//! Renders `macos/Resources/AppIcon.icns` from `assets/logo.svg` and the Dusk Prism
//! menu bar template PNGs into `macos/Resources/tray/` using `resvg`.
//!
//! Replaces `macos/scripts/gen-icon.mjs` and `macos/scripts/gen-tray-icons.mjs`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Resolvers, Tree};

/// Apple `.icns` OSType PNG chunk types and pixel dimensions.
const ICNS_CHUNKS: &[(&[u8; 4], u32)] = &[
    (b"icp4", 16),
    (b"icp5", 32),
    (b"icp6", 64),
    (b"ic07", 128),
    (b"ic08", 256),
    (b"ic09", 512),
    (b"ic10", 1024),
    (b"ic11", 32),
    (b"ic12", 64),
    (b"ic13", 256),
    (b"ic14", 512),
];

/// Dusk Prism monochrome silhouette positioned slightly left-of-center so the
/// top-right attention dot at (17.6, 4.4) sits in a clean open pocket.
const LEFT_FACET: &str = "9.6,2.8 9.6,19.2 3.2,10.6";
const LEFT_FACET_INSET: &str = "9.6,3.6 9.6,18.4 3.8,10.6";
const RIGHT_FACET: &str = "11.2,4.1 16.5,10.6 11.2,17.9";

pub fn run(repo_root: &Path) -> Result<()> {
    generate_app_icon(repo_root)?;
    generate_tray_icons(repo_root)?;
    Ok(())
}

pub fn render_svg_png(svg_source: &str, width: u32) -> Result<Vec<u8>> {
    let options = Options::default();
    let resolvers = Resolvers::default();
    let tree = Tree::from_str(svg_source, &options, &resolvers).context("parse SVG")?;
    let src_size = tree.size();
    let src_w = src_size.width();
    let src_h = src_size.height();
    if src_w <= 0.0 || src_h <= 0.0 {
        return Err(anyhow!("SVG has non-positive dimensions ({src_w}x{src_h})"));
    }
    let scale = width as f32 / src_w;
    let height = ((src_h * scale).round() as u32).max(1);
    let mut pixmap =
        Pixmap::new(width, height).ok_or_else(|| anyhow!("allocate pixmap {width}x{height}"))?;
    let transform = Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap.encode_png().context("encode PNG")
}

pub fn encode_icns(chunks: &[(&[u8; 4], &[u8])]) -> Result<Vec<u8>> {
    let mut total_size: usize = 8;
    for (_, png) in chunks {
        total_size = total_size
            .checked_add(8)
            .and_then(|v| v.checked_add(png.len()))
            .ok_or_else(|| anyhow!("icns size overflow"))?;
    }
    let total_u32 = u32::try_from(total_size).context("icns size exceeds u32")?;
    let mut out = Vec::with_capacity(total_size);
    out.extend_from_slice(b"icns");
    out.extend_from_slice(&total_u32.to_be_bytes());
    for (chunk_type, png) in chunks {
        let entry_len = u32::try_from(8 + png.len()).context("icns chunk size exceeds u32")?;
        out.extend_from_slice(*chunk_type);
        out.extend_from_slice(&entry_len.to_be_bytes());
        out.extend_from_slice(png);
    }
    Ok(out)
}

fn generate_app_icon(repo_root: &Path) -> Result<()> {
    let svg_path = repo_root.join("assets/logo.svg");
    let resources_dir = repo_root.join("macos/Resources");
    let svg_source =
        fs::read_to_string(&svg_path).with_context(|| format!("read {}", svg_path.display()))?;
    fs::create_dir_all(&resources_dir)
        .with_context(|| format!("create {}", resources_dir.display()))?;

    let mut png_cache: HashMap<u32, Vec<u8>> = HashMap::new();
    for &(_, size) in ICNS_CHUNKS {
        if let std::collections::hash_map::Entry::Vacant(slot) = png_cache.entry(size) {
            let png = render_svg_png(&svg_source, size)
                .with_context(|| format!("render logo.svg at {size}px"))?;
            slot.insert(png);
        }
    }

    let mut chunks: Vec<(&[u8; 4], &[u8])> = Vec::with_capacity(ICNS_CHUNKS.len());
    for &(chunk_type, size) in ICNS_CHUNKS {
        let png = png_cache
            .get(&size)
            .ok_or_else(|| anyhow!("missing cached PNG for size {size}"))?;
        chunks.push((chunk_type, png.as_slice()));
    }

    let icns = encode_icns(&chunks)?;
    let out_path = resources_dir.join("AppIcon.icns");
    fs::write(&out_path, &icns).with_context(|| format!("write {}", out_path.display()))?;
    println!(
        "Generated macos/Resources/AppIcon.icns ({} bytes)",
        icns.len()
    );
    Ok(())
}

fn generate_tray_icons(repo_root: &Path) -> Result<()> {
    let out_dir = repo_root.join("macos/Resources/tray");
    fs::create_dir_all(&out_dir).with_context(|| format!("create {}", out_dir.display()))?;

    for stale in ["trayError.png", "trayError@2x.png"] {
        let p = out_dir.join(stale);
        if p.exists() {
            fs::remove_file(&p).with_context(|| format!("remove stale {}", p.display()))?;
        }
    }

    let icons = [
        (
            "trayTemplate",
            format!(
                r##"<polygon points="{LEFT_FACET}" fill="#000"/><polygon points="{RIGHT_FACET}" fill="none" stroke="#000" stroke-width="1.6" stroke-linejoin="round"/>"##
            ),
        ),
        (
            "trayStartingTemplate",
            format!(
                r##"<polygon points="{LEFT_FACET_INSET}" fill="none" stroke="#000" stroke-width="1.35" stroke-linejoin="round"/><polygon points="{RIGHT_FACET}" fill="none" stroke="#000" stroke-width="1.35" stroke-linejoin="round"/>"##
            ),
        ),
        (
            "trayErrorTemplate",
            format!(
                r##"<g opacity="0.45"><polygon points="{LEFT_FACET}" fill="#000"/><polygon points="{RIGHT_FACET}" fill="none" stroke="#000" stroke-width="1.6" stroke-linejoin="round"/></g>"##
            ),
        ),
    ];

    for (name, body) in icons {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22" viewBox="0 0 22 22">{body}</svg>"#
        );
        for (suffix, size) in [("", 22_u32), ("@2x", 44_u32)] {
            let png = render_svg_png(&svg, size)
                .with_context(|| format!("render tray icon {name}{suffix}"))?;
            let path = out_dir.join(format!("{name}{suffix}.png"));
            fs::write(&path, png).with_context(|| format!("write {}", path.display()))?;
        }
    }

    println!("Wrote tray icons to {}", out_dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_icns_container_and_png() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><rect width="16" height="16" fill="#000"/></svg>"##;
        let png = render_svg_png(svg, 16).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let icns = encode_icns(&[(b"icp4", &png)]).unwrap();
        assert_eq!(&icns[..4], b"icns");
        let total = u32::from_be_bytes([icns[4], icns[5], icns[6], icns[7]]) as usize;
        assert_eq!(total, icns.len());
        assert_eq!(&icns[8..12], b"icp4");
    }

    #[test]
    fn generates_app_icns_and_tray_pngs_from_repo_logo() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        let tmp = tempfile::TempDir::new().unwrap();
        let assets = tmp.path().join("assets");
        fs::create_dir_all(&assets).unwrap();
        fs::copy(repo_root.join("assets/logo.svg"), assets.join("logo.svg")).unwrap();

        run(tmp.path()).unwrap();

        let icns = fs::read(tmp.path().join("macos/Resources/AppIcon.icns")).unwrap();
        assert_eq!(&icns[..4], b"icns");
        assert!(icns.len() > 10_000);
        for name in [
            "trayTemplate.png",
            "trayTemplate@2x.png",
            "trayStartingTemplate.png",
            "trayStartingTemplate@2x.png",
            "trayErrorTemplate.png",
            "trayErrorTemplate@2x.png",
        ] {
            let png = fs::read(tmp.path().join("macos/Resources/tray").join(name)).unwrap();
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        }
    }
}
