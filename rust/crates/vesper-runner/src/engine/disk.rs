//! Copy-on-write and sparse file copies for VM disk images.
//!
//! Ported from `server/internal/runner/disk_darwin.go` and `disk_other.go`.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

/// Physical (`st_blocks * 512`) and apparent (`st_size`) disk usage of a path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiskUsage {
    pub allocated_bytes: u64,
    pub apparent_bytes: u64,
    pub file_count: u64,
}

/// Measures actual allocated blocks (`st_blocks * 512`) and apparent size
/// (`st_size`) for `path`, recursively without following symlinks and
/// deduplicating hardlinks by `(dev, ino)`.
///
/// Entries that vanish concurrently during traversal are skipped.
pub fn disk_usage(path: &Path) -> io::Result<DiskUsage> {
    let mut usage = DiskUsage::default();
    let mut seen_inodes = HashSet::new();
    walk_disk_usage(path, &mut usage, &mut seen_inodes)?;
    Ok(usage)
}

/// Returns actual physical bytes allocated on disk (`st_blocks * 512`) under
/// `path`, accurately distinguishing sparse files and deduplicating hardlinks.
pub fn allocated_bytes(path: &Path) -> io::Result<u64> {
    Ok(disk_usage(path)?.allocated_bytes)
}

/// Returns apparent bytes (`st_size`) under `path`, deduplicating hardlinks.
pub fn apparent_bytes(path: &Path) -> io::Result<u64> {
    Ok(disk_usage(path)?.apparent_bytes)
}

fn walk_disk_usage(
    path: &Path,
    usage: &mut DiskUsage,
    seen_inodes: &mut HashSet<(u64, u64)>,
) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let ft = meta.file_type();
    if ft.is_dir() {
        let entries = match fs::read_dir(path) {
            Ok(rd) => rd,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => continue,
            };
            let _ = walk_disk_usage(&entry.path(), usage, seen_inodes);
        }
        return Ok(());
    }
    if ft.is_file() || ft.is_symlink() {
        let key = (meta.dev(), meta.ino());
        if seen_inodes.insert(key) {
            usage.allocated_bytes = usage
                .allocated_bytes
                .saturating_add(meta.blocks().saturating_mul(512));
            usage.apparent_bytes = usage.apparent_bytes.saturating_add(meta.len());
            usage.file_count = usage.file_count.saturating_add(1);
        }
    }
    Ok(())
}

/// Copies `src` to `dst` using APFS copy-on-write `clonefile(2)` when on the
/// same filesystem, falling back to a sparse file copy across filesystems.
#[cfg(target_os = "macos")]
pub fn clone_file(src: &Path, dst: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let _ = fs::remove_file(dst);
    let c = |p: &Path| {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))
    };
    let (s, d) = (c(src)?, c(dst)?);
    // SAFETY: both pointers are valid NUL-terminated strings for the call.
    if unsafe { libc::clonefile(s.as_ptr(), d.as_ptr(), 0) } == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EXDEV | libc::ENOTSUP | libc::EINVAL) => sparse_copy_file(src, dst),
        _ => Err(err),
    }
}

/// Copies `src` to `dst` with a sparse file copy (no copy-on-write clone off macOS).
#[cfg(not(target_os = "macos"))]
pub fn clone_file(src: &Path, dst: &Path) -> io::Result<()> {
    sparse_copy_file(src, dst)
}

/// Copies `src` to `dst`, leaving holes where `src` has all-zero blocks.
pub fn sparse_copy_file(src: &Path, dst: &Path) -> io::Result<()> {
    let mut sf = File::open(src)?;
    let size = sf.metadata()?.len();
    let df = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(true)
        .mode(0o644)
        .open(dst)?;
    let result = copy_blocks(&mut sf, &df, size);
    if result.is_err() {
        drop(df);
        let _ = fs::remove_file(dst);
    }
    result
}

fn copy_blocks(sf: &mut File, df: &File, size: u64) -> io::Result<()> {
    df.set_len(size)?;
    let mut buf = vec![0u8; 64 << 10];
    let mut offset: u64 = 0;
    loop {
        let n = match sf.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if !is_all_zero(&buf[..n]) {
            df.write_all_at(&buf[..n], offset)?;
        }
        offset += n as u64;
    }
    Ok(())
}

pub fn is_all_zero(b: &[u8]) -> bool {
    b.iter().all(|v| *v == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn sparse_copy_keeps_content_and_holes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (src, dst) = (tmp.path().join("src"), tmp.path().join("dst"));
        let mut data = vec![0u8; 1 << 20];
        data[10] = 7;
        data[(1 << 20) - 1] = 9;
        fs::write(&src, &data).expect("write");
        clone_file(&src, &dst).expect("clone");
        assert_eq!(fs::read(&dst).expect("read"), data);
        assert!(fs::metadata(&dst).expect("meta").blocks() * 512 < 1 << 20);
        // An existing destination is replaced, shorter content included.
        fs::write(&src, b"abc").expect("write");
        clone_file(&src, &dst).expect("clone");
        assert_eq!(fs::read(&dst).expect("read"), b"abc");
        assert!(clone_file(&tmp.path().join("missing"), &dst).is_err());
    }

    #[test]
    fn allocated_bytes_distinguishes_sparse_vs_dense_and_deduplicates_hardlinks() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sparse_path = tmp.path().join("sparse.img");
        let dense_path = tmp.path().join("dense.img");

        // 8 MiB sparse file with only a single non-zero byte at the end.
        let sf = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&sparse_path)
            .expect("open sparse");
        sf.set_len(8 << 20).expect("set_len");
        sf.write_all_at(b"x", (8 << 20) - 1).expect("write tail");
        drop(sf);

        // 1 MiB dense file.
        fs::write(&dense_path, vec![0xAB; 1 << 20]).expect("write dense");

        let sparse_alloc = allocated_bytes(&sparse_path).expect("sparse alloc");
        let sparse_app = apparent_bytes(&sparse_path).expect("sparse apparent");
        assert_eq!(sparse_app, 8 << 20);
        assert!(
            sparse_alloc < 1 << 20,
            "sparse file should allocate far less than its 8 MiB apparent size, got {sparse_alloc}"
        );

        let dense_alloc = allocated_bytes(&dense_path).expect("dense alloc");
        let dense_app = apparent_bytes(&dense_path).expect("dense apparent");
        assert_eq!(dense_app, 1 << 20);
        assert!(
            dense_alloc >= 1 << 20,
            "dense file should allocate at least 1 MiB, got {dense_alloc}"
        );

        // Hardlink to dense file should not double-count allocated or apparent bytes.
        let link_path = tmp.path().join("dense-hardlink.img");
        fs::hard_link(&dense_path, &link_path).expect("hardlink");
        let dir_usage = disk_usage(tmp.path()).expect("dir usage");
        assert_eq!(dir_usage.file_count, 2);
        assert_eq!(dir_usage.apparent_bytes, (8 << 20) + (1 << 20));
        assert_eq!(dir_usage.allocated_bytes, sparse_alloc + dense_alloc);

        // Non-existent path returns zero usage cleanly.
        let missing = disk_usage(&tmp.path().join("does-not-exist")).expect("missing");
        assert_eq!(missing, DiskUsage::default());
    }
}
