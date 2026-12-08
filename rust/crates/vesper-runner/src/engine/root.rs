//! A directory handle that never escapes its root, standing in for Go's
//! `os.Root` (used by `backend.go`, `outbox.go` and `microvm_hostfolders.go`).
//!
//! Every path is resolved component by component: a symbolic link is followed
//! only when its target stays inside the root, anything else fails with
//! "path escapes from parent" (the last component is left unfollowed for
//! `lstat`-style calls, as `os.Root.Lstat` does).

use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

fn escapes() -> io::Error {
    io::Error::other("path escapes from parent")
}

/// A directory whose contents are reached only through [`Root`]'s methods.
#[derive(Debug, Clone)]
pub struct Root {
    real: PathBuf,
}

/// One directory entry; the type comes from `lstat`, so a link is not a
/// regular file or directory.
#[derive(Debug, Clone)]
pub struct RootEntry {
    pub name: String,
    pub file_type: fs::FileType,
}

impl Root {
    /// Opens `dir` as a root. Fails when it is not a directory.
    pub fn open(dir: &Path) -> io::Result<Root> {
        let real = fs::canonicalize(dir)?;
        if !fs::metadata(&real)?.is_dir() {
            return Err(io::Error::other("not a directory"));
        }
        Ok(Root { real })
    }

    /// Resolves `rel` inside the root. With `follow_last` the final component
    /// is resolved through links too.
    fn resolve(&self, rel: &Path, follow_last: bool) -> io::Result<PathBuf> {
        let mut parts: Vec<std::ffi::OsString> = Vec::new();
        for c in rel.components() {
            match c {
                Component::CurDir => {}
                Component::Normal(p) => parts.push(p.to_os_string()),
                Component::ParentDir => {
                    if parts.pop().is_none() {
                        return Err(escapes());
                    }
                }
                Component::RootDir | Component::Prefix(_) => return Err(escapes()),
            }
        }
        let mut cur = self.real.clone();
        let last = parts.len();
        for (i, part) in parts.iter().enumerate() {
            cur.push(part);
            if i + 1 == last && !follow_last {
                break;
            }
            match fs::symlink_metadata(&cur) {
                Ok(md) if md.file_type().is_symlink() => {
                    let target = fs::canonicalize(&cur)?;
                    if !target.starts_with(&self.real) {
                        return Err(escapes());
                    }
                    cur = target;
                }
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    // Nothing further exists to follow; the operation reports it.
                    for rest in &parts[i + 1..] {
                        cur.push(rest);
                    }
                    return Ok(cur);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(cur)
    }

    /// `lstat`: metadata of `rel` without following a final link.
    pub fn lstat(&self, rel: &Path) -> io::Result<Metadata> {
        fs::symlink_metadata(self.resolve(rel, false)?)
    }

    /// Opens `rel` for reading, following links that stay inside the root.
    pub fn open_file(&self, rel: &Path) -> io::Result<File> {
        File::open(self.resolve(rel, true)?)
    }

    /// Lists a directory (following links inside the root to reach it).
    pub fn read_dir(&self, rel: &Path) -> io::Result<Vec<RootEntry>> {
        let mut out = Vec::new();
        for e in fs::read_dir(self.resolve(rel, true)?)? {
            let e = e?;
            out.push(RootEntry {
                name: e.file_name().to_string_lossy().into_owned(),
                file_type: e.file_type()?,
            });
        }
        Ok(out)
    }

    /// Removes a file, link or empty directory (never following a link).
    pub fn remove(&self, rel: &Path) -> io::Result<()> {
        let p = self.resolve(rel, false)?;
        if fs::symlink_metadata(&p)?.is_dir() {
            fs::remove_dir(p)
        } else {
            fs::remove_file(p)
        }
    }

    /// Creates one directory with `mode`.
    pub fn mkdir(&self, rel: &Path, mode: u32) -> io::Result<()> {
        fs::DirBuilder::new()
            .mode(mode)
            .create(self.resolve(rel, false)?)
    }

    /// Creates a directory and its parents with `mode`.
    pub fn mkdir_all(&self, rel: &Path, mode: u32) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(mode)
            .create(self.resolve(rel, true)?)
    }

    /// Writes `data` to `rel`, creating it with `mode` and truncating it.
    pub fn write_file(&self, rel: &Path, data: &[u8], mode: u32) -> io::Result<()> {
        use std::io::Write;
        let mut f = self.create_truncate(rel, mode)?;
        f.write_all(data)
    }

    /// Opens `rel` write-only, creating (with `mode`) and truncating it.
    pub fn create_truncate(&self, rel: &Path, mode: u32) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(self.resolve(rel, true)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_links_out_of_the_root() {
        let outside = tempfile::tempdir().expect("tempdir");
        fs::write(outside.path().join("x"), "x").expect("write");
        let dir = tempfile::tempdir().expect("tempdir");
        std::os::unix::fs::symlink(outside.path(), dir.path().join("out")).expect("link");
        std::os::unix::fs::symlink("real", dir.path().join("in")).expect("link");
        fs::create_dir(dir.path().join("real")).expect("mkdir");
        let root = Root::open(dir.path()).expect("open");
        assert!(root.open_file(Path::new("out/x")).is_err());
        assert!(root.lstat(Path::new("out")).is_ok());
        assert!(root.read_dir(Path::new("in")).is_ok());
        assert!(root.lstat(Path::new("../x")).is_err());
    }
}
