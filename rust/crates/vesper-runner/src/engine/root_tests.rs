use super::*;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

fn is_escape(e: &io::Error) -> bool {
    e.to_string().contains(ESCAPES)
}

/// Go's `makefs`: lays out `entries` under `<tmp>/ROOT` and returns both.
///
/// - "d/": directory d
/// - "f": file f with contents f
/// - "a => b": link a with target b ($ABS is ROOT's absolute path)
fn makefs(entries: &[&str]) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("ROOT");
    fs::create_dir(&root).expect("mkdir ROOT");
    let abs = root.to_str().expect("utf-8 temp path");
    for ent in entries {
        let ent = ent.replace("$ABS", abs);
        if let Some((base, link)) = ent.split_once(" => ") {
            let p = root.join(base);
            fs::create_dir_all(p.parent().expect("parent")).expect("mkdir parent");
            symlink(link, &p).expect("symlink");
        } else if ent.ends_with('/') {
            fs::create_dir_all(root.join(&ent)).expect("mkdir");
        } else {
            let p = root.join(&ent);
            fs::create_dir_all(p.parent().expect("parent")).expect("mkdir parent");
            fs::write(&p, &ent).expect("write");
        }
    }
    (tmp, root)
}

/// One case of Go's `rootTestCases` (its Unix expectations).
struct Case {
    name: &'static str,
    fs: &'static [&'static str],
    open: &'static str,
    /// The file the operation should reach once every link is resolved, or
    /// (for escapes) must not touch.
    target: Option<&'static str>,
    /// The file reached when the final link is not followed (`lstat`,
    /// `remove`); `None` when the last component isn't a link.
    ltarget: Option<&'static str>,
    want_error: bool,
}

const CASES: &[Case] = &[
    Case {
        name: "plain path",
        fs: &[],
        open: "target",
        target: Some("target"),
        ltarget: None,
        want_error: false,
    },
    Case {
        name: "path in directory",
        fs: &["a/b/c/"],
        open: "a/b/c/target",
        target: Some("a/b/c/target"),
        ltarget: None,
        want_error: false,
    },
    Case {
        name: "symlink",
        fs: &["link => target"],
        open: "link",
        target: Some("target"),
        ltarget: Some("link"),
        want_error: false,
    },
    Case {
        name: "symlink dotdot slash",
        fs: &["link => ../"],
        open: "link",
        target: None,
        ltarget: Some("link"),
        want_error: true,
    },
    Case {
        name: "symlink ending in slash",
        fs: &["dir/", "link => dir/"],
        open: "link/target",
        target: Some("dir/target"),
        ltarget: None,
        want_error: false,
    },
    Case {
        name: "slash after symlink to file",
        fs: &["link => ../ROOT/target"],
        open: "link/",
        target: Some("target"),
        ltarget: None,
        want_error: true,
    },
    Case {
        name: "slash after symlink to dir",
        fs: &["link => ../ROOT/target", "target/"],
        open: "link/",
        target: None,
        ltarget: None,
        want_error: true,
    },
    Case {
        name: "symlink dotdot dotdot slash",
        fs: &["dir/link => ../../"],
        open: "dir/link",
        target: None,
        ltarget: Some("dir/link"),
        want_error: true,
    },
    Case {
        name: "symlink chain",
        fs: &[
            "link => a/b/c/target",
            "a/b => e",
            "a/e => ../f",
            "f => g/h/i",
            "g/h/i => ..",
            "g/c/",
        ],
        open: "link",
        target: Some("g/c/target"),
        ltarget: Some("link"),
        want_error: false,
    },
    Case {
        name: "path with dot",
        fs: &["a/b/"],
        open: "./a/./b/./target",
        target: Some("a/b/target"),
        ltarget: None,
        want_error: false,
    },
    Case {
        name: "path with dotdot",
        fs: &["a/b/"],
        open: "a/../a/b/../../a/b/../b/target",
        target: Some("a/b/target"),
        ltarget: None,
        want_error: false,
    },
    Case {
        name: "path with dotdot slash",
        fs: &[],
        open: "../",
        target: None,
        ltarget: None,
        want_error: true,
    },
    Case {
        name: "path with dotdot dotdot slash",
        fs: &["a/"],
        open: "a/../../",
        target: None,
        ltarget: None,
        want_error: true,
    },
    Case {
        name: "dotdot no symlink",
        fs: &["a/"],
        open: "a/../target",
        target: Some("target"),
        ltarget: None,
        want_error: false,
    },
    Case {
        name: "dotdot after symlink",
        fs: &["a => b/c", "b/c/"],
        open: "a/../target",
        target: Some("b/target"),
        ltarget: None,
        want_error: false,
    },
    Case {
        name: "dotdot before symlink",
        fs: &["a => b/c", "b/c/"],
        open: "b/../a/target",
        target: Some("b/c/target"),
        ltarget: None,
        want_error: false,
    },
    Case {
        name: "symlink ends in dot",
        fs: &["a => b/.", "b/"],
        open: "a/target",
        target: Some("b/target"),
        ltarget: None,
        want_error: false,
    },
    Case {
        name: "directory does not exist",
        fs: &[],
        open: "a/file",
        target: None,
        ltarget: None,
        want_error: true,
    },
    Case {
        name: "empty path",
        fs: &[],
        open: "",
        target: None,
        ltarget: None,
        want_error: true,
    },
    Case {
        name: "symlink cycle",
        fs: &["a => a"],
        open: "a",
        target: None,
        ltarget: Some("a"),
        want_error: true,
    },
    Case {
        name: "path escapes",
        fs: &[],
        open: "../ROOT/target",
        target: Some("target"),
        ltarget: None,
        want_error: true,
    },
    Case {
        name: "long path escapes",
        fs: &["a/"],
        open: "a/../../ROOT/target",
        target: Some("target"),
        ltarget: None,
        want_error: true,
    },
    Case {
        name: "absolute symlink",
        fs: &["link => $ABS/target"],
        open: "link",
        target: Some("target"),
        ltarget: Some("link"),
        want_error: true,
    },
    Case {
        name: "relative symlink",
        fs: &["link => ../ROOT/target"],
        open: "link",
        target: Some("target"),
        ltarget: Some("link"),
        want_error: true,
    },
    Case {
        name: "symlink chain escapes",
        fs: &[
            "link => a/b/c/target",
            "a/b => e",
            "a/e => ../../ROOT",
            "c/",
        ],
        open: "link",
        target: Some("c/target"),
        ltarget: Some("link"),
        want_error: true,
    },
];

/// Runs `check` on every case with a fresh layout, collecting failures so
/// one run reports them all. `check` gets the case, the root's path, the
/// absolute target and the open [`Root`].
fn run_cases(
    op: &str,
    skip: &[&str],
    check: impl Fn(&Case, &Path, Option<PathBuf>, &Root) -> Result<(), String>,
) {
    let mut failures = Vec::new();
    for case in CASES.iter().filter(|c| !skip.contains(&c.name)) {
        let (_tmp, root_path) = makefs(case.fs);
        let root = Root::open(&root_path).expect("open root");
        let target = case.target.map(|t| root_path.join(t));
        if let Err(msg) = check(case, &root_path, target, &root) {
            failures.push(format!("{op} {:?} ({}): {msg}", case.open, case.name));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Go's `errEndsTest`: `Some` when the case ends here (an expected error, or
/// a mismatch), `None` when the check should go on.
fn ends<T>(res: &io::Result<T>, want_error: bool) -> Option<Result<(), String>> {
    match (res, want_error) {
        (Err(_), true) => Some(Ok(())),
        (Ok(_), true) => Some(Err("succeeded; want error".into())),
        (Err(e), false) => Some(Err(format!("{e}; want success"))),
        (Ok(_), false) => None,
    }
}

#[test]
fn go_cases_open_file() {
    run_cases("open_file", &[], |case, _, target, root| {
        if let Some(t) = &target {
            fs::write(t, "target").map_err(|e| e.to_string())?;
        }
        let res = root.open_file(Path::new(case.open));
        if let Some(r) = ends(&res, case.want_error) {
            return r;
        }
        let mut got = String::new();
        io::Read::read_to_string(&mut res.map_err(|e| e.to_string())?, &mut got)
            .map_err(|e| e.to_string())?;
        if got != "target" {
            return Err(format!("read {got:?}, want \"target\""));
        }
        Ok(())
    });
}

#[test]
fn go_cases_read_dir() {
    run_cases("read_dir", &[], |case, _, target, root| {
        if let Some(t) = &target {
            fs::create_dir(t).map_err(|e| e.to_string())?;
            fs::write(t.join("found"), "").map_err(|e| e.to_string())?;
        }
        let res = root.read_dir(Path::new(case.open));
        if let Some(r) = ends(&res, case.want_error) {
            return r;
        }
        let names: Vec<String> = res
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|e| e.name)
            .collect();
        if names != ["found"] {
            return Err(format!("listed {names:?}, want [\"found\"]"));
        }
        Ok(())
    });
}

#[test]
fn go_cases_create_truncate() {
    run_cases("create_truncate", &[], |case, _, target, root| {
        let res = root.create_truncate(Path::new(case.open), 0o666);
        if case.want_error
            && let Some(t) = &target
            && fs::symlink_metadata(t).is_ok()
        {
            return Err(format!("created {} despite failing", t.display()));
        }
        if let Some(r) = ends(&res, case.want_error) {
            return r;
        }
        res.map_err(|e| e.to_string())?
            .write_all(b"target")
            .map_err(|e| e.to_string())?;
        let t = target.ok_or("no target")?;
        match fs::read(&t) {
            Ok(got) if got == b"target" => Ok(()),
            other => Err(format!("reading {}: {other:?}", t.display())),
        }
    });
}

#[test]
fn go_cases_write_file() {
    run_cases("write_file", &[], |case, _, target, root| {
        let res = root.write_file(Path::new(case.open), b"target", 0o600);
        if let Some(r) = ends(&res, case.want_error) {
            return r;
        }
        let t = target.ok_or("no target")?;
        match fs::read(&t) {
            Ok(got) if got == b"target" => Ok(()),
            other => Err(format!("reading {}: {other:?}", t.display())),
        }
    });
}

fn check_made_dir(target: Option<PathBuf>) -> Result<(), String> {
    let t = target.ok_or("no target")?;
    match fs::symlink_metadata(&t) {
        Ok(md) if md.is_dir() && md.permissions().mode() & 0o777 != 0 => Ok(()),
        other => Err(format!("{} after mkdir: {other:?}", t.display())),
    }
}

#[test]
fn go_cases_mkdir() {
    run_cases("mkdir", &[], |case, _, target, root| {
        // mkdir on an existing link fails (but doesn't escape).
        let want_error = case.want_error || case.ltarget.is_some();
        let res = root.mkdir(Path::new(case.open), 0o777);
        if let Some(r) = ends(&res, want_error) {
            return r;
        }
        check_made_dir(target)
    });
}

#[test]
fn go_cases_mkdir_all() {
    // Go skips this one too: mkdir_all creates the missing directory.
    run_cases(
        "mkdir_all",
        &["directory does not exist"],
        |case, _, target, root| {
            let want_error = case.want_error || case.ltarget.is_some();
            let res = root.mkdir_all(Path::new(case.open), 0o777);
            if let Some(r) = ends(&res, want_error) {
                return r;
            }
            check_made_dir(target)
        },
    );
}

#[test]
fn go_cases_remove_file_and_directory() {
    for make_dir in [false, true] {
        run_cases("remove", &[], |case, root_path, target, root| {
            // remove doesn't follow a final link, so it removes the link.
            let (want_error, target) = match case.ltarget {
                Some(l) => (false, Some(root_path.join(l))),
                None => {
                    if let Some(t) = &target {
                        let made = if make_dir {
                            fs::create_dir(t)
                        } else {
                            fs::write(t, "")
                        };
                        made.map_err(|e| e.to_string())?;
                    }
                    (case.want_error, target)
                }
            };
            let res = root.remove(Path::new(case.open));
            if let Some(r) = ends(&res, want_error) {
                return r;
            }
            let t = target.ok_or("no target")?;
            match fs::symlink_metadata(&t) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                other => Err(format!("{} after remove: {other:?}", t.display())),
            }
        });
    }
}

#[test]
fn go_cases_stat() {
    run_cases("stat", &[], |case, _, target, root| {
        if let Some(t) = &target {
            fs::write(t, "content").map_err(|e| e.to_string())?;
        }
        let res = root.stat(Path::new(case.open));
        if let Some(r) = ends(&res, case.want_error) {
            return r;
        }
        let md = res.map_err(|e| e.to_string())?;
        if md.size() != 7 || !md.is_file() {
            return Err(format!("got {md:?}, want a 7-byte file"));
        }
        Ok(())
    });
}

#[test]
fn go_cases_lstat() {
    run_cases("lstat", &[], |case, _, target, root| {
        // lstat reports the final link itself.
        let want_error = case.want_error && case.ltarget.is_none();
        if case.ltarget.is_none()
            && let Some(t) = &target
        {
            fs::write(t, "content").map_err(|e| e.to_string())?;
        }
        let res = root.lstat(Path::new(case.open));
        if let Some(r) = ends(&res, want_error) {
            return r;
        }
        let md = res.map_err(|e| e.to_string())?;
        let ok = if case.ltarget.is_some() {
            md.is_symlink()
        } else {
            md.is_file() && md.size() == 7
        };
        if !ok {
            return Err(format!("got {md:?}"));
        }
        Ok(())
    });
}

#[test]
fn refuses_links_out_of_the_root() {
    let outside = tempfile::tempdir().expect("tempdir");
    fs::write(outside.path().join("x"), "x").expect("write");
    let dir = tempfile::tempdir().expect("tempdir");
    symlink(outside.path(), dir.path().join("out")).expect("link");
    symlink("real", dir.path().join("in")).expect("link");
    fs::create_dir(dir.path().join("real")).expect("mkdir");
    let root = Root::open(dir.path()).expect("open");
    assert!(root.open_file(Path::new("out/x")).is_err());
    assert!(root.lstat(Path::new("out")).is_ok());
    assert!(root.read_dir(Path::new("in")).is_ok());
    assert!(root.lstat(Path::new("../x")).is_err());
}

/// Every operation refuses to pass through, or (where it follows a final
/// link) to land on, a link that leads out of the root, and the outside
/// directory is left exactly as it was.
#[test]
fn every_operation_refuses_links_out_of_the_root() {
    let base = tempfile::tempdir().expect("tempdir");
    let outside = base.path().join("outside");
    fs::create_dir(&outside).expect("mkdir");
    fs::write(outside.join("x"), "x").expect("write");
    let rootp = base.path().join("ROOT");
    fs::create_dir(&rootp).expect("mkdir");
    symlink(&outside, rootp.join("dabs")).expect("link");
    symlink("../outside", rootp.join("drel")).expect("link");
    symlink(outside.join("x"), rootp.join("fabs")).expect("link");
    symlink("../outside/x", rootp.join("frel")).expect("link");
    symlink(outside.join("missing"), rootp.join("dangling")).expect("link");
    let root = Root::open(&rootp).expect("open");

    let mut failures = Vec::new();
    let mut want_escape = |what: String, res: io::Result<()>| match res {
        Err(e) if is_escape(&e) => {}
        other => failures.push(format!("{what}: {other:?}, want an escape")),
    };
    let p = |s: String| PathBuf::from(s);
    for l in ["dabs", "drel"] {
        want_escape(
            format!("open_file {l}/x"),
            root.open_file(&p(format!("{l}/x"))).map(drop),
        );
        want_escape(
            format!("read_dir {l}"),
            root.read_dir(&p(l.into())).map(drop),
        );
        want_escape(format!("stat {l}"), root.stat(&p(l.into())).map(drop));
        want_escape(
            format!("stat {l}/x"),
            root.stat(&p(format!("{l}/x"))).map(drop),
        );
        want_escape(
            format!("lstat {l}/x"),
            root.lstat(&p(format!("{l}/x"))).map(drop),
        );
        want_escape(
            format!("create_truncate {l}/new"),
            root.create_truncate(&p(format!("{l}/new")), 0o644)
                .map(drop),
        );
        want_escape(
            format!("write_file {l}/x"),
            root.write_file(&p(format!("{l}/x")), b"pwned", 0o644),
        );
        want_escape(
            format!("mkdir {l}/d"),
            root.mkdir(&p(format!("{l}/d")), 0o755),
        );
        want_escape(
            format!("mkdir_all {l}/a/b"),
            root.mkdir_all(&p(format!("{l}/a/b")), 0o755),
        );
        want_escape(format!("remove {l}/x"), root.remove(&p(format!("{l}/x"))));
        // mkdir_all on the link itself: it exists, but only as a way out.
        want_escape(
            format!("mkdir_all {l}"),
            root.mkdir_all(&p(l.into()), 0o755),
        );
    }
    for l in ["fabs", "frel", "dangling"] {
        want_escape(
            format!("open_file {l}"),
            root.open_file(&p(l.into())).map(drop),
        );
        want_escape(format!("stat {l}"), root.stat(&p(l.into())).map(drop));
        want_escape(
            format!("create_truncate {l}"),
            root.create_truncate(&p(l.into()), 0o644).map(drop),
        );
        want_escape(
            format!("write_file {l}"),
            root.write_file(&p(l.into()), b"pwned", 0o644),
        );
        want_escape(
            format!("read_dir {l}"),
            root.read_dir(&p(l.into())).map(drop),
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    // Operations that don't follow a final link act on the link itself.
    assert!(root.lstat(Path::new("fabs")).expect("lstat").is_symlink());
    let err = root
        .mkdir(Path::new("fabs"), 0o755)
        .expect_err("mkdir link");
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");
    root.remove(Path::new("fabs")).expect("remove link");
    root.remove(Path::new("dabs")).expect("remove link");

    let mut names: Vec<_> = fs::read_dir(&outside)
        .expect("read outside")
        .map(|e| e.expect("entry").file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["x"]);
    assert_eq!(fs::read(outside.join("x")).expect("read x"), b"x");
}

#[test]
fn links_inside_the_root_resolve() {
    let (_tmp, rootp) = makefs(&[
        "real/f",
        "in => real",
        "via => sub/../real",
        "sub/",
        "fl => real/f",
        "up => sub/../real/f",
        "dangling => real/new",
    ]);
    let root = Root::open(&rootp).expect("open");
    let mut names: Vec<_> = root
        .read_dir(Path::new("in"))
        .expect("read_dir via link")
        .into_iter()
        .map(|e| e.name)
        .collect();
    names.sort();
    assert_eq!(names, ["f"]);
    assert!(root.read_dir(Path::new("via")).is_ok());

    let mut got = String::new();
    io::Read::read_to_string(
        &mut root.open_file(Path::new("up")).expect("open"),
        &mut got,
    )
    .expect("read");
    assert_eq!(got, "real/f");
    assert!(root.stat(Path::new("fl")).expect("stat").is_file());
    assert!(root.lstat(Path::new("fl")).expect("lstat").is_symlink());
    assert!(root.stat(Path::new("in")).expect("stat").is_dir());

    root.write_file(Path::new("in/w"), b"w", 0o600)
        .expect("write via link");
    assert_eq!(fs::read(rootp.join("real/w")).expect("read"), b"w");
    // A dangling link inside the root: creating through it makes its target.
    root.write_file(Path::new("dangling"), b"n", 0o600)
        .expect("create via link");
    assert_eq!(fs::read(rootp.join("real/new")).expect("read"), b"n");

    root.mkdir_all(Path::new("in/x/y"), 0o755)
        .expect("mkdir_all via link");
    assert!(rootp.join("real/x/y").is_dir());
    root.mkdir_all(Path::new("in"), 0o755)
        .expect("mkdir_all on a dir link");
    let err = root
        .mkdir_all(Path::new("fl"), 0o755)
        .expect_err("link to a file");
    assert!(err.to_string().contains("ot a directory"), "{err}");

    root.remove(Path::new("in/f")).expect("remove via link");
    assert!(!rootp.join("real/f").exists());
    assert!(rootp.join("in").is_symlink(), "the link itself stays");
}

#[test]
fn dotdot_and_absolute_paths_cannot_escape() {
    let (_tmp, rootp) = makefs(&["a/b/", "f"]);
    let root = Root::open(&rootp).expect("open");
    for p in [
        "..",
        "../f",
        "a/../../f",
        "./../f",
        "a/b/../../../f",
        "/etc/passwd",
        "/",
    ] {
        let err = root.stat(Path::new(p)).expect_err(p);
        assert!(is_escape(&err), "{p}: {err}");
        let err = root.write_file(Path::new(p), b"x", 0o600).expect_err(p);
        assert!(is_escape(&err), "{p}: {err}");
    }
    assert!(root.stat(Path::new("a/..")).expect("a/..").is_dir());
    assert!(root.stat(Path::new("a/b/../../f")).expect("f").is_file());
    let err = root.stat(Path::new("")).expect_err("empty");
    assert!(err.to_string().contains("empty path"), "{err}");
}

#[test]
fn link_loops_stop_after_eight_links() {
    let mut layout = vec!["target".to_string()];
    for i in 1..=9 {
        let next = if i == 9 {
            "target".to_string()
        } else {
            format!("l{}", i + 1)
        };
        layout.push(format!("l{i} => {next}"));
    }
    layout.push("x => y".into());
    layout.push("y => x".into());
    let layout: Vec<&str> = layout.iter().map(String::as_str).collect();
    let (_tmp, rootp) = makefs(&layout);
    let root = Root::open(&rootp).expect("open");
    // l2 reaches target through 8 links; l1 needs 9.
    assert!(root.stat(Path::new("l2")).expect("8 links").is_file());
    let eloop = |p: &str| {
        let e = root.open_file(Path::new(p)).expect_err(p);
        assert!(
            e.to_string().contains(&errno(libc::ELOOP).to_string()),
            "{p}: {e}"
        );
    };
    eloop("l1");
    eloop("x");
}

#[test]
fn trailing_slashes_require_directories() {
    let (_tmp, rootp) = makefs(&["file", "dir/", "dl => dir"]);
    let root = Root::open(&rootp).expect("open");
    let err = root.open_file(Path::new("file/")).expect_err("file/");
    assert_eq!(err.kind(), io::ErrorKind::NotADirectory, "{err}");
    assert!(root.read_dir(Path::new("dir/")).is_ok());
    assert!(root.read_dir(Path::new("dl/")).is_ok());
    assert!(
        root.lstat(Path::new("dl/")).expect("dl/").is_dir(),
        "slash resolves the link"
    );
    root.mkdir(Path::new("new/"), 0o755).expect("mkdir new/");
    assert!(rootp.join("new").is_dir());
}

#[test]
fn read_dir_reports_lstat_types() {
    let (_tmp, rootp) = makefs(&["f", "d/", "l => d", ".hidden"]);
    let root = Root::open(&rootp).expect("open");
    let mut entries = root.read_dir(Path::new(".")).expect("read_dir");
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let got: Vec<_> = entries
        .iter()
        .map(|e| {
            let t = e.file_type;
            (e.name.as_str(), t.is_file(), t.is_dir(), t.is_symlink())
        })
        .collect();
    assert_eq!(
        got,
        [
            (".hidden", true, false, false),
            ("d", false, true, false),
            ("f", true, false, false),
            ("l", false, false, true),
        ]
    );
}

#[test]
fn errors_name_the_operation_and_keep_their_kind() {
    let (_tmp, rootp) = makefs(&["f"]);
    let root = Root::open(&rootp).expect("open");
    let err = root.open_file(Path::new("missing")).expect_err("missing");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(err.to_string().starts_with("openat missing: "), "{err}");
    let err = root.remove(Path::new("../f")).expect_err("escape");
    assert_eq!(err.to_string(), "removeat ../f: path escapes from parent");
    let err = root.mkdir(Path::new("d"), 0o1777).expect_err("sticky");
    assert!(err.to_string().contains("unsupported file mode"), "{err}");
    assert!(
        Root::open(&rootp.join("f")).is_err(),
        "a file is not a root"
    );
}

#[test]
fn root_follows_its_directory_across_renames() {
    let base = tempfile::tempdir().expect("tempdir");
    let before = base.path().join("before");
    let after = base.path().join("after");
    fs::create_dir(&before).expect("mkdir");
    let root = Root::open(&before).expect("open");
    fs::rename(&before, &after).expect("rename");
    root.write_file(Path::new("f"), b"f", 0o600).expect("write");
    assert_eq!(fs::read(after.join("f")).expect("read"), b"f");
}

/// The guest can swap a directory for a link to the outside at any moment.
/// A thread keeps flipping `d` between a real directory and a link out
/// while the main thread works under `d`; nothing outside may ever be
/// created, read, listed or removed.
#[test]
fn concurrent_link_swaps_never_reach_outside() {
    const ITERATIONS: usize = 2000;
    let outside = tempfile::tempdir().expect("tempdir");
    let outside_path = outside.path().to_path_buf();
    fs::write(outside_path.join("victim"), "outside").expect("write");
    fs::write(outside_path.join("outside-marker"), "").expect("write");
    let dir = tempfile::tempdir().expect("tempdir");
    let d = dir.path().join("d");
    fs::create_dir(&d).expect("mkdir");
    let root = Root::open(dir.path()).expect("open");

    let stop = Arc::new(AtomicBool::new(false));
    let swapper = {
        let stop = Arc::clone(&stop);
        let outside_path = outside_path.clone();
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                // std's remove_dir_all removes a link itself, never its target.
                let _ = fs::remove_dir_all(&d);
                let _ = symlink(&outside_path, &d);
                let _ = fs::remove_file(&d);
                let _ = fs::create_dir(&d);
                let _ = fs::write(d.join("victim"), "inside");
            }
        })
    };

    let mut breaches = Vec::new();
    for i in 0..ITERATIONS {
        let _ = root.write_file(Path::new("d/f"), b"x", 0o600);
        if fs::symlink_metadata(outside_path.join("f")).is_ok() {
            breaches.push(format!("{i}: write_file created outside/f"));
            let _ = fs::remove_file(outside_path.join("f"));
        }
        if let Ok(mut f) = root.open_file(Path::new("d/victim")) {
            let mut got = String::new();
            if io::Read::read_to_string(&mut f, &mut got).is_ok() && got == "outside" {
                breaches.push(format!("{i}: open_file read outside/victim"));
            }
        }
        if let Ok(entries) = root.read_dir(Path::new("d"))
            && entries.iter().any(|e| e.name == "outside-marker")
        {
            breaches.push(format!("{i}: read_dir listed the outside directory"));
        }
        let _ = root.remove(Path::new("d/victim"));
        if fs::symlink_metadata(outside_path.join("victim")).is_err() {
            breaches.push(format!("{i}: remove deleted outside/victim"));
            fs::write(outside_path.join("victim"), "outside").expect("restore");
        }
    }
    stop.store(true, Ordering::Relaxed);
    swapper.join().expect("swapper");

    assert!(
        breaches.is_empty(),
        "{} breaches, e.g. {:?}",
        breaches.len(),
        &breaches[..breaches.len().min(5)]
    );
    let mut names: Vec<_> = fs::read_dir(&outside_path)
        .expect("read outside")
        .map(|e| e.expect("entry").file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["outside-marker", "victim"]);
    assert_eq!(
        fs::read(outside_path.join("victim")).expect("read"),
        b"outside"
    );
}
