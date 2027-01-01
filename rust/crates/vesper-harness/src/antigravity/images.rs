//! Local collection of generated images saved by Antigravity (`agy`).
//!
//! Antigravity saves generated images inside its own home (`~/.gemini/…`) or
//! inside the per-turn isolated home created by [`super::launch`]
//! (`<tmp>/vesper-agy-home-<tag>/.gemini/…`), whose `brain/` directory symlinks
//! back to the real `$HOME/.gemini/antigravity-cli/brain/`. Node Link process
//! executors call [`collect_generated_images`] after a turn with
//! [`ImageDelivery::Collected`](crate::agentdef::ImageDelivery::Collected)
//! finishes cleanly with an empty outbox.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

/// Matches an Antigravity conversation ID so it can safely name a directory
/// and filename prefix: `^[A-Za-z0-9][A-Za-z0-9_-]*$`.
pub fn valid_conversation_id(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Collects up to `max_files` generated image files (each at most
/// `max_file_bytes`) from Antigravity's `.gemini/` directory under `home` (or a
/// verified per-turn isolated home under `extra_tmp_dirs` / system temp dirs).
///
/// Paths reported by the harness parser (`reported_paths`) are checked first;
/// if none match and `conversation` is a valid ID, `$home/.gemini` is walked up
/// to depth 6 for directories named `conversation`. Regular image files only;
/// final symlinks and `..` / `.` traversal segments are always rejected.
pub fn collect_generated_images(
    home: &Path,
    extra_tmp_dirs: &[PathBuf],
    conversation: &str,
    reported_paths: &[String],
    max_files: usize,
    max_file_bytes: usize,
) -> Vec<(String, Vec<u8>)> {
    if max_files == 0 || max_file_bytes == 0 {
        return Vec::new();
    }
    let valid_conv = valid_conversation_id(conversation);
    let tag = if valid_conv {
        &conversation[..conversation.len().min(8)]
    } else {
        "img"
    };
    let root = home.join(".gemini");
    let root_ok = is_real_dir(&root);
    let root_canon = if root_ok {
        fs::canonicalize(&root).ok()
    } else {
        None
    };
    let allowed_tmps = allowed_temp_roots(extra_tmp_dirs);

    let mut out = Vec::new();
    let mut seen_names = HashSet::new();

    for raw in reported_paths {
        if out.len() >= max_files {
            break;
        }
        let path = Path::new(raw);
        if !path.is_absolute() || has_dot_components(path) {
            continue;
        }
        if root_ok
            && let Some(rel) = path.strip_prefix(&root).ok().or_else(|| {
                root_canon
                    .as_ref()
                    .and_then(|rc| path.strip_prefix(rc).ok())
            })
        {
            if no_symlink_components(&root, rel) {
                take_image_file(
                    &root.join(rel),
                    tag,
                    max_files,
                    max_file_bytes,
                    &mut seen_names,
                    &mut out,
                );
            }
            continue;
        }
        if let Some((iso_dir, rel)) = split_isolated_home_gemini(path) {
            let mut took = false;
            if root_ok && no_symlink_components(&root, &rel) {
                took = take_image_file(
                    &root.join(&rel),
                    tag,
                    max_files,
                    max_file_bytes,
                    &mut seen_names,
                    &mut out,
                );
            }
            let iso_gemini = iso_dir.join(".gemini");
            if !took
                && is_allowed_isolated_home(&iso_dir, &allowed_tmps)
                && is_real_dir(&iso_gemini)
                && no_symlink_components(&iso_gemini, &rel)
            {
                take_image_file(
                    &iso_gemini.join(&rel),
                    tag,
                    max_files,
                    max_file_bytes,
                    &mut seen_names,
                    &mut out,
                );
            }
        }
    }

    if out.is_empty() && root_ok && valid_conv {
        let mut conv_dirs = Vec::new();
        find_conversation_dirs(&root, conversation, 0, &mut conv_dirs);
        for dir in conv_dirs {
            if out.len() >= max_files {
                break;
            }
            collect_from_conversation_dir(
                &dir,
                tag,
                max_files,
                max_file_bytes,
                &mut seen_names,
                &mut out,
            );
        }
    }

    out
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
}

/// Checks that no component along `base/rel` (relative to `base`) is a symlink.
fn no_symlink_components(base: &Path, rel: &Path) -> bool {
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(part) = comp else {
            return false;
        };
        cur.push(part);
        let Ok(meta) = fs::symlink_metadata(&cur) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
    }
    true
}

fn has_dot_components(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
}

fn allowed_temp_roots(extra_tmp_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push = |p: PathBuf| {
        if let Ok(canon) = fs::canonicalize(&p)
            && !roots.contains(&canon)
        {
            roots.push(canon);
        }
    };
    for dir in extra_tmp_dirs {
        push(dir.clone());
    }
    for key in ["TMPDIR", "TEMP", "TMP"] {
        if let Some(val) = std::env::var_os(key).filter(|v| !v.is_empty()) {
            push(PathBuf::from(val));
        }
    }
    push(std::env::temp_dir());
    for fallback in ["/tmp", "/var/tmp", "/usr/tmp"] {
        push(PathBuf::from(fallback));
    }
    roots
}

/// Splits `<base>/vesper-agy-home-<tag>/.gemini/<rel>` into
/// `(<base>/vesper-agy-home-<tag>, <rel>)`. Rejects relative paths and any
/// `.` or `..` components.
fn split_isolated_home_gemini(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let comps: Vec<Component<'_>> = path.components().collect();
    if !matches!(comps.first(), Some(Component::RootDir)) || has_dot_components(path) {
        return None;
    }
    for i in 1..comps.len().saturating_sub(2) {
        let Component::Normal(seg) = comps[i] else {
            continue;
        };
        let Some(seg_str) = seg.to_str() else {
            continue;
        };
        let Some(suffix) = seg_str.strip_prefix("vesper-agy-home-") else {
            continue;
        };
        if suffix.is_empty() {
            continue;
        }
        if !matches!(comps[i + 1], Component::Normal(g) if g == ".gemini") {
            continue;
        }
        let mut iso_dir = PathBuf::new();
        for c in &comps[..=i] {
            iso_dir.push(c.as_os_str());
        }
        let mut rel = PathBuf::new();
        for c in &comps[i + 2..] {
            if let Component::Normal(part) = c {
                rel.push(part);
            } else {
                return None;
            }
        }
        if rel.as_os_str().is_empty() {
            return None;
        }
        return Some((iso_dir, rel));
    }
    None
}

fn is_allowed_isolated_home(iso_dir: &Path, allowed_tmps: &[PathBuf]) -> bool {
    if !is_real_dir(iso_dir) {
        return false;
    }
    let Some(parent) = iso_dir.parent() else {
        return false;
    };
    let Ok(parent_canon) = fs::canonicalize(parent) else {
        return false;
    };
    allowed_tmps.contains(&parent_canon)
}

fn has_image_ext(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
}

fn take_image_file(
    path: &Path,
    tag: &str,
    max_files: usize,
    max_file_bytes: usize,
    seen_names: &mut HashSet<String>,
    out: &mut Vec<(String, Vec<u8>)>,
) -> bool {
    if out.len() >= max_files {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.is_empty()
        || name.starts_with('.')
        || name.starts_with('-')
        || name.contains(['/', '\\', '\0'])
        || !has_image_ext(name)
    {
        return false;
    }
    let dest = format!("agy-{tag}-{name}");
    if dest.len() > 255 || seen_names.contains(&dest) {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || meta.len() == 0
        || meta.len() > max_file_bytes as u64
    {
        return false;
    }
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= max_file_bytes as u64)
    {
        return false;
    }
    let mut bytes = Vec::new();
    if file
        .take(max_file_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.is_empty()
        || bytes.len() > max_file_bytes
    {
        return false;
    }
    seen_names.insert(dest.clone());
    out.push((dest, bytes));
    true
}

fn find_conversation_dirs(dir: &Path, conv: &str, depth: usize, found: &mut Vec<PathBuf>) {
    const MAX_DEPTH: usize = 6;
    const MAX_DIRS: usize = 4;
    if found.len() >= MAX_DIRS || depth >= MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| is_real_dir(p))
        .collect();
    subdirs.sort();
    for sub in subdirs {
        if found.len() >= MAX_DIRS {
            break;
        }
        if sub.file_name().and_then(|n| n.to_str()) == Some(conv) {
            found.push(sub);
        } else {
            find_conversation_dirs(&sub, conv, depth + 1, found);
        }
    }
}

fn collect_from_conversation_dir(
    dir: &Path,
    tag: &str,
    max_files: usize,
    max_file_bytes: usize,
    seen_names: &mut HashSet<String>,
    out: &mut Vec<(String, Vec<u8>)>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        if out.len() >= max_files {
            break;
        }
        if is_real_dir(&p) {
            let Ok(nested) = fs::read_dir(&p) else {
                continue;
            };
            let mut sub_paths: Vec<PathBuf> =
                nested.filter_map(Result::ok).map(|e| e.path()).collect();
            sub_paths.sort();
            for sp in sub_paths {
                if out.len() >= max_files {
                    break;
                }
                take_image_file(&sp, tag, max_files, max_file_bytes, seen_names, out);
            }
        } else {
            take_image_file(&p, tag, max_files, max_file_bytes, seen_names, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn write_file(path: &Path, data: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, data).expect("write");
    }

    #[test]
    fn collects_direct_home_and_fallback_conversation_images() {
        let home = tempfile::tempdir().expect("home");
        let conv = "76b70c82-ee6e-4fae-bcf0-2f5f0e8dc72a";
        let direct = home
            .path()
            .join(".gemini/antigravity-cli/brain")
            .join(conv)
            .join("battlemap.png");
        let nested = home
            .path()
            .join(".gemini/antigravity-cli/brain")
            .join(conv)
            .join("sub/detail.WEBP");
        let ignored = home
            .path()
            .join(".gemini/antigravity-cli/brain")
            .join(conv)
            .join("notes.txt");
        write_file(&direct, b"PNGDATA");
        write_file(&nested, b"WEBPDATA");
        write_file(&ignored, b"text");

        // Direct reported path.
        let got = collect_generated_images(
            home.path(),
            &[],
            conv,
            &[direct.to_string_lossy().into_owned()],
            4,
            1024,
        );
        assert_eq!(
            got,
            vec![("agy-76b70c82-battlemap.png".into(), b"PNGDATA".to_vec())]
        );

        // Fallback directory walk when no paths were reported.
        let got = collect_generated_images(home.path(), &[], conv, &[], 4, 1024);
        assert_eq!(
            got,
            vec![
                ("agy-76b70c82-battlemap.png".into(), b"PNGDATA".to_vec()),
                ("agy-76b70c82-detail.WEBP".into(), b"WEBPDATA".to_vec()),
            ]
        );
    }

    #[test]
    fn collects_from_isolated_home_both_symlinked_brain_and_iso_only_artifacts() {
        let home = tempfile::tempdir().expect("home");
        let tmp = tempfile::tempdir().expect("tmp");
        let iso = tmp.path().join("vesper-agy-home-abc12345");
        let parent_conv = "11111111-2222-3333-4444-555555555555";
        let sub_conv = "99999999-8888-7777-6666-555555555555";

        // 1. Subagent image saved via symlinked brain/ into real home under subagent's conv ID.
        let real_brain_file = home
            .path()
            .join(".gemini/antigravity-cli/brain")
            .join(sub_conv)
            .join("tower.png");
        write_file(&real_brain_file, b"BRAINIMG");
        let iso_reported_brain = iso
            .join(".gemini/antigravity-cli/brain")
            .join(sub_conv)
            .join("tower.png");

        // 2. Artifact image saved only inside the isolated home (not symlinked into real home).
        let iso_only_file = iso
            .join(".gemini/antigravity-cli/artifacts")
            .join(parent_conv)
            .join("map.png");
        write_file(&iso_only_file, b"ISOIMG");

        let got = collect_generated_images(
            home.path(),
            &[tmp.path().to_path_buf()],
            parent_conv,
            &[
                iso_reported_brain.to_string_lossy().into_owned(),
                iso_only_file.to_string_lossy().into_owned(),
            ],
            4,
            1024,
        );
        assert_eq!(
            got,
            vec![
                ("agy-11111111-tower.png".into(), b"BRAINIMG".to_vec()),
                ("agy-11111111-map.png".into(), b"ISOIMG".to_vec()),
            ]
        );
    }

    #[test]
    fn rejects_symlinks_traversal_untrusted_dirs_and_oversized_files() {
        let home = tempfile::tempdir().expect("home");
        let untrusted = tempfile::tempdir().expect("untrusted");
        let secret = untrusted.path().join("secret.png");
        write_file(&secret, b"SECRET");

        let conv = "conv-1";
        let conv_dir = home.path().join(".gemini/antigravity-cli/brain").join(conv);
        fs::create_dir_all(&conv_dir).expect("mkdir");
        symlink(&secret, conv_dir.join("link.png")).expect("symlink");
        symlink(untrusted.path(), conv_dir.join("linked_dir")).expect("dir symlink");
        write_file(&conv_dir.join(".hidden.png"), b"HIDDEN");
        write_file(&conv_dir.join("-flag.png"), b"FLAG");
        write_file(&conv_dir.join("big.png"), b"0123456789ABCDEF");

        // Fake vesper-agy-home outside allowed temp roots must be rejected.
        let fake_iso = untrusted
            .path()
            .join("vesper-agy-home-evil/.gemini/antigravity-cli/artifacts/c/evil.png");
        write_file(&fake_iso, b"EVIL");

        let traversal = format!(
            "{}/.gemini/antigravity-cli/brain/../../secret.png",
            home.path().display()
        );

        let got = collect_generated_images(
            home.path(),
            &[],
            conv,
            &[
                secret.to_string_lossy().into_owned(),
                conv_dir.join("link.png").to_string_lossy().into_owned(),
                conv_dir
                    .join("linked_dir/secret.png")
                    .to_string_lossy()
                    .into_owned(),
                conv_dir.join(".hidden.png").to_string_lossy().into_owned(),
                conv_dir.join("-flag.png").to_string_lossy().into_owned(),
                conv_dir.join("big.png").to_string_lossy().into_owned(),
                fake_iso.to_string_lossy().into_owned(),
                traversal,
            ],
            4,
            8,
        );
        assert!(got.is_empty(), "unexpectedly collected: {got:?}");
    }
}
