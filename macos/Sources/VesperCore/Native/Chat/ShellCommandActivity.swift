import Foundation

/// Pictures a shell command by the tools it runs, not by what one repository calls its scripts.
///
/// A command is split into the simple commands it chains (`&&`, `||`, `;`, `|`, newlines), looking
/// through a harness's shell wrapper (Codex sends `bash -lc '…'`), environment assignments and
/// prefixes such as `sudo`, `timeout 120` or `uv run`. Each simple command is read from its program
/// and subcommand, and a task runner's (`make`, `just`, `npm run`, `gradle`, …) from the words of its
/// targets, so `make test-server-changed`, `just e2e` and `pnpm run build:prod` read as tests, tests
/// and a build in any repository. The most telling command of a chain names the step:
/// `cd server && go test ./... | tail -20` is running tests, not changing directory or reading output.
/// A command run inside another machine (`mac …`, `docker run …`, `ssh host …`) shows the machine
/// scene, phrased by what runs inside it.
enum ShellCommandActivity {
    static func status(of command: String) -> ChatStatusInfo {
        // Saving into the runner's outbox is how an agent hands an image back.
        if command.contains(".vesper-run/outbox") || command.contains(".lazyagents/outbox") {
            return ChatStatusInfo(kind: .image, phrase: "saving the image")
        }
        return reading(ofScript: command, depth: 0)?.status ?? terminal.status
    }

    /// The command a harness wrapped in a shell: `bash -lc 'make test'` is `make test`.
    static func unwrapped(_ command: String) -> String {
        var current = command
        for _ in 0..<maxDepth {
            let commands = simpleCommands(in: current)
            guard commands.count == 1, let script = shellScript(commands[0].words) else { break }
            current = script
        }
        return current
    }

    // MARK: - Readings

    /// How much a command tells about the step; the heaviest command of a chain names it, the
    /// first of equals winning.
    private enum Weight: Int, Comparable {
        case incidental, reading, program, searching, editing, network, database, history, install
        case machine, lint, build, tests, commit, pullRequest, push

        static func < (a: Weight, b: Weight) -> Bool { a.rawValue < b.rawValue }
    }

    private struct Reading {
        var status: ChatStatusInfo
        var weight: Weight

        init(_ kind: ActivitySceneKind, _ phrase: String, _ weight: Weight) {
            status = ChatStatusInfo(kind: kind, phrase: phrase)
            self.weight = weight
        }
    }

    private static let maxDepth = 4

    private static let terminal = Reading(.terminal, "working in the terminal", .program)
    private static let incidental = Reading(.terminal, "working in the terminal", .incidental)
    private static let tests = Reading(.tests, "running tests", .tests)
    private static let checks = Reading(.tests, "running checks", .tests)
    private static let lint = Reading(.tests, "linting the code", .lint)
    private static let typecheck = Reading(.tests, "type-checking the code", .lint)
    private static let format = Reading(.writingCode, "formatting the code", .lint)
    private static let build = Reading(.build, "checking the build", .build)
    private static let generate = Reading(.writingCode, "generating code", .build)
    private static let install = Reading(.install, "installing dependencies", .install)
    private static let migrate = Reading(.database, "migrating the database", .database)
    private static let query = Reading(.database, "querying the database", .database)
    private static let app = Reading(.terminal, "starting the app", .program)
    private static let runProgram = Reading(.terminal, "running the program", .program)
    private static let script = Reading(.terminal, "running a script", .program)
    private static let read = Reading(.readingCode, "reading files", .reading)
    private static let search = Reading(.searchingCode, "searching the code", .searching)
    private static let edit = Reading(.writingCode, "editing files", .editing)
    private static let request = Reading(.http, "making a web request", .network)
    private static let history = Reading(.repoHistory, "looking over the repository", .history)
    private static let github = Reading(.github, "working on GitHub", .history)
    private static let pullRequest = Reading(.pullRequest, "preparing a pull request", .pullRequest)
    private static let commit = Reading(.commit, "committing changes", .commit)
    private static let push = Reading(.push, "pushing its branch", .push)

    private static func machine(_ phrase: String) -> Reading {
        Reading(.machine, phrase, .machine)
    }

    // MARK: - Chains

    private static func reading(ofScript script: String, depth: Int) -> Reading? {
        guard depth < maxDepth else { return nil }
        var best: Reading?
        for command in simpleCommands(in: script) {
            guard let found = reading(of: command, depth: depth) else { continue }
            if best.map({ found.weight > $0.weight }) ?? true { best = found }
        }
        return best
    }

    private static func reading(of command: SimpleCommand, depth: Int) -> Reading? {
        var words = command.words[...]
        while let first = words.first, isAssignment(first) || leadingKeywords.contains(first) {
            words = words.dropFirst()
        }
        guard let first = words.first else { return nil }
        let name = programName(first)
        // `| tail -20` or `| grep FAIL` filters another command's output; it isn't the step.
        if command.piped, filters.contains(name) { return incidental }
        let found = classify(name, Array(words.dropFirst()), depth: depth) ?? fallback(for: name)
        if command.writesFile, found.weight <= .reading { return edit }
        return found
    }

    /// The command a prefix (`sudo`, `timeout 60`, `uv run`) or wrapper runs.
    private static func reading(ofWords words: [String], depth: Int) -> Reading {
        guard depth + 1 < maxDepth, !words.isEmpty else { return incidental }
        return reading(of: SimpleCommand(words: words), depth: depth + 1) ?? incidental
    }

    /// A program this file doesn't know is read from the words of its name, so `./run-tests.sh`
    /// runs tests and `bin/setup` installs, like a task runner's target.
    private static func fallback(for name: String) -> Reading {
        taskReading(name) ?? terminal
    }

    /// A command run inside another machine: the machine scene, phrased by what runs there.
    private static func inside(_ command: [String], _ place: String, otherwise idle: String, depth: Int) -> Reading {
        guard !command.isEmpty else { return machine(idle) }
        // One argument is a script of its own (`ssh host 'make test && make lint'`).
        let inner = command.count == 1
            ? reading(ofScript: command[0], depth: depth + 1)
            : reading(of: SimpleCommand(words: command), depth: depth + 1)
        guard let inner, inner.weight > .incidental, inner.status != terminal.status else {
            return machine("working \(place)")
        }
        return Reading(.machine, "\(inner.status.phrase) \(place)", max(inner.weight, .machine))
    }

    // MARK: - Programs

    private static func classify(_ name: String, _ args: [String], depth: Int) -> Reading? {
        if incidentals.contains(name) { return incidental }
        if prefixes.contains(name) { return reading(ofWords: afterOptions(args, valued: prefixOptions), depth: depth) }
        if testRunners.contains(name) { return tests }
        if typeCheckers.contains(name) { return typecheck }
        if formatters.contains(name) { return format }
        if linters.contains(name) { return lintReading(args) }
        if compilers.contains(name) { return build }
        if searchers.contains(name) { return search }
        if httpClients.contains(name) { return request }
        if databaseShells.contains(name) { return query }
        if migrators.contains(name) { return positionals(args).first == "generate" ? generate : migrate }
        if systemInstallers.contains(name) { return install }
        if multiTargetRunners.contains(name) { return targetsReading(name, args) }
        if subcommandTools.contains(name) { return subcommandReading(name, args) }
        if interpreters.contains(name) { return interpreterReading(name, args, depth: depth) }
        if clusterTools.contains(name) { return clusterReading(args, depth: depth) }
        if virtualMachines.contains(name) || name.hasPrefix("qemu") { return virtualMachineReading(name, args, depth: depth) }

        switch name {
        case "sed", "awk", "gawk":
            let inPlace = args.contains { $0.hasPrefix("-i") || $0 == "--in-place" || $0 == "inplace" }
            return inPlace ? edit : read
        case "cat", "bat", "batcat", "less", "more", "head", "tail", "nl", "wc", "ls", "eza", "exa", "lsd", "tree",
             "file", "stat", "du", "jq", "yq", "xxd", "hexdump", "od", "strings", "diff", "cmp", "cut", "sort",
             "uniq", "column", "readlink", "realpath":
            return read
        case "tee", "patch", "truncate":
            return edit
        case "apply_patch", "applypatch":
            return Reading(.writingCode, "writing code", .editing)
        case "screenshot":
            // The runner's page screenshotter.
            return Reading(.webPage, "taking a screenshot", .network)
        case "timeout", "gtimeout":
            let rest = afterOptions(args, valued: ["-s", "--signal", "-k", "--kill-after"])
            return reading(ofWords: Array(rest.dropFirst()), depth: depth)
        case "dotenv", "op", "doppler", "aws-vault", "infisical":
            guard let dash = args.firstIndex(of: "--") else { return terminal }
            return reading(ofWords: Array(args[(dash + 1)...]), depth: depth)
        case "npx", "pnpx", "bunx", "uvx":
            return reading(ofWords: afterOptions(args, valued: ["-p", "--package", "--from", "--with", "--python"]), depth: depth)
        case "bash", "sh", "zsh", "dash", "ksh", "fish":
            if let script = shellScript([name] + args) { return reading(ofScript: script, depth: depth + 1) ?? incidental }
            guard let file = positionals(args, valued: ["-o", "+o"]).first else { return incidental }
            return scriptFileReading(file, [])
        case "git": return gitReading(args)
        case "gh": return githubReading(args)
        case "go": return goReading(args)
        case "cargo": return cargoReading(args)
        case "swift": return swiftReading(args)
        case "deno": return denoReading(args)
        case "xcodebuild": return xcodebuildReading(args)
        case "cmake": return args.contains("--install") ? install : build
        case "tsc", "vue-tsc": return args.contains("--noEmit") || args.contains("--noemit") ? typecheck : build
        case "npm", "pnpm", "yarn", "bun": return packageScriptReading(name, args, depth: depth)
        case "pip": return pipReading(args)
        case "pipx": return pipxReading(args, depth: depth)
        case "uv": return uvReading(args, depth: depth)
        case "poetry", "pipenv", "pdm", "hatch", "rye", "bundle", "composer":
            return projectToolReading(args, depth: depth)
        case "gem": return install
        case "nix": return nixReading(args, depth: depth)
        case "nix-shell":
            if let i = args.firstIndex(where: { $0 == "--run" || $0 == "--command" }), i + 1 < args.count {
                return reading(ofScript: args[i + 1], depth: depth + 1) ?? incidental
            }
            return install
        case "nix-build": return build
        case "direnv":
            let rest = positionals(args)
            return rest.first == "exec" ? reading(ofWords: Array(rest.dropFirst(2)), depth: depth) : incidental
        case "mise", "rtx", "asdf": return versionManagerReading(args, depth: depth)
        case "mac": return macReading(args, depth: depth)
        case "docker", "podman", "nerdctl", "finch": return containerReading(args, depth: depth)
        case "docker-compose", "podman-compose": return composeReading(args, depth: depth)
        case "ssh":
            let rest = afterOptions(args, valued: sshOptions)
            return inside(Array(rest.dropFirst()), "on another machine", otherwise: "connecting to another machine", depth: depth)
        case "scp", "sftp":
            return machine("copying files to another machine")
        default:
            return nil
        }
    }

    // MARK: Task runners

    /// A task runner's target, read from its words: `test-server-changed`, `lint:fix`,
    /// `:app:testDebugUnitTest`, `deps.get`, `build:prod`.
    private static func taskReading(_ target: String) -> Reading? {
        let words = Set(targetWords(target))
        guard !words.isEmpty else { return nil }
        for (vocabulary, reading) in taskVocabulary where !words.isDisjoint(with: vocabulary) {
            return reading
        }
        return nil
    }

    /// Checked in order, so `run-tests` is tests rather than starting the app.
    private static let taskVocabulary: [(Set<String>, Reading)] = [
        ([
            "test", "tests", "testing", "spec", "specs", "e2e", "unittest", "unit", "integration", "coverage",
            "cov", "smoke", "xctest", "runtest", "pytest", "jest", "vitest", "rspec", "bench", "benchmark", "benchmarks",
        ], tests),
        (["check", "checks", "verify", "validate", "ci", "precommit"], checks),
        (["fmt", "format", "formatting", "prettier", "gofmt", "swiftformat", "black", "rustfmt"], format),
        (["lint", "linter", "linting", "vet", "clippy", "eslint", "ruff", "swiftlint", "golangci", "staticcheck", "analyze", "analyse", "style"], lint),
        (["typecheck", "tsc", "mypy", "pyright"], typecheck),
        (["build", "builds", "compile", "bundle", "dist", "package", "assemble", "archive", "configure"], build),
        (["install", "deps", "dep", "dependencies", "dependency", "bootstrap", "setup", "sync", "vendor", "restore", "fetch"], install),
        (["migrate", "migration", "migrations", "seed", "db", "database"], migrate),
        (["generate", "gen", "codegen", "proto", "protos", "protobuf", "sqlc", "openapi", "swagger"], generate),
        (["dev", "serve", "server", "runserver", "start", "run", "watch", "up", "preview", "open"], app),
    ]

    /// Splits a target into lower-case words at punctuation and camelCase humps.
    private static func targetWords(_ target: String) -> [String] {
        var words: [String] = []
        var word = ""
        var previous: Character?
        for c in target {
            if c.isLetter || c.isNumber {
                if c.isUppercase, let p = previous, p.isLowercase || p.isNumber, !word.isEmpty {
                    words.append(word.lowercased())
                    word = ""
                }
                word.append(c)
            } else if !word.isEmpty {
                words.append(word.lowercased())
                word = ""
            }
            previous = c
        }
        if !word.isEmpty { words.append(word.lowercased()) }
        return words
    }

    /// Runners that take several targets (`make lint test`, `gradle clean test`); the heaviest wins.
    private static func targetsReading(_ name: String, _ args: [String]) -> Reading {
        let targets = positionals(args, valued: runnerOptions).filter { !isAssignment($0) && !$0.allSatisfy(\.isNumber) }
        guard !targets.isEmpty else { return ["make", "gmake", "bmake", "ninja"].contains(name) ? build : terminal }
        let readings = targets.compactMap(taskReading)
        return readings.dropFirst().reduce(readings.first) { best, next in next.weight > best!.weight ? next : best } ?? terminal
    }

    /// Tools whose first argument is a subcommand: `dotnet test`, `flutter pub get`, `bazel build //...`.
    private static func subcommandReading(_ name: String, _ args: [String]) -> Reading {
        let rest = positionals(args, valued: runnerOptions)
        guard var sub = rest.first else { return devServers.contains(name) ? app : terminal }
        switch (name, sub) {
        case ("flutter", "pub"), ("dart", "pub"), ("dotnet", "restore"), ("dotnet", "add"), ("terraform", "init"), ("tofu", "init"):
            return install
        case ("dotnet", "publish"), ("dotnet", "pack"):
            return build
        case ("nx", "run"), ("moon", "run"), ("turbo", "run"), ("lerna", "run"):
            // `nx run web:build`: the project comes before the colon.
            guard rest.count > 1 else { return terminal }
            sub = rest[1]
            if let colon = sub.firstIndex(of: ":") { sub = String(sub[sub.index(after: colon)...]) }
        case ("nx", "affected"), ("nx", "run-many"):
            guard let i = args.firstIndex(where: { ["-t", "--target", "--targets"].contains($0) }), i + 1 < args.count else { return terminal }
            sub = args[i + 1]
        default:
            break
        }
        return taskReading(sub) ?? terminal
    }

    // MARK: Language toolchains

    private static func goReading(_ args: [String]) -> Reading {
        switch positionals(args).first {
        case "test": return tests
        case "vet": return lint
        case "fmt": return format
        case "build", "install": return build
        case "mod", "get", "work": return install
        case "generate": return generate
        case "run": return runProgram
        default: return terminal
        }
    }

    private static func cargoReading(_ args: [String]) -> Reading {
        let sub = positionals(args, valued: ["-p", "--package", "--manifest-path", "-Z"]).first ?? ""
        switch sub {
        case "test", "nextest", "bench": return tests
        case "clippy": return lint
        case "fmt": return format
        case "check", "build", "doc", "rustc": return build
        case "add", "install", "fetch", "update", "remove", "vendor", "generate-lockfile": return install
        case "run": return runProgram
        default: return taskReading(sub) ?? terminal
        }
    }

    private static func swiftReading(_ args: [String]) -> Reading {
        let rest = positionals(args, valued: ["--package-path", "-c", "--configuration", "--scratch-path"])
        switch rest.first {
        case "test": return tests
        case "build": return build
        case "run": return runProgram
        case "format": return format
        case "package":
            return ["resolve", "update", "reset", "purge-cache"].contains(rest.dropFirst().first ?? "") ? install : build
        default: return script
        }
    }

    private static func denoReading(_ args: [String]) -> Reading {
        let rest = positionals(args)
        switch rest.first {
        case "test", "bench": return tests
        case "lint": return lint
        case "fmt": return format
        case "check": return typecheck
        case "compile", "bundle": return build
        case "install", "add", "remove", "cache": return install
        case "task": return rest.dropFirst().first.flatMap(taskReading) ?? terminal
        case "run", "serve": return runProgram
        default: return terminal
        }
    }

    private static func xcodebuildReading(_ args: [String]) -> Reading {
        if args.contains("test") || args.contains("test-without-building") { return tests }
        if args.contains("analyze") { return lint }
        if args.contains("-resolvePackageDependencies") { return install }
        if args.contains(where: { ["-list", "-showBuildSettings", "-showsdks", "-showdestinations", "-version"].contains($0) }) {
            return Reading(.readingCode, "reading the project", .reading)
        }
        return build
    }

    private static func lintReading(_ args: [String]) -> Reading {
        switch positionals(args).first {
        case "format", "fmt", "fix": return format
        case "generate": return generate
        default: return lint
        }
    }

    private static func interpreterReading(_ name: String, _ args: [String], depth: Int) -> Reading {
        if name == "python" || name == "pypy" {
            if let m = args.firstIndex(of: "-m"), m + 1 < args.count {
                let module = programName(args[m + 1])
                return classify(module, Array(args[(m + 2)...]), depth: depth) ?? fallback(for: module)
            }
            if args.contains("-c") { return script }
        }
        if name == "node", args.contains("--test") { return tests }
        if name == "perl", args.contains(where: { $0.hasPrefix("-") && !$0.hasPrefix("--") && $0.contains("i") }) { return edit }
        let rest = positionals(args, valued: ["-e", "-r", "--require", "--import", "--loader", "-I", "-W", "-X"])
        guard let file = rest.first else { return script }
        return scriptFileReading(file, Array(rest.dropFirst()))
    }

    /// A script is read from its name (`scripts/run_tests.py`); a framework's command script
    /// (`manage.py test`, `artisan migrate`) from its subcommand.
    private static func scriptFileReading(_ path: String, _ args: [String]) -> Reading {
        let base = (path as NSString).lastPathComponent
        if ["manage.py", "artisan", "console"].contains(base) {
            return args.first.flatMap(taskReading) ?? script
        }
        return taskReading((base as NSString).deletingPathExtension) ?? script
    }

    // MARK: Package managers

    private static func packageScriptReading(_ name: String, _ args: [String], depth: Int) -> Reading {
        let rest = afterOptions(args, valued: ["--filter", "-F", "-C", "--dir", "--prefix", "--cwd", "-w", "--workspace"])
        guard let sub = rest.first else { return name == "yarn" ? install : terminal }
        let more = Array(rest.dropFirst())
        switch sub {
        case "run", "run-script", "rum", "urn":
            guard let target = positionals(more).first else { return terminal }
            if name == "bun", target.contains("/") || target.contains(".") { return scriptFileReading(target, []) }
            return taskReading(target) ?? terminal
        case "test", "t", "tst":
            return tests
        case "ci", "install", "i", "in", "add", "update", "up", "upgrade", "uninstall", "un", "remove", "rm",
             "rebuild", "dedupe", "prune", "link", "fetch":
            return install
        case "exec", "x", "dlx":
            return reading(ofWords: afterOptions(more, valued: ["-p", "--package", "-c", "--call"]), depth: depth)
        case "workspace" where name == "yarn":
            return packageScriptReading(name, Array(more.dropFirst()), depth: depth)
        case "build" where name == "bun":
            return build
        default:
            // pnpm, yarn and bun run a package script named as the subcommand.
            if name == "bun", sub.contains("/") || sub.contains(".") { return scriptFileReading(sub, more) }
            return taskReading(sub) ?? terminal
        }
    }

    private static func pipReading(_ args: [String]) -> Reading {
        switch positionals(args, valued: ["-r", "--requirement", "-c", "--constraint", "-e", "--editable", "-t", "--target"]).first {
        case "install", "uninstall", "download", "wheel", "sync": return install
        case "freeze", "list", "show", "check": return read
        default: return terminal
        }
    }

    private static func pipxReading(_ args: [String], depth: Int) -> Reading {
        let rest = afterOptions(args)
        switch rest.first {
        case "run": return reading(ofWords: afterOptions(Array(rest.dropFirst()), valued: ["--spec", "--python"]), depth: depth)
        case "install", "upgrade", "reinstall", "inject": return install
        default: return terminal
        }
    }

    private static func uvReading(_ args: [String], depth: Int) -> Reading {
        let rest = afterOptions(args, valued: ["--directory", "--project"])
        let more = Array(rest.dropFirst())
        switch rest.first {
        case "pip": return pipReading(more)
        case "run": return reading(ofWords: afterOptions(more, valued: uvRunOptions), depth: depth)
        case "tool":
            guard more.first == "run" else { return install }
            return reading(ofWords: afterOptions(Array(more.dropFirst()), valued: uvRunOptions), depth: depth)
        case "sync", "add", "remove", "lock", "venv", "python": return install
        case "build": return build
        default: return terminal
        }
    }

    /// poetry, pipenv, pdm, hatch, rye, bundle and composer: `run`/`exec` runs a command or script,
    /// and the rest manage dependencies or name a project script.
    private static func projectToolReading(_ args: [String], depth: Int) -> Reading {
        let rest = afterOptions(args, valued: ["-C", "--directory", "-d", "--working-dir", "-e", "--env"])
        guard let sub = rest.first else { return install }
        let more = Array(rest.dropFirst())
        switch sub {
        case "run", "exec", "run-script":
            return reading(ofWords: afterOptions(more), depth: depth)
        case "install", "add", "remove", "lock", "sync", "update", "require", "dump-autoload", "i":
            return install
        default:
            return taskReading(sub) ?? terminal
        }
    }

    private static func nixReading(_ args: [String], depth: Int) -> Reading {
        let rest = positionals(args, valued: ["-c", "--command", "-f", "--file", "--impure-env"])
        switch rest.first {
        case "develop", "shell":
            if let i = args.firstIndex(where: { $0 == "-c" || $0 == "--command" }) {
                return reading(ofWords: Array(args[(i + 1)...]), depth: depth)
            }
            return install
        case "build": return build
        case "fmt": return format
        case "run": return runProgram
        case "profile": return install
        case "flake":
            switch rest.dropFirst().first {
            case "check": return checks
            case "update", "lock": return install
            default: return terminal
            }
        default: return terminal
        }
    }

    private static func versionManagerReading(_ args: [String], depth: Int) -> Reading {
        let rest = positionals(args)
        switch rest.first {
        case "exec", "x":
            guard let dash = args.firstIndex(of: "--") else { return terminal }
            return reading(ofWords: Array(args[(dash + 1)...]), depth: depth)
        case "run", "r": return rest.dropFirst().first.flatMap(taskReading) ?? terminal
        case "install", "use", "plugin": return install
        default: return terminal
        }
    }

    // MARK: Version control

    private static func gitReading(_ args: [String]) -> Reading {
        switch positionals(args, valued: ["-C", "-c", "--git-dir", "--work-tree", "--namespace"]).first {
        case "push": return push
        case "commit": return commit
        case "grep": return search
        default: return history
        }
    }

    private static func githubReading(_ args: [String]) -> Reading {
        let rest = positionals(args, valued: ["-R", "--repo"])
        guard rest.first == "pr", let action = rest.dropFirst().first else { return github }
        return ["create", "merge", "edit", "ready"].contains(action) ? pullRequest : github
    }

    // MARK: Machines

    /// The runner's `mac` command runs its argument in the run's macOS VM.
    private static func macReading(_ args: [String], depth: Int) -> Reading {
        var i = 0
        var screenshot = false
        var agentLog = false
        while i < args.count, args[i].hasPrefix("-") {
            let arg = args[i]
            if arg == "--" {
                i += 1
                break
            }
            if arg == "--screenshot" { screenshot = true }
            if arg == "--agent-log" { agentLog = true }
            i += ["-e", "--pull", "--screenshot"].contains(arg) ? 2 : 1
        }
        let command = i < args.count ? Array(args[i...]) : []
        if command.isEmpty {
            if screenshot { return machine("taking a screenshot of the macOS VM") }
            if agentLog { return machine("checking on the macOS VM") }
        }
        return inside(command, "in the macOS VM", otherwise: "starting the macOS VM", depth: depth)
    }

    private static func containerReading(_ args: [String], depth: Int) -> Reading {
        let rest = afterOptions(args, valued: ["-H", "--host", "--context", "-c", "--config", "-l", "--log-level"])
        let more = Array(rest.dropFirst())
        switch rest.first {
        case "compose":
            return composeReading(more, depth: depth)
        case "build", "buildx", "image" where more.first == "build":
            return machine("building a container image")
        case "run":
            let image = afterOptions(more, valued: containerOptions)
            return inside(Array(image.dropFirst()), "in a container", otherwise: "starting a container", depth: depth)
        case "exec":
            let container = afterOptions(more, valued: containerOptions)
            return inside(Array(container.dropFirst()), "in a container", otherwise: "working in a container", depth: depth)
        case "start", "restart", "create":
            return machine("starting a container")
        case "stop", "rm", "kill", "down", "prune":
            return machine("stopping containers")
        case "pull":
            return machine("pulling a container image")
        default:
            return machine("checking on containers")
        }
    }

    private static func composeReading(_ args: [String], depth: Int) -> Reading {
        let rest = afterOptions(args, valued: ["-f", "--file", "-p", "--project-name", "--profile", "--env-file", "--project-directory", "--ansi", "--progress"])
        let more = Array(rest.dropFirst())
        switch rest.first {
        case "up", "start", "restart", "create":
            return machine("starting containers")
        case "down", "stop", "rm", "kill":
            return machine("stopping containers")
        case "build":
            return machine("building a container image")
        case "pull":
            return machine("pulling container images")
        case "run", "exec":
            let service = afterOptions(more, valued: containerOptions)
            return inside(Array(service.dropFirst()), "in a container", otherwise: "working in a container", depth: depth)
        default:
            return machine("checking on containers")
        }
    }

    private static func clusterReading(_ args: [String], depth: Int) -> Reading {
        if positionals(args).first == "exec", let dash = args.firstIndex(of: "--") {
            return inside(Array(args[(dash + 1)...]), "in a container", otherwise: "working in a container", depth: depth)
        }
        return machine("working with the cluster")
    }

    private static func virtualMachineReading(_ name: String, _ args: [String], depth: Int) -> Reading {
        let place = "in a virtual machine"
        let rest = positionals(args)
        switch (name, rest.first) {
        case ("vagrant", "ssh"):
            guard let c = args.firstIndex(of: "-c"), c + 1 < args.count else { return machine("connecting to a virtual machine") }
            return inside([args[c + 1]], place, otherwise: "connecting to a virtual machine", depth: depth)
        case ("multipass", "exec"):
            guard let dash = args.firstIndex(of: "--") else { return machine("working \(place)") }
            return inside(Array(args[(dash + 1)...]), place, otherwise: "working \(place)", depth: depth)
        case ("limactl", "shell"):
            return inside(Array(rest.dropFirst(2)), place, otherwise: "connecting to a virtual machine", depth: depth)
        case ("lima", _):
            return inside(args, place, otherwise: "connecting to a virtual machine", depth: depth)
        case (_, "up"?), (_, "start"?), (_, "launch"?), (_, "run"?), (_, "boot"?), (_, "create"?), (_, "resume"?), (_, "reload"?):
            return machine("starting a virtual machine")
        case (_, "halt"?), (_, "stop"?), (_, "destroy"?), (_, "delete"?), (_, "suspend"?), (_, "down"?), (_, "shutdown"?):
            return machine("stopping a virtual machine")
        default:
            return machine("working with a virtual machine")
        }
    }

    // MARK: - Program tables

    private static let incidentals: Set<String> = [
        "cd", "pushd", "popd", "echo", "printf", "export", "unset", "set", "source", ".", "true", "false", "sleep",
        "wait", "exit", "return", "test", "[", "[[", ":", "alias", "local", "declare", "typeset", "readonly", "read",
        "trap", "shift", "eval", "mkdir", "cp", "mv", "rm", "rmdir", "touch", "chmod", "chown", "ln", "date", "whoami",
        "pwd", "which", "type", "hash", "clear", "kill", "pkill", "killall", "uname", "id", "hostname", "for", "case",
        "select", "function", "fi", "done", "esac", "}", "in",
    ]
    private static let leadingKeywords: Set<String> = ["if", "then", "elif", "else", "while", "until", "do", "!", "{"]
    /// Commands that run the command after them.
    private static let prefixes: Set<String> = [
        "sudo", "doas", "env", "time", "nohup", "command", "exec", "builtin", "nice", "ionice", "caffeinate", "stdbuf",
        "unbuffer", "chronic", "xvfb-run", "watch", "xargs", "flock",
    ]
    private static let prefixOptions: Set<String> = ["-n", "-u", "-g", "-C", "-S", "-I", "-P", "-L", "-s", "-a", "-t", "-w", "-o", "-c", "-E", "-p", "-h"]
    /// Programs that only filter another command's output when they read from a pipe.
    private static let filters: Set<String> = [
        "grep", "egrep", "fgrep", "rg", "ag", "ack", "head", "tail", "sort", "uniq", "wc", "awk", "gawk", "sed", "cut",
        "tr", "jq", "yq", "less", "more", "cat", "tee", "column", "fzf", "nl", "fold", "paste", "xxd", "base64",
        "sha256sum", "shasum", "md5sum", "tac", "rev", "bat",
    ]
    private static let testRunners: Set<String> = [
        "pytest", "py.test", "jest", "vitest", "mocha", "ava", "tap", "karma", "jasmine", "rspec", "phpunit", "pest",
        "ctest", "tox", "nox", "behave", "cucumber", "cucumber-js", "gotestsum", "bats", "busted", "cypress",
        "playwright", "detox", "nosetests", "trial", "wdio", "testcafe", "newman", "unittest", "cargo-nextest",
    ]
    private static let typeCheckers: Set<String> = ["mypy", "pyright", "basedpyright", "svelte-check", "flow"]
    private static let formatters: Set<String> = [
        "prettier", "gofmt", "goimports", "gofumpt", "golines", "black", "isort", "autopep8", "yapf", "rustfmt",
        "swiftformat", "swift-format", "clang-format", "shfmt", "dprint", "stylua", "ktfmt", "google-java-format",
        "taplo", "nixfmt", "alejandra", "nixpkgs-fmt",
    ]
    private static let linters: Set<String> = [
        "eslint", "oxlint", "stylelint", "ruff", "flake8", "pylint", "pyflakes", "pycodestyle", "pydocstyle", "bandit",
        "golangci-lint", "staticcheck", "revive", "errcheck", "govulncheck", "swiftlint", "rubocop", "standardrb",
        "shellcheck", "hadolint", "markdownlint", "markdownlint-cli2", "yamllint", "actionlint", "ktlint", "detekt",
        "clang-tidy", "cppcheck", "tflint", "checkov", "tfsec", "sqlfluff", "vale", "codespell", "typos", "cspell",
        "commitlint", "pre-commit", "lefthook", "biome", "trunk", "phpstan", "psalm", "phpcs", "luacheck", "selene",
        "buf", "semgrep",
    ]
    private static let compilers: Set<String> = [
        "swiftc", "clang", "clang++", "gcc", "g++", "cc", "c++", "rustc", "javac", "kotlinc", "scalac", "ghc",
        "esbuild", "webpack", "rollup", "rspack", "tsup", "swc", "babel", "autoreconf",
    ]
    private static let searchers: Set<String> = [
        "rg", "grep", "egrep", "fgrep", "ag", "ack", "ack-grep", "fd", "fdfind", "find", "locate", "mdfind", "ast-grep", "sg",
    ]
    private static let httpClients: Set<String> = ["curl", "wget", "http", "https", "xh", "httpie", "grpcurl", "websocat"]
    private static let databaseShells: Set<String> = [
        "psql", "pg_dump", "pg_restore", "createdb", "dropdb", "mysql", "mariadb", "mysqldump", "sqlite3", "sqlite",
        "duckdb", "redis-cli", "mongosh", "mongo", "cqlsh", "clickhouse-client", "sqlcmd", "usql",
    ]
    private static let migrators: Set<String> = ["migrate", "goose", "dbmate", "alembic", "flyway", "liquibase", "atlas", "prisma", "drizzle-kit"]
    private static let systemInstallers: Set<String> = [
        "brew", "apt", "apt-get", "apk", "dnf", "yum", "pacman", "port", "zypper", "snap", "winget", "choco", "scoop",
        "pod", "carthage", "cpanm", "opam", "conda", "mamba", "micromamba", "nix-env",
    ]
    private static let multiTargetRunners: Set<String> = [
        "make", "gmake", "bmake", "just", "task", "rake", "gradle", "gradlew", "mvn", "mvnw", "sbt", "ant", "ninja",
        "zig", "grunt", "gulp", "invoke", "inv", "mage", "poe", "doit", "cake", "earthly",
    ]
    private static let runnerOptions: Set<String> = [
        "-C", "-f", "--file", "--makefile", "--directory", "--justfile", "--working-directory", "-d", "--dir", "-I",
        "-o", "-W", "-x", "--exclude-task", "-p", "--project-dir", "-pl", "--projects", "-P", "-T", "-s", "--settings",
        "--set", "-c", "--configuration", "--project", "--framework", "--filter", "-F", "--scope", "-e", "--env",
    ]
    private static let subcommandTools: Set<String> = devServers.union([
        "mix", "lein", "dune", "stack", "cabal", "meson", "rebar3", "bazel", "bazelisk", "buck2", "pants", "please",
        "flutter", "dart", "ng", "expo", "eas", "react-native", "tuist", "fastlane", "rails", "dotnet", "terraform",
        "tofu", "rush", "nx", "moon", "turbo", "lerna",
    ])
    /// Front-end tools that start a dev server when run bare.
    private static let devServers: Set<String> = ["vite", "next", "nuxt", "astro", "remix", "gatsby", "parcel"]
    private static let interpreters: Set<String> = [
        "python", "pypy", "node", "ts-node", "tsx", "ruby", "perl", "php", "rscript", "lua", "julia", "osascript", "groovy",
    ]
    private static let clusterTools: Set<String> = ["kubectl", "oc", "helm", "minikube", "kind", "k3d", "k9s"]
    private static let virtualMachines: Set<String> = [
        "vagrant", "multipass", "limactl", "lima", "tart", "colima", "orb", "orbctl", "utmctl", "virsh", "vboxmanage", "prlctl",
    ]
    private static let containerOptions: Set<String> = [
        "-v", "--volume", "-p", "--publish", "-e", "--env", "--env-file", "--name", "-w", "--workdir", "--network",
        "--net", "--entrypoint", "-u", "--user", "--platform", "--mount", "-l", "--label", "--hostname", "-h",
        "--memory", "-m", "--cpus", "--add-host", "--cap-add", "--cap-drop", "--device", "--dns", "--gpus", "--ipc",
        "--pid", "--restart", "--runtime", "--security-opt", "--shm-size", "--tmpfs", "--ulimit", "--volumes-from",
        "--log-driver", "--log-opt", "--pull", "--stop-signal", "--label-file", "--link", "--cidfile", "-a", "--attach",
        "--detach-keys",
    ]
    private static let sshOptions: Set<String> = [
        "-p", "-i", "-l", "-o", "-F", "-J", "-L", "-R", "-D", "-b", "-c", "-E", "-e", "-m", "-O", "-Q", "-S", "-W", "-w", "-B", "-I",
    ]
    private static let uvRunOptions: Set<String> = [
        "--with", "-p", "--python", "--package", "--extra", "--group", "--directory", "--project", "--env-file", "--from", "--with-requirements",
    ]

    // MARK: - Words

    /// `/usr/bin/python3.12` is `python`, `node_modules/.bin/eslint` is `eslint`, `eslint@9` is `eslint`.
    private static func programName(_ word: String) -> String {
        var name = (word as NSString).lastPathComponent.lowercased()
        if let at = name.firstIndex(of: "@"), at != name.startIndex { name = String(name[..<at]) }
        for base in ["python", "pip"] where name.hasPrefix(base) {
            if name.dropFirst(base.count).allSatisfy({ $0.isNumber || $0 == "." }) { name = base }
        }
        return name
    }

    private static func isAssignment(_ word: String) -> Bool {
        guard let eq = word.firstIndex(of: "="), eq != word.startIndex else { return false }
        let key = word[..<eq]
        return !key.first!.isNumber && key.allSatisfy { $0.isLetter || $0.isNumber || $0 == "_" }
    }

    /// The arguments from the first that isn't an option, skipping the values of `valued` options.
    private static func afterOptions(_ args: [String], valued: Set<String> = []) -> [String] {
        var i = 0
        while i < args.count {
            let arg = args[i]
            if arg == "--" { return Array(args[(i + 1)...]) }
            guard arg.hasPrefix("-"), arg.count > 1 else { return Array(args[i...]) }
            i += valued.contains(arg) ? 2 : 1
        }
        return []
    }

    /// Every argument that isn't an option or an option's value.
    private static func positionals(_ args: [String], valued: Set<String> = []) -> [String] {
        var result: [String] = []
        var i = 0
        while i < args.count {
            let arg = args[i]
            if arg == "--" {
                result += args[(i + 1)...]
                break
            }
            if arg.hasPrefix("-"), arg.count > 1 {
                i += valued.contains(arg) ? 2 : 1
                continue
            }
            result.append(arg)
            i += 1
        }
        return result
    }

    /// The script a shell runs with `-c` (`bash -lc 'make test'`), if that's how it was called.
    private static func shellScript(_ words: [String]) -> String? {
        guard let first = words.first, ["bash", "sh", "zsh", "dash", "ksh", "fish"].contains(programName(first)) else { return nil }
        var i = 1
        while i < words.count {
            let arg = words[i]
            if arg == "-o" || arg == "+o" {
                i += 2
                continue
            }
            guard arg.hasPrefix("-"), !arg.hasPrefix("--") else { return nil }
            if arg.dropFirst().contains("c") { return i + 1 < words.count ? words[i + 1] : nil }
            i += 1
        }
        return nil
    }

    // MARK: - Splitting a script

    private struct SimpleCommand {
        var words: [String] = []
        /// Reads its input from a pipe, so it filters another command's output.
        var piped = false
        /// Sends its output to a file (`> notes.md`), `/dev/null` aside.
        var writesFile = false
    }

    /// Splits a script into its simple commands, the way a POSIX shell would read it, closely
    /// enough to name them: quotes, escapes, `$(…)`, comments, redirections and heredoc bodies
    /// are honored, and control flow is flattened into the commands it runs.
    private static func simpleCommands(in script: String) -> [SimpleCommand] {
        let chars = Array(script)
        var commands: [SimpleCommand] = []
        var current = SimpleCommand()
        var word = ""
        var inWord = false
        var redirect: Character?
        var heredocNext = false
        var heredocs: [String] = []

        func endWord() {
            guard inWord else { return }
            if heredocNext {
                heredocs.append(word)
                heredocNext = false
            } else if let r = redirect {
                if r == ">", word != "/dev/null" { current.writesFile = true }
                redirect = nil
            } else {
                current.words.append(word)
            }
            word = ""
            inWord = false
        }

        func endCommand(nextPiped: Bool) {
            endWord()
            if !current.words.isEmpty { commands.append(current) }
            current = SimpleCommand()
            current.piped = nextPiped
        }

        func next(_ offset: Int, _ i: Int) -> Character? {
            i + offset < chars.count ? chars[i + offset] : nil
        }

        var i = 0
        while i < chars.count {
            let c = chars[i]
            switch c {
            case " ", "\t", "\r":
                endWord()
            case "\n":
                endCommand(nextPiped: false)
                if !heredocs.isEmpty {
                    i = skipHeredocBodies(heredocs, in: chars, from: i + 1)
                    heredocs = []
                    continue
                }
            case "\\":
                if let n = next(1, i) {
                    if n != "\n" {
                        word.append(n)
                        inWord = true
                    }
                    i += 2
                    continue
                }
            case "'":
                inWord = true
                i += 1
                while i < chars.count, chars[i] != "'" {
                    word.append(chars[i])
                    i += 1
                }
            case "\"":
                inWord = true
                i += 1
                while i < chars.count, chars[i] != "\"" {
                    if chars[i] == "\\", let n = next(1, i), "\"\\$`".contains(n) {
                        word.append(n)
                        i += 2
                        continue
                    }
                    word.append(chars[i])
                    i += 1
                }
            case "`":
                inWord = true
                word.append(c)
                i += 1
                while i < chars.count, chars[i] != "`" {
                    word.append(chars[i])
                    i += 1
                }
                if i < chars.count { word.append("`") }
            case "$" where next(1, i) == "(":
                // Command substitution stays inside the word it belongs to.
                inWord = true
                var depth = 0
                while i < chars.count {
                    let s = chars[i]
                    word.append(s)
                    if s == "(" { depth += 1 }
                    if s == ")" {
                        depth -= 1
                        if depth == 0 { break }
                    }
                    i += 1
                }
            case "#" where !inWord:
                while i < chars.count, chars[i] != "\n" { i += 1 }
                continue
            case ";", "(", ")":
                endCommand(nextPiped: false)
            case "|":
                if next(1, i) == "|" {
                    endCommand(nextPiped: false)
                    i += 2
                    continue
                }
                endCommand(nextPiped: true)
                if next(1, i) == "&" { i += 1 }
            case "&":
                if next(1, i) == "&" {
                    endCommand(nextPiped: false)
                    i += 2
                    continue
                }
                if next(1, i) == ">" {
                    // `&>file` sends both streams to a file.
                    endWord()
                    redirect = ">"
                    i += next(2, i) == ">" ? 3 : 2
                    continue
                }
                endCommand(nextPiped: false)
            case ">", "<":
                // A number glued to the operator is the stream it redirects: `2>`, `2>&1`.
                if inWord, word.allSatisfy(\.isNumber) {
                    word = ""
                    inWord = false
                } else {
                    endWord()
                }
                if c == "<", next(1, i) == "<" {
                    if next(2, i) == "<" {
                        redirect = "<"
                        i += 3
                    } else {
                        heredocNext = true
                        i += next(2, i) == "-" ? 3 : 2
                    }
                    continue
                }
                i += 1
                if c == ">", let n = next(0, i), n == ">" || n == "|" { i += 1 }
                if next(0, i) == "&" {
                    // `>&2` duplicates a stream rather than naming a file.
                    i += 1
                    while let n = next(0, i), n.isNumber || n == "-" { i += 1 }
                    continue
                }
                redirect = c
                continue
            default:
                word.append(c)
                inWord = true
            }
            i += 1
        }
        endCommand(nextPiped: false)
        return commands
    }

    /// The index just past the heredoc bodies that start at `start`, each ended by its delimiter.
    private static func skipHeredocBodies(_ delimiters: [String], in chars: [Character], from start: Int) -> Int {
        var i = start
        for delimiter in delimiters {
            while i < chars.count {
                var end = i
                while end < chars.count, chars[end] != "\n" { end += 1 }
                let line = String(chars[i..<end]).trimmingCharacters(in: .whitespaces)
                i = end + 1
                if line == delimiter { break }
            }
        }
        return min(i, chars.count)
    }
}
