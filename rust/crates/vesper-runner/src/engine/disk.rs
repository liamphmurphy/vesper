//! Copy-on-write and sparse file copies for VM disk images.
//!
//! Ported from `server/internal/runner/disk_darwin.go` and `disk_other.go`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;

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
}
