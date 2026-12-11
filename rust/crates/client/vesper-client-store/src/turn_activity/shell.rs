//! Shell command unwrapper and activity classifier, ported from `ShellCommandActivity.swift`.
//!
//! A command is split into the simple commands it chains (`&&`, `||`, `;`, `|`, newlines), looking
//! through a harness's shell wrapper (`bash -lc '...'`), environment assignments, and prefixes such
//! as `sudo`, `timeout 120`, or `uv run`. The most telling command of a chain names the step.

use super::TaStatusInfo;

const MAX_DEPTH: usize = 4;

/// Classifies a shell command into an activity scene kind and human-readable phrase.
pub fn status_of(command: &str) -> TaStatusInfo {
    if command.contains(".vesper-run/outbox") || command.contains(".lazyagents/outbox") {
        return TaStatusInfo {
            kind: "image".to_string(),
            phrase: "saving the image".to_string(),
        };
    }
    reading_of_script(command, 0)
        .map(|r| r.status)
        .unwrap_or_else(|| terminal().status)
}

/// Unwraps the command a harness wrapped in a shell: `bash -lc 'make test'` -> `make test`.
pub fn unwrapped(command: &str) -> String {
    let mut current = command.to_string();
    for _ in 0..MAX_DEPTH {
        let commands = simple_commands(&current);
        if commands.len() != 1 {
            break;
        }
        let Some(script) = shell_script(&commands[0].words) else {
            break;
        };
        current = script;
    }
    current
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Weight {
    Incidental,
    Reading,
    Program,
    Searching,
    Editing,
    Network,
    Database,
    History,
    Install,
    Machine,
    Lint,
    Build,
    Tests,
    Commit,
    PullRequest,
    Push,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Reading {
    status: TaStatusInfo,
    weight: Weight,
}

impl Reading {
    fn new(kind: &str, phrase: impl Into<String>, weight: Weight) -> Self {
        Self {
            status: TaStatusInfo {
                kind: kind.to_string(),
                phrase: phrase.into(),
            },
            weight,
        }
    }
}

fn terminal() -> Reading {
    Reading::new("terminal", "working in the terminal", Weight::Program)
}
fn incidental() -> Reading {
    Reading::new("terminal", "working in the terminal", Weight::Incidental)
}
fn tests() -> Reading {
    Reading::new("tests", "running tests", Weight::Tests)
}
fn checks() -> Reading {
    Reading::new("tests", "running checks", Weight::Tests)
}
fn lint() -> Reading {
    Reading::new("tests", "linting the code", Weight::Lint)
}
fn typecheck() -> Reading {
    Reading::new("tests", "type-checking the code", Weight::Lint)
}
fn format_code() -> Reading {
    Reading::new("writing-code", "formatting the code", Weight::Lint)
}
fn build() -> Reading {
    Reading::new("build", "checking the build", Weight::Build)
}
fn generate() -> Reading {
    Reading::new("writing-code", "generating code", Weight::Build)
}
fn install() -> Reading {
    Reading::new("install", "installing dependencies", Weight::Install)
}
fn migrate() -> Reading {
    Reading::new("database", "migrating the database", Weight::Database)
}
fn query() -> Reading {
    Reading::new("database", "querying the database", Weight::Database)
}
fn app() -> Reading {
    Reading::new("terminal", "starting the app", Weight::Program)
}
fn run_program() -> Reading {
    Reading::new("terminal", "running the program", Weight::Program)
}
fn script_reading() -> Reading {
    Reading::new("terminal", "running a script", Weight::Program)
}
fn read_files() -> Reading {
    Reading::new("reading-code", "reading files", Weight::Reading)
}
fn search() -> Reading {
    Reading::new("searching-code", "searching the code", Weight::Searching)
}
fn edit() -> Reading {
    Reading::new("writing-code", "editing files", Weight::Editing)
}
fn request() -> Reading {
    Reading::new("http", "making a web request", Weight::Network)
}
fn history() -> Reading {
    Reading::new(
        "repo-history",
        "looking over the repository",
        Weight::History,
    )
}
fn github() -> Reading {
    Reading::new("github", "working on GitHub", Weight::History)
}
fn pull_request() -> Reading {
    Reading::new(
        "pull-request",
        "preparing a pull request",
        Weight::PullRequest,
    )
}
fn commit() -> Reading {
    Reading::new("commit", "committing changes", Weight::Commit)
}
fn push() -> Reading {
    Reading::new("push", "pushing its branch", Weight::Push)
}
fn machine(phrase: impl Into<String>) -> Reading {
    Reading::new("machine", phrase, Weight::Machine)
}

// MARK: - Chains

fn reading_of_script(script: &str, depth: usize) -> Option<Reading> {
    if depth >= MAX_DEPTH {
        return None;
    }
    let mut best: Option<Reading> = None;
    for command in simple_commands(script) {
        let Some(found) = reading_of_command(&command, depth) else {
            continue;
        };
        if best.as_ref().is_none_or(|b| found.weight > b.weight) {
            best = Some(found);
        }
    }
    best
}

fn reading_of_command(command: &SimpleCommand, depth: usize) -> Option<Reading> {
    let mut words = command.words.as_slice();
    while let Some(first) = words.first() {
        if is_assignment(first) || LEADING_KEYWORDS.contains(&first.as_str()) {
            words = &words[1..];
        } else {
            break;
        }
    }
    let first = words.first()?;
    let name = program_name(first);
    if command.piped && FILTERS.contains(&name.as_str()) {
        return Some(incidental());
    }
    let found = classify(&name, &words[1..], depth).unwrap_or_else(|| fallback(&name));
    if command.writes_file && found.weight <= Weight::Reading {
        return Some(edit());
    }
    Some(found)
}

fn reading_of_words(words: &[String], depth: usize) -> Reading {
    if depth + 1 >= MAX_DEPTH || words.is_empty() {
        return incidental();
    }
    let cmd = SimpleCommand {
        words: words.to_vec(),
        piped: false,
        writes_file: false,
    };
    reading_of_command(&cmd, depth + 1).unwrap_or_else(incidental)
}

fn fallback(name: &str) -> Reading {
    task_reading(name).unwrap_or_else(terminal)
}

fn inside(command: &[String], place: &str, idle: &str, depth: usize) -> Reading {
    if command.is_empty() {
        return machine(idle);
    }
    let inner = if command.len() == 1 {
        reading_of_script(&command[0], depth + 1)
    } else {
        let cmd = SimpleCommand {
            words: command.to_vec(),
            piped: false,
            writes_file: false,
        };
        reading_of_command(&cmd, depth + 1)
    };
    let Some(inner) = inner else {
        return machine(format!("working {place}"));
    };
    if inner.weight <= Weight::Incidental || inner.status == terminal().status {
        return machine(format!("working {place}"));
    }
    Reading::new(
        "machine",
        format!("{} {place}", inner.status.phrase),
        inner.weight.max(Weight::Machine),
    )
}

// MARK: - Programs

fn classify(name: &str, args: &[String], depth: usize) -> Option<Reading> {
    if INCIDENTALS.contains(&name) {
        return Some(incidental());
    }
    if PREFIXES.contains(&name) {
        return Some(reading_of_words(
            &after_options(args, PREFIX_OPTIONS),
            depth,
        ));
    }
    if TEST_RUNNERS.contains(&name) {
        return Some(tests());
    }
    if TYPE_CHECKERS.contains(&name) {
        return Some(typecheck());
    }
    if FORMATTERS.contains(&name) {
        return Some(format_code());
    }
    if LINTERS.contains(&name) {
        return Some(lint_reading(args));
    }
    if COMPILERS.contains(&name) {
        return Some(build());
    }
    if SEARCHERS.contains(&name) {
        return Some(search());
    }
    if HTTP_CLIENTS.contains(&name) {
        return Some(request());
    }
    if DATABASE_SHELLS.contains(&name) {
        return Some(query());
    }
    if MIGRATORS.contains(&name) {
        let first = positionals(args, &[]).into_iter().next();
        return Some(if first.as_deref() == Some("generate") {
            generate()
        } else {
            migrate()
        });
    }
    if SYSTEM_INSTALLERS.contains(&name) {
        return Some(install());
    }
    if MULTI_TARGET_RUNNERS.contains(&name) {
        return Some(targets_reading(name, args));
    }
    if is_subcommand_tool(name) {
        return Some(subcommand_reading(name, args));
    }
    if INTERPRETERS.contains(&name) {
        return Some(interpreter_reading(name, args, depth));
    }
    if CLUSTER_TOOLS.contains(&name) {
        return Some(cluster_reading(args, depth));
    }
    if VIRTUAL_MACHINES.contains(&name) || name.starts_with("qemu") {
        return Some(virtual_machine_reading(name, args, depth));
    }

    match name {
        "sed" | "awk" | "gawk" => {
            let in_place = args
                .iter()
                .any(|a| a.starts_with("-i") || a == "--in-place" || a == "inplace");
            Some(if in_place { edit() } else { read_files() })
        }
        "cat" | "bat" | "batcat" | "less" | "more" | "head" | "tail" | "nl" | "wc" | "ls"
        | "eza" | "exa" | "lsd" | "tree" | "file" | "stat" | "du" | "jq" | "yq" | "xxd"
        | "hexdump" | "od" | "strings" | "diff" | "cmp" | "cut" | "sort" | "uniq" | "column"
        | "readlink" | "realpath" => Some(read_files()),
        "tee" | "patch" | "truncate" => Some(edit()),
        "apply_patch" | "applypatch" => Some(Reading::new(
            "writing-code",
            "writing code",
            Weight::Editing,
        )),
        "screenshot" => Some(Reading::new(
            "web-page",
            "taking a screenshot",
            Weight::Network,
        )),
        "timeout" | "gtimeout" => {
            let rest = after_options(args, &["-s", "--signal", "-k", "--kill-after"]);
            let tail = if rest.len() > 1 { &rest[1..] } else { &[] };
            Some(reading_of_words(tail, depth))
        }
        "dotenv" | "op" | "doppler" | "aws-vault" | "infisical" => {
            let Some(dash) = args.iter().position(|a| a == "--") else {
                return Some(terminal());
            };
            Some(reading_of_words(&args[dash + 1..], depth))
        }
        "npx" | "pnpx" | "bunx" | "uvx" => Some(reading_of_words(
            &after_options(args, &["-p", "--package", "--from", "--with", "--python"]),
            depth,
        )),
        "bash" | "sh" | "zsh" | "dash" | "ksh" | "fish" => {
            let mut full = Vec::with_capacity(args.len() + 1);
            full.push(name.to_string());
            full.extend(args.iter().cloned());
            if let Some(script) = shell_script(&full) {
                return Some(reading_of_script(&script, depth + 1).unwrap_or_else(incidental));
            }
            let pos = positionals(args, &["-o", "+o"]);
            let Some(file) = pos.first() else {
                return Some(incidental());
            };
            Some(script_file_reading(file, &[]))
        }
        "git" => Some(git_reading(args)),
        "gh" => Some(github_reading(args)),
        "go" => Some(go_reading(args)),
        "cargo" => Some(cargo_reading(args)),
        "swift" => Some(swift_reading(args)),
        "deno" => Some(deno_reading(args)),
        "xcodebuild" => Some(xcodebuild_reading(args)),
        "cmake" => Some(if args.iter().any(|a| a == "--install") {
            install()
        } else {
            build()
        }),
        "tsc" | "vue-tsc" => Some(if args.iter().any(|a| a == "--noEmit" || a == "--noemit") {
            typecheck()
        } else {
            build()
        }),
        "npm" | "pnpm" | "yarn" | "bun" => Some(package_script_reading(name, args, depth)),
        "pip" => Some(pip_reading(args)),
        "pipx" => Some(pipx_reading(args, depth)),
        "uv" => Some(uv_reading(args, depth)),
        "poetry" | "pipenv" | "pdm" | "hatch" | "rye" | "bundle" | "composer" => {
            Some(project_tool_reading(args, depth))
        }
        "gem" => Some(install()),
        "nix" => Some(nix_reading(args, depth)),
        "nix-shell" => {
            if let Some(i) = args.iter().position(|a| a == "--run" || a == "--command")
                && i + 1 < args.len()
            {
                return Some(reading_of_script(&args[i + 1], depth + 1).unwrap_or_else(incidental));
            }
            Some(install())
        }
        "nix-build" => Some(build()),
        "direnv" => {
            let rest = positionals(args, &[]);
            if rest.first().map(String::as_str) == Some("exec") {
                let tail = if rest.len() > 2 { &rest[2..] } else { &[] };
                Some(reading_of_words(tail, depth))
            } else {
                Some(incidental())
            }
        }
        "mise" | "rtx" | "asdf" => Some(version_manager_reading(args, depth)),
        "mac" => Some(mac_reading(args, depth)),
        "docker" | "podman" | "nerdctl" | "finch" => Some(container_reading(args, depth)),
        "docker-compose" | "podman-compose" => Some(compose_reading(args, depth)),
        "ssh" => {
            let rest = after_options(args, SSH_OPTIONS);
            let tail = if rest.len() > 1 { &rest[1..] } else { &[] };
            Some(inside(
                tail,
                "on another machine",
                "connecting to another machine",
                depth,
            ))
        }
        "scp" | "sftp" => Some(machine("copying files to another machine")),
        _ => None,
    }
}

// MARK: - Task runners

fn task_reading(target: &str) -> Option<Reading> {
    let words = target_words(target);
    if words.is_empty() {
        return None;
    }
    let has_any = |vocab: &[&str]| words.iter().any(|w| vocab.contains(&w.as_str()));

    if has_any(&[
        "test",
        "tests",
        "testing",
        "spec",
        "specs",
        "e2e",
        "unittest",
        "unit",
        "integration",
        "coverage",
        "cov",
        "smoke",
        "xctest",
        "runtest",
        "pytest",
        "jest",
        "vitest",
        "rspec",
        "bench",
        "benchmark",
        "benchmarks",
    ]) {
        return Some(tests());
    }
    if has_any(&["check", "checks", "verify", "validate", "ci", "precommit"]) {
        return Some(checks());
    }
    if has_any(&[
        "fmt",
        "format",
        "formatting",
        "prettier",
        "gofmt",
        "swiftformat",
        "black",
        "rustfmt",
    ]) {
        return Some(format_code());
    }
    if has_any(&[
        "lint",
        "linter",
        "linting",
        "vet",
        "clippy",
        "eslint",
        "ruff",
        "swiftlint",
        "golangci",
        "staticcheck",
        "analyze",
        "analyse",
        "style",
    ]) {
        return Some(lint());
    }
    if has_any(&["typecheck", "tsc", "mypy", "pyright"]) {
        return Some(typecheck());
    }
    if has_any(&[
        "build",
        "builds",
        "compile",
        "bundle",
        "dist",
        "package",
        "assemble",
        "archive",
        "configure",
    ]) {
        return Some(build());
    }
    if has_any(&[
        "install",
        "deps",
        "dep",
        "dependencies",
        "dependency",
        "bootstrap",
        "setup",
        "sync",
        "vendor",
        "restore",
        "fetch",
    ]) {
        return Some(install());
    }
    if has_any(&[
        "migrate",
        "migration",
        "migrations",
        "seed",
        "db",
        "database",
    ]) {
        return Some(migrate());
    }
    if has_any(&[
        "generate", "gen", "codegen", "proto", "protos", "protobuf", "sqlc", "openapi", "swagger",
    ]) {
        return Some(generate());
    }
    if has_any(&[
        "dev",
        "serve",
        "server",
        "runserver",
        "start",
        "run",
        "watch",
        "up",
        "preview",
        "open",
    ]) {
        return Some(app());
    }
    None
}

fn target_words(target: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut previous: Option<char> = None;
    for c in target.chars() {
        if c.is_alphabetic() || c.is_numeric() {
            if c.is_uppercase()
                && let Some(p) = previous
                && (p.is_lowercase() || p.is_numeric())
                && !word.is_empty()
            {
                words.push(word.to_lowercase());
                word.clear();
            }
            word.push(c);
        } else if !word.is_empty() {
            words.push(word.to_lowercase());
            word.clear();
        }
        previous = Some(c);
    }
    if !word.is_empty() {
        words.push(word.to_lowercase());
    }
    words
}

fn targets_reading(name: &str, args: &[String]) -> Reading {
    let targets: Vec<String> = positionals(args, RUNNER_OPTIONS)
        .into_iter()
        .filter(|t| !is_assignment(t) && !t.chars().all(|c| c.is_numeric()))
        .collect();
    if targets.is_empty() {
        return if matches!(name, "make" | "gmake" | "bmake" | "ninja") {
            build()
        } else {
            terminal()
        };
    }
    let mut best: Option<Reading> = None;
    for t in &targets {
        let Some(r) = task_reading(t) else { continue };
        if best.as_ref().is_none_or(|b| r.weight > b.weight) {
            best = Some(r);
        }
    }
    best.unwrap_or_else(terminal)
}

fn subcommand_reading(name: &str, args: &[String]) -> Reading {
    let rest = positionals(args, RUNNER_OPTIONS);
    let Some(first) = rest.first() else {
        return if DEV_SERVERS.contains(&name) {
            app()
        } else {
            terminal()
        };
    };
    let mut sub = first.clone();
    match (name, sub.as_str()) {
        ("flutter", "pub")
        | ("dart", "pub")
        | ("dotnet", "restore")
        | ("dotnet", "add")
        | ("terraform", "init")
        | ("tofu", "init") => return install(),
        ("dotnet", "publish") | ("dotnet", "pack") => return build(),
        ("nx", "run") | ("moon", "run") | ("turbo", "run") | ("lerna", "run") => {
            if rest.len() <= 1 {
                return terminal();
            }
            sub = rest[1].clone();
            if let Some(colon) = sub.find(':') {
                sub = sub[colon + 1..].to_string();
            }
        }
        ("nx", "affected") | ("nx", "run-many") => {
            let Some(i) = args
                .iter()
                .position(|a| matches!(a.as_str(), "-t" | "--target" | "--targets"))
            else {
                return terminal();
            };
            if i + 1 >= args.len() {
                return terminal();
            }
            sub = args[i + 1].clone();
        }
        _ => {}
    }
    task_reading(&sub).unwrap_or_else(terminal)
}

// MARK: - Language toolchains

fn go_reading(args: &[String]) -> Reading {
    match positionals(args, &[]).first().map(String::as_str) {
        Some("test") => tests(),
        Some("vet") => lint(),
        Some("fmt") => format_code(),
        Some("build") | Some("install") => build(),
        Some("mod") | Some("get") | Some("work") => install(),
        Some("generate") => generate(),
        Some("run") => run_program(),
        _ => terminal(),
    }
}

fn cargo_reading(args: &[String]) -> Reading {
    let pos = positionals(args, &["-p", "--package", "--manifest-path", "-Z"]);
    let sub = pos.first().map(String::as_str).unwrap_or("");
    match sub {
        "test" | "nextest" | "bench" => tests(),
        "clippy" => lint(),
        "fmt" => format_code(),
        "check" | "build" | "doc" | "rustc" => build(),
        "add" | "install" | "fetch" | "update" | "remove" | "vendor" | "generate-lockfile" => {
            install()
        }
        "run" => run_program(),
        _ => task_reading(sub).unwrap_or_else(terminal),
    }
}

fn swift_reading(args: &[String]) -> Reading {
    let rest = positionals(
        args,
        &["--package-path", "-c", "--configuration", "--scratch-path"],
    );
    match rest.first().map(String::as_str) {
        Some("test") => tests(),
        Some("build") => build(),
        Some("run") => run_program(),
        Some("format") => format_code(),
        Some("package") => {
            let second = rest.get(1).map(String::as_str).unwrap_or("");
            if matches!(second, "resolve" | "update" | "reset" | "purge-cache") {
                install()
            } else {
                build()
            }
        }
        _ => script_reading(),
    }
}

fn deno_reading(args: &[String]) -> Reading {
    let rest = positionals(args, &[]);
    match rest.first().map(String::as_str) {
        Some("test") | Some("bench") => tests(),
        Some("lint") => lint(),
        Some("fmt") => format_code(),
        Some("check") => typecheck(),
        Some("compile") | Some("bundle") => build(),
        Some("install") | Some("add") | Some("remove") | Some("cache") => install(),
        Some("task") => rest
            .get(1)
            .and_then(|s| task_reading(s))
            .unwrap_or_else(terminal),
        Some("run") | Some("serve") => run_program(),
        _ => terminal(),
    }
}

fn xcodebuild_reading(args: &[String]) -> Reading {
    if args
        .iter()
        .any(|a| a == "test" || a == "test-without-building")
    {
        return tests();
    }
    if args.iter().any(|a| a == "analyze") {
        return lint();
    }
    if args.iter().any(|a| a == "-resolvePackageDependencies") {
        return install();
    }
    if args.iter().any(|a| {
        matches!(
            a.as_str(),
            "-list" | "-showBuildSettings" | "-showsdks" | "-showdestinations" | "-version"
        )
    }) {
        return Reading::new("reading-code", "reading the project", Weight::Reading);
    }
    build()
}

fn lint_reading(args: &[String]) -> Reading {
    match positionals(args, &[]).first().map(String::as_str) {
        Some("format") | Some("fmt") | Some("fix") => format_code(),
        Some("generate") => generate(),
        _ => lint(),
    }
}

fn interpreter_reading(name: &str, args: &[String], depth: usize) -> Reading {
    if name == "python" || name == "pypy" {
        if let Some(m) = args.iter().position(|a| a == "-m")
            && m + 1 < args.len()
        {
            let module = program_name(&args[m + 1]);
            return classify(&module, &args[m + 2..], depth).unwrap_or_else(|| fallback(&module));
        }
        if args.iter().any(|a| a == "-c") {
            return script_reading();
        }
    }
    if name == "node" && args.iter().any(|a| a == "--test") {
        return tests();
    }
    if name == "perl"
        && args
            .iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('i'))
    {
        return edit();
    }
    let rest = positionals(
        args,
        &[
            "-e",
            "-r",
            "--require",
            "--import",
            "--loader",
            "-I",
            "-W",
            "-X",
        ],
    );
    let Some(file) = rest.first() else {
        return script_reading();
    };
    script_file_reading(file, &rest[1..])
}

fn script_file_reading(path: &str, args: &[String]) -> Reading {
    let base = last_path_component(path);
    if matches!(base, "manage.py" | "artisan" | "console") {
        return args
            .first()
            .and_then(|s| task_reading(s))
            .unwrap_or_else(script_reading);
    }
    task_reading(deleting_path_extension(base)).unwrap_or_else(script_reading)
}

// MARK: - Package managers

fn package_script_reading(name: &str, args: &[String], depth: usize) -> Reading {
    let rest = after_options(
        args,
        &[
            "--filter",
            "-F",
            "-C",
            "--dir",
            "--prefix",
            "--cwd",
            "-w",
            "--workspace",
        ],
    );
    let Some(sub) = rest.first() else {
        return if name == "yarn" {
            install()
        } else {
            terminal()
        };
    };
    let more = &rest[1..];
    match sub.as_str() {
        "run" | "run-script" | "rum" | "urn" => {
            let pos = positionals(more, &[]);
            let Some(target) = pos.first() else {
                return terminal();
            };
            if name == "bun" && (target.contains('/') || target.contains('.')) {
                return script_file_reading(target, &[]);
            }
            task_reading(target).unwrap_or_else(terminal)
        }
        "test" | "t" | "tst" => tests(),
        "ci" | "install" | "i" | "in" | "add" | "update" | "up" | "upgrade" | "uninstall"
        | "un" | "remove" | "rm" | "rebuild" | "dedupe" | "prune" | "link" | "fetch" => install(),
        "exec" | "x" | "dlx" => reading_of_words(
            &after_options(more, &["-p", "--package", "-c", "--call"]),
            depth,
        ),
        "workspace" if name == "yarn" => {
            let tail = if more.len() > 1 { &more[1..] } else { &[] };
            package_script_reading(name, tail, depth)
        }
        "build" if name == "bun" => build(),
        _ => {
            if name == "bun" && (sub.contains('/') || sub.contains('.')) {
                return script_file_reading(sub, more);
            }
            task_reading(sub).unwrap_or_else(terminal)
        }
    }
}

fn pip_reading(args: &[String]) -> Reading {
    match positionals(
        args,
        &[
            "-r",
            "--requirement",
            "-c",
            "--constraint",
            "-e",
            "--editable",
            "-t",
            "--target",
        ],
    )
    .first()
    .map(String::as_str)
    {
        Some("install") | Some("uninstall") | Some("download") | Some("wheel") | Some("sync") => {
            install()
        }
        Some("freeze") | Some("list") | Some("show") | Some("check") => read_files(),
        _ => terminal(),
    }
}

fn pipx_reading(args: &[String], depth: usize) -> Reading {
    let rest = after_options(args, &[]);
    match rest.first().map(String::as_str) {
        Some("run") => reading_of_words(&after_options(&rest[1..], &["--spec", "--python"]), depth),
        Some("install") | Some("upgrade") | Some("reinstall") | Some("inject") => install(),
        _ => terminal(),
    }
}

fn uv_reading(args: &[String], depth: usize) -> Reading {
    let rest = after_options(args, &["--directory", "--project"]);
    let more = if rest.len() > 1 { &rest[1..] } else { &[] };
    match rest.first().map(String::as_str) {
        Some("pip") => pip_reading(more),
        Some("run") => reading_of_words(&after_options(more, UV_RUN_OPTIONS), depth),
        Some("tool") => {
            if more.first().map(String::as_str) != Some("run") {
                return install();
            }
            reading_of_words(&after_options(&more[1..], UV_RUN_OPTIONS), depth)
        }
        Some("sync") | Some("add") | Some("remove") | Some("lock") | Some("venv")
        | Some("python") => install(),
        Some("build") => build(),
        _ => terminal(),
    }
}

fn project_tool_reading(args: &[String], depth: usize) -> Reading {
    let rest = after_options(
        args,
        &["-C", "--directory", "-d", "--working-dir", "-e", "--env"],
    );
    let Some(sub) = rest.first() else {
        return install();
    };
    let more = &rest[1..];
    match sub.as_str() {
        "run" | "exec" | "run-script" => reading_of_words(&after_options(more, &[]), depth),
        "install" | "add" | "remove" | "lock" | "sync" | "update" | "require" | "dump-autoload"
        | "i" => install(),
        _ => task_reading(sub).unwrap_or_else(terminal),
    }
}

fn nix_reading(args: &[String], depth: usize) -> Reading {
    let rest = positionals(args, &["-c", "--command", "-f", "--file", "--impure-env"]);
    match rest.first().map(String::as_str) {
        Some("develop") | Some("shell") => {
            if let Some(i) = args.iter().position(|a| a == "-c" || a == "--command") {
                return reading_of_words(&args[i + 1..], depth);
            }
            install()
        }
        Some("build") => build(),
        Some("fmt") => format_code(),
        Some("run") => run_program(),
        Some("profile") => install(),
        Some("flake") => match rest.get(1).map(String::as_str) {
            Some("check") => checks(),
            Some("update") | Some("lock") => install(),
            _ => terminal(),
        },
        _ => terminal(),
    }
}

fn version_manager_reading(args: &[String], depth: usize) -> Reading {
    let rest = positionals(args, &[]);
    match rest.first().map(String::as_str) {
        Some("exec") | Some("x") => {
            let Some(dash) = args.iter().position(|a| a == "--") else {
                return terminal();
            };
            reading_of_words(&args[dash + 1..], depth)
        }
        Some("run") | Some("r") => rest
            .get(1)
            .and_then(|s| task_reading(s))
            .unwrap_or_else(terminal),
        Some("install") | Some("use") | Some("plugin") => install(),
        _ => terminal(),
    }
}

// MARK: - Version control

fn git_reading(args: &[String]) -> Reading {
    match positionals(
        args,
        &["-C", "-c", "--git-dir", "--work-tree", "--namespace"],
    )
    .first()
    .map(String::as_str)
    {
        Some("push") => push(),
        Some("commit") => commit(),
        Some("grep") => search(),
        _ => history(),
    }
}

fn github_reading(args: &[String]) -> Reading {
    let rest = positionals(args, &["-R", "--repo"]);
    if rest.first().map(String::as_str) != Some("pr") {
        return github();
    }
    let Some(action) = rest.get(1).map(String::as_str) else {
        return github();
    };
    if matches!(action, "create" | "merge" | "edit" | "ready") {
        pull_request()
    } else {
        github()
    }
}

// MARK: - Machines

fn mac_reading(args: &[String], depth: usize) -> Reading {
    let mut i = 0;
    let mut screenshot = false;
    let mut agent_log = false;
    while i < args.len() && args[i].starts_with('-') {
        let arg = args[i].as_str();
        if arg == "--" {
            i += 1;
            break;
        }
        if arg == "--screenshot" {
            screenshot = true;
        }
        if arg == "--agent-log" {
            agent_log = true;
        }
        i += if matches!(arg, "-e" | "--pull" | "--screenshot") {
            2
        } else {
            1
        };
    }
    let command = if i < args.len() { &args[i..] } else { &[] };
    if command.is_empty() {
        if screenshot {
            return machine("taking a screenshot in macOS");
        }
        if agent_log {
            return machine("checking on the macOS sandbox");
        }
    }
    inside(
        command,
        "in the macOS sandbox",
        "preparing the macOS sandbox",
        depth,
    )
}

fn container_reading(args: &[String], depth: usize) -> Reading {
    let rest = after_options(
        args,
        &[
            "-H",
            "--host",
            "--context",
            "-c",
            "--config",
            "-l",
            "--log-level",
        ],
    );
    let more = if rest.len() > 1 { &rest[1..] } else { &[] };
    match rest.first().map(String::as_str) {
        Some("compose") => compose_reading(more, depth),
        Some("build") | Some("buildx") => machine("building a container image"),
        Some("image") if more.first().map(String::as_str) == Some("build") => {
            machine("building a container image")
        }
        Some("run") => {
            let image = after_options(more, CONTAINER_OPTIONS);
            let tail = if image.len() > 1 { &image[1..] } else { &[] };
            inside(tail, "in a container", "starting a container", depth)
        }
        Some("exec") => {
            let container = after_options(more, CONTAINER_OPTIONS);
            let tail = if container.len() > 1 {
                &container[1..]
            } else {
                &[]
            };
            inside(tail, "in a container", "working in a container", depth)
        }
        Some("start") | Some("restart") | Some("create") => machine("starting a container"),
        Some("stop") | Some("rm") | Some("kill") | Some("down") | Some("prune") => {
            machine("stopping containers")
        }
        Some("pull") => machine("pulling a container image"),
        _ => machine("checking on containers"),
    }
}

fn compose_reading(args: &[String], depth: usize) -> Reading {
    let rest = after_options(
        args,
        &[
            "-f",
            "--file",
            "-p",
            "--project-name",
            "--profile",
            "--env-file",
            "--project-directory",
            "--ansi",
            "--progress",
        ],
    );
    let more = if rest.len() > 1 { &rest[1..] } else { &[] };
    match rest.first().map(String::as_str) {
        Some("up") | Some("start") | Some("restart") | Some("create") => {
            machine("starting containers")
        }
        Some("down") | Some("stop") | Some("rm") | Some("kill") => machine("stopping containers"),
        Some("build") => machine("building a container image"),
        Some("pull") => machine("pulling container images"),
        Some("run") | Some("exec") => {
            let service = after_options(more, CONTAINER_OPTIONS);
            let tail = if service.len() > 1 {
                &service[1..]
            } else {
                &[]
            };
            inside(tail, "in a container", "working in a container", depth)
        }
        _ => machine("checking on containers"),
    }
}

fn cluster_reading(args: &[String], depth: usize) -> Reading {
    if positionals(args, &[]).first().map(String::as_str) == Some("exec")
        && let Some(dash) = args.iter().position(|a| a == "--")
    {
        return inside(
            &args[dash + 1..],
            "in a container",
            "working in a container",
            depth,
        );
    }
    machine("working with the cluster")
}

fn virtual_machine_reading(name: &str, args: &[String], depth: usize) -> Reading {
    let place = "in a virtual machine";
    let rest = positionals(args, &[]);
    match (name, rest.first().map(String::as_str)) {
        ("vagrant", Some("ssh")) => {
            let Some(c) = args.iter().position(|a| a == "-c") else {
                return machine("connecting to a virtual machine");
            };
            if c + 1 >= args.len() {
                return machine("connecting to a virtual machine");
            }
            inside(
                std::slice::from_ref(&args[c + 1]),
                place,
                "connecting to a virtual machine",
                depth,
            )
        }
        ("multipass", Some("exec")) => {
            let Some(dash) = args.iter().position(|a| a == "--") else {
                return machine(format!("working {place}"));
            };
            inside(&args[dash + 1..], place, &format!("working {place}"), depth)
        }
        ("limactl", Some("shell")) => {
            let tail = if rest.len() > 2 { &rest[2..] } else { &[] };
            inside(tail, place, "connecting to a virtual machine", depth)
        }
        ("lima", _) => inside(args, place, "connecting to a virtual machine", depth),
        (_, Some("up" | "start" | "launch" | "run" | "boot" | "create" | "resume" | "reload")) => {
            machine("starting a virtual machine")
        }
        (_, Some("halt" | "stop" | "destroy" | "delete" | "suspend" | "down" | "shutdown")) => {
            machine("stopping a virtual machine")
        }
        _ => machine("working with a virtual machine"),
    }
}

// MARK: - Program tables

const INCIDENTALS: &[&str] = &[
    "cd", "pushd", "popd", "echo", "printf", "export", "unset", "set", "source", ".", "true",
    "false", "sleep", "wait", "exit", "return", "test", "[", "[[", ":", "alias", "local",
    "declare", "typeset", "readonly", "read", "trap", "shift", "eval", "mkdir", "cp", "mv", "rm",
    "rmdir", "touch", "chmod", "chown", "ln", "date", "whoami", "pwd", "which", "type", "hash",
    "clear", "kill", "pkill", "killall", "uname", "id", "hostname", "for", "case", "select",
    "function", "fi", "done", "esac", "}", "in",
];

const LEADING_KEYWORDS: &[&str] = &[
    "if", "then", "elif", "else", "while", "until", "do", "!", "{",
];

const PREFIXES: &[&str] = &[
    "sudo",
    "doas",
    "env",
    "time",
    "nohup",
    "command",
    "exec",
    "builtin",
    "nice",
    "ionice",
    "caffeinate",
    "stdbuf",
    "unbuffer",
    "chronic",
    "xvfb-run",
    "watch",
    "xargs",
    "flock",
];

const PREFIX_OPTIONS: &[&str] = &[
    "-n", "-u", "-g", "-C", "-S", "-I", "-P", "-L", "-s", "-a", "-t", "-w", "-o", "-c", "-E", "-p",
    "-h",
];

const FILTERS: &[&str] = &[
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "ag",
    "ack",
    "head",
    "tail",
    "sort",
    "uniq",
    "wc",
    "awk",
    "gawk",
    "sed",
    "cut",
    "tr",
    "jq",
    "yq",
    "less",
    "more",
    "cat",
    "tee",
    "column",
    "fzf",
    "nl",
    "fold",
    "paste",
    "xxd",
    "base64",
    "sha256sum",
    "shasum",
    "md5sum",
    "tac",
    "rev",
    "bat",
];

const TEST_RUNNERS: &[&str] = &[
    "pytest",
    "py.test",
    "jest",
    "vitest",
    "mocha",
    "ava",
    "tap",
    "karma",
    "jasmine",
    "rspec",
    "phpunit",
    "pest",
    "ctest",
    "tox",
    "nox",
    "behave",
    "cucumber",
    "cucumber-js",
    "gotestsum",
    "bats",
    "busted",
    "cypress",
    "playwright",
    "detox",
    "nosetests",
    "trial",
    "wdio",
    "testcafe",
    "newman",
    "unittest",
    "cargo-nextest",
];

const TYPE_CHECKERS: &[&str] = &["mypy", "pyright", "basedpyright", "svelte-check", "flow"];

const FORMATTERS: &[&str] = &[
    "prettier",
    "gofmt",
    "goimports",
    "gofumpt",
    "golines",
    "black",
    "isort",
    "autopep8",
    "yapf",
    "rustfmt",
    "swiftformat",
    "swift-format",
    "clang-format",
    "shfmt",
    "dprint",
    "stylua",
    "ktfmt",
    "google-java-format",
    "taplo",
    "nixfmt",
    "alejandra",
    "nixpkgs-fmt",
];

const LINTERS: &[&str] = &[
    "eslint",
    "oxlint",
    "stylelint",
    "ruff",
    "flake8",
    "pylint",
    "pyflakes",
    "pycodestyle",
    "pydocstyle",
    "bandit",
    "golangci-lint",
    "staticcheck",
    "revive",
    "errcheck",
    "govulncheck",
    "swiftlint",
    "rubocop",
    "standardrb",
    "shellcheck",
    "hadolint",
    "markdownlint",
    "markdownlint-cli2",
    "yamllint",
    "actionlint",
    "ktlint",
    "detekt",
    "clang-tidy",
    "cppcheck",
    "tflint",
    "checkov",
    "tfsec",
    "sqlfluff",
    "vale",
    "codespell",
    "typos",
    "cspell",
    "commitlint",
    "pre-commit",
    "lefthook",
    "biome",
    "trunk",
    "phpstan",
    "psalm",
    "phpcs",
    "luacheck",
    "selene",
    "buf",
    "semgrep",
];

const COMPILERS: &[&str] = &[
    "swiftc",
    "clang",
    "clang++",
    "gcc",
    "g++",
    "cc",
    "c++",
    "rustc",
    "javac",
    "kotlinc",
    "scalac",
    "ghc",
    "esbuild",
    "webpack",
    "rollup",
    "rspack",
    "tsup",
    "swc",
    "babel",
    "autoreconf",
];

const SEARCHERS: &[&str] = &[
    "rg", "grep", "egrep", "fgrep", "ag", "ack", "ack-grep", "fd", "fdfind", "find", "locate",
    "mdfind", "ast-grep", "sg",
];

const HTTP_CLIENTS: &[&str] = &[
    "curl", "wget", "http", "https", "xh", "httpie", "grpcurl", "websocat",
];

const DATABASE_SHELLS: &[&str] = &[
    "psql",
    "pg_dump",
    "pg_restore",
    "createdb",
    "dropdb",
    "mysql",
    "mariadb",
    "mysqldump",
    "sqlite3",
    "sqlite",
    "duckdb",
    "redis-cli",
    "mongosh",
    "mongo",
    "cqlsh",
    "clickhouse-client",
    "sqlcmd",
    "usql",
];

const MIGRATORS: &[&str] = &[
    "migrate",
    "goose",
    "dbmate",
    "alembic",
    "flyway",
    "liquibase",
    "atlas",
    "prisma",
    "drizzle-kit",
];

const SYSTEM_INSTALLERS: &[&str] = &[
    "brew",
    "apt",
    "apt-get",
    "apk",
    "dnf",
    "yum",
    "pacman",
    "port",
    "zypper",
    "snap",
    "winget",
    "choco",
    "scoop",
    "pod",
    "carthage",
    "cpanm",
    "opam",
    "conda",
    "mamba",
    "micromamba",
    "nix-env",
];

const MULTI_TARGET_RUNNERS: &[&str] = &[
    "make", "gmake", "bmake", "just", "task", "rake", "gradle", "gradlew", "mvn", "mvnw", "sbt",
    "ant", "ninja", "zig", "grunt", "gulp", "invoke", "inv", "mage", "poe", "doit", "cake",
    "earthly",
];

const RUNNER_OPTIONS: &[&str] = &[
    "-C",
    "-f",
    "--file",
    "--makefile",
    "--directory",
    "--justfile",
    "--working-directory",
    "-d",
    "--dir",
    "-I",
    "-o",
    "-W",
    "-x",
    "--exclude-task",
    "-p",
    "--project-dir",
    "-pl",
    "--projects",
    "-P",
    "-T",
    "-s",
    "--settings",
    "--set",
    "-c",
    "--configuration",
    "--project",
    "--framework",
    "--filter",
    "-F",
    "--scope",
    "-e",
    "--env",
];

const DEV_SERVERS: &[&str] = &["vite", "next", "nuxt", "astro", "remix", "gatsby", "parcel"];

const EXTRA_SUBCOMMAND_TOOLS: &[&str] = &[
    "mix",
    "lein",
    "dune",
    "stack",
    "cabal",
    "meson",
    "rebar3",
    "bazel",
    "bazelisk",
    "buck2",
    "pants",
    "please",
    "flutter",
    "dart",
    "ng",
    "expo",
    "eas",
    "react-native",
    "tuist",
    "fastlane",
    "rails",
    "dotnet",
    "terraform",
    "tofu",
    "rush",
    "nx",
    "moon",
    "turbo",
    "lerna",
];

fn is_subcommand_tool(name: &str) -> bool {
    DEV_SERVERS.contains(&name) || EXTRA_SUBCOMMAND_TOOLS.contains(&name)
}

const INTERPRETERS: &[&str] = &[
    "python",
    "pypy",
    "node",
    "ts-node",
    "tsx",
    "ruby",
    "perl",
    "php",
    "rscript",
    "lua",
    "julia",
    "osascript",
    "groovy",
];

const CLUSTER_TOOLS: &[&str] = &["kubectl", "oc", "helm", "minikube", "kind", "k3d", "k9s"];

const VIRTUAL_MACHINES: &[&str] = &[
    "vagrant",
    "multipass",
    "limactl",
    "lima",
    "tart",
    "colima",
    "orb",
    "orbctl",
    "utmctl",
    "virsh",
    "vboxmanage",
    "prlctl",
];

const CONTAINER_OPTIONS: &[&str] = &[
    "-v",
    "--volume",
    "-p",
    "--publish",
    "-e",
    "--env",
    "--env-file",
    "--name",
    "-w",
    "--workdir",
    "--network",
    "--net",
    "--entrypoint",
    "-u",
    "--user",
    "--platform",
    "--mount",
    "-l",
    "--label",
    "--hostname",
    "-h",
    "--memory",
    "-m",
    "--cpus",
    "--add-host",
    "--cap-add",
    "--cap-drop",
    "--device",
    "--dns",
    "--gpus",
    "--ipc",
    "--pid",
    "--restart",
    "--runtime",
    "--security-opt",
    "--shm-size",
    "--tmpfs",
    "--ulimit",
    "--volumes-from",
    "--log-driver",
    "--log-opt",
    "--pull",
    "--stop-signal",
    "--label-file",
    "--link",
    "--cidfile",
    "-a",
    "--attach",
    "--detach-keys",
];

const SSH_OPTIONS: &[&str] = &[
    "-p", "-i", "-l", "-o", "-F", "-J", "-L", "-R", "-D", "-b", "-c", "-E", "-e", "-m", "-O", "-Q",
    "-S", "-W", "-w", "-B", "-I",
];

const UV_RUN_OPTIONS: &[&str] = &[
    "--with",
    "-p",
    "--python",
    "--package",
    "--extra",
    "--group",
    "--directory",
    "--project",
    "--env-file",
    "--from",
    "--with-requirements",
];

// MARK: - Words

fn last_path_component(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if path.is_empty() { "" } else { "/" };
    }
    match trimmed.rfind('/') {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

fn deleting_path_extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(idx) if idx > 0 => &name[..idx],
        _ => name,
    }
}

fn program_name(word: &str) -> String {
    let mut name = last_path_component(word).to_lowercase();
    if let Some(at) = name.find('@')
        && at != 0
    {
        name.truncate(at);
    }
    for base in ["python", "pip"] {
        if let Some(rest) = name.strip_prefix(base)
            && rest.chars().all(|c| c.is_numeric() || c == '.')
        {
            name = base.to_string();
        }
    }
    name
}

fn is_assignment(word: &str) -> bool {
    let Some(eq) = word.find('=') else {
        return false;
    };
    if eq == 0 {
        return false;
    }
    let key = &word[..eq];
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first.is_numeric() {
        return false;
    }
    key.chars()
        .all(|c| c.is_alphabetic() || c.is_numeric() || c == '_')
}

fn after_options(args: &[String], valued: &[&str]) -> Vec<String> {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            return args[i + 1..].to_vec();
        }
        if !arg.starts_with('-') || arg.len() <= 1 {
            return args[i..].to_vec();
        }
        i += if valued.contains(&arg) { 2 } else { 1 };
    }
    Vec::new()
}

fn positionals(args: &[String], valued: &[&str]) -> Vec<String> {
    let mut result = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            result.extend_from_slice(&args[i + 1..]);
            break;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            i += if valued.contains(&arg) { 2 } else { 1 };
            continue;
        }
        result.push(args[i].clone());
        i += 1;
    }
    result
}

fn shell_script(words: &[String]) -> Option<String> {
    let first = words.first()?;
    if !matches!(
        program_name(first).as_str(),
        "bash" | "sh" | "zsh" | "dash" | "ksh" | "fish"
    ) {
        return None;
    }
    let mut i = 1;
    while i < words.len() {
        let arg = words[i].as_str();
        if arg == "-o" || arg == "+o" {
            i += 2;
            continue;
        }
        if !arg.starts_with('-') || arg.starts_with("--") {
            return None;
        }
        if arg[1..].contains('c') {
            return words.get(i + 1).cloned();
        }
        i += 1;
    }
    None
}

// MARK: - Splitting a script

#[derive(Default)]
struct SimpleCommand {
    words: Vec<String>,
    piped: bool,
    writes_file: bool,
}

fn simple_commands(script: &str) -> Vec<SimpleCommand> {
    let chars: Vec<char> = script.chars().collect();
    let mut commands = Vec::new();
    let mut current = SimpleCommand::default();
    let mut word = String::new();
    let mut in_word = false;
    let mut redirect: Option<char> = None;
    let mut heredoc_next = false;
    let mut heredocs: Vec<String> = Vec::new();

    let end_word = |word: &mut String,
                    in_word: &mut bool,
                    heredoc_next: &mut bool,
                    heredocs: &mut Vec<String>,
                    redirect: &mut Option<char>,
                    current: &mut SimpleCommand| {
        if !*in_word {
            return;
        }
        if *heredoc_next {
            heredocs.push(std::mem::take(word));
            *heredoc_next = false;
        } else if let Some(r) = redirect.take() {
            if r == '>' && word != "/dev/null" {
                current.writes_file = true;
            }
            word.clear();
        } else {
            current.words.push(std::mem::take(word));
        }
        *in_word = false;
    };

    let end_command = |next_piped: bool,
                       word: &mut String,
                       in_word: &mut bool,
                       heredoc_next: &mut bool,
                       heredocs: &mut Vec<String>,
                       redirect: &mut Option<char>,
                       current: &mut SimpleCommand,
                       commands: &mut Vec<SimpleCommand>| {
        end_word(word, in_word, heredoc_next, heredocs, redirect, current);
        if !current.words.is_empty() {
            commands.push(std::mem::take(current));
        }
        *current = SimpleCommand {
            words: Vec::new(),
            piped: next_piped,
            writes_file: false,
        };
    };

    let next = |offset: usize, idx: usize| -> Option<char> { chars.get(idx + offset).copied() };

    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            ' ' | '\t' | '\r' => {
                end_word(
                    &mut word,
                    &mut in_word,
                    &mut heredoc_next,
                    &mut heredocs,
                    &mut redirect,
                    &mut current,
                );
            }
            '\n' => {
                end_command(
                    false,
                    &mut word,
                    &mut in_word,
                    &mut heredoc_next,
                    &mut heredocs,
                    &mut redirect,
                    &mut current,
                    &mut commands,
                );
                if !heredocs.is_empty() {
                    i = skip_heredoc_bodies(&heredocs, &chars, i + 1);
                    heredocs.clear();
                    continue;
                }
            }
            '\\' => {
                if let Some(n) = next(1, i) {
                    if n != '\n' {
                        word.push(n);
                        in_word = true;
                    }
                    i += 2;
                    continue;
                }
            }
            '\'' => {
                in_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    word.push(chars[i]);
                    i += 1;
                }
            }
            '"' => {
                in_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\'
                        && let Some(n) = next(1, i)
                        && "\"\\$`".contains(n)
                    {
                        word.push(n);
                        i += 2;
                        continue;
                    }
                    word.push(chars[i]);
                    i += 1;
                }
            }
            '`' => {
                in_word = true;
                word.push(c);
                i += 1;
                while i < chars.len() && chars[i] != '`' {
                    word.push(chars[i]);
                    i += 1;
                }
                if i < chars.len() {
                    word.push('`');
                }
            }
            '$' if next(1, i) == Some('(') => {
                in_word = true;
                let mut depth = 0usize;
                while i < chars.len() {
                    let s = chars[i];
                    word.push(s);
                    if s == '(' {
                        depth += 1;
                    }
                    if s == ')' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    i += 1;
                }
            }
            '#' if !in_word => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            ';' | '(' | ')' => {
                end_command(
                    false,
                    &mut word,
                    &mut in_word,
                    &mut heredoc_next,
                    &mut heredocs,
                    &mut redirect,
                    &mut current,
                    &mut commands,
                );
            }
            '|' => {
                if next(1, i) == Some('|') {
                    end_command(
                        false,
                        &mut word,
                        &mut in_word,
                        &mut heredoc_next,
                        &mut heredocs,
                        &mut redirect,
                        &mut current,
                        &mut commands,
                    );
                    i += 2;
                    continue;
                }
                end_command(
                    true,
                    &mut word,
                    &mut in_word,
                    &mut heredoc_next,
                    &mut heredocs,
                    &mut redirect,
                    &mut current,
                    &mut commands,
                );
                if next(1, i) == Some('&') {
                    i += 1;
                }
            }
            '&' => {
                if next(1, i) == Some('&') {
                    end_command(
                        false,
                        &mut word,
                        &mut in_word,
                        &mut heredoc_next,
                        &mut heredocs,
                        &mut redirect,
                        &mut current,
                        &mut commands,
                    );
                    i += 2;
                    continue;
                }
                if next(1, i) == Some('>') {
                    end_word(
                        &mut word,
                        &mut in_word,
                        &mut heredoc_next,
                        &mut heredocs,
                        &mut redirect,
                        &mut current,
                    );
                    redirect = Some('>');
                    i += if next(2, i) == Some('>') { 3 } else { 2 };
                    continue;
                }
                end_command(
                    false,
                    &mut word,
                    &mut in_word,
                    &mut heredoc_next,
                    &mut heredocs,
                    &mut redirect,
                    &mut current,
                    &mut commands,
                );
            }
            '>' | '<' => {
                if in_word && word.chars().all(|ch| ch.is_numeric()) {
                    word.clear();
                    in_word = false;
                } else {
                    end_word(
                        &mut word,
                        &mut in_word,
                        &mut heredoc_next,
                        &mut heredocs,
                        &mut redirect,
                        &mut current,
                    );
                }
                if c == '<' && next(1, i) == Some('<') {
                    if next(2, i) == Some('<') {
                        redirect = Some('<');
                        i += 3;
                    } else {
                        heredoc_next = true;
                        i += if next(2, i) == Some('-') { 3 } else { 2 };
                    }
                    continue;
                }
                i += 1;
                if c == '>' && matches!(next(0, i), Some('>' | '|')) {
                    i += 1;
                }
                if next(0, i) == Some('&') {
                    i += 1;
                    while matches!(next(0, i), Some(n) if n.is_numeric() || n == '-') {
                        i += 1;
                    }
                    continue;
                }
                redirect = Some(c);
                continue;
            }
            _ => {
                word.push(c);
                in_word = true;
            }
        }
        i += 1;
    }
    end_command(
        false,
        &mut word,
        &mut in_word,
        &mut heredoc_next,
        &mut heredocs,
        &mut redirect,
        &mut current,
        &mut commands,
    );
    commands
}

fn skip_heredoc_bodies(delimiters: &[String], chars: &[char], start: usize) -> usize {
    let mut i = start;
    for delimiter in delimiters {
        while i < chars.len() {
            let mut end = i;
            while end < chars.len() && chars[end] != '\n' {
                end += 1;
            }
            let line: String = chars[i..end].iter().collect();
            i = end + 1;
            if line.trim_matches(|c| c == ' ' || c == '\t') == delimiter {
                break;
            }
        }
    }
    i.min(chars.len())
}
