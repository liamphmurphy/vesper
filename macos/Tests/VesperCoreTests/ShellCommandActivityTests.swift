import Foundation
import XCTest
@testable import VesperCore

/// A shell command is pictured by the tools it runs, whatever the repository calls its scripts
/// and however the harness hands the command over.
final class ShellCommandActivityTests: XCTestCase {
    private func status(_ command: String, tool: String = "Bash", key: String = "command") -> ChatStatusInfo {
        ChatTurnActivity.statusOf(tool: tool, input: .object([key: .string(command)]))
    }

    private func assertKinds(_ cases: [(String, ActivitySceneKind)], file: StaticString = #filePath, line: UInt = #line) {
        var wrong: [String] = []
        for (command, kind) in cases {
            let got = status(command)
            if got.kind != kind { wrong.append("\(command) → \(got.kind.rawValue), want \(kind.rawValue)") }
            if got.phrase.isEmpty { wrong.append("\(command) has no phrase") }
        }
        XCTAssertEqual(wrong, [], file: file, line: line)
    }

    func testTaskRunnerTargetsAreReadByTheirWords() {
        assertKinds([
            ("make test", .tests),
            ("make test-server-changed", .tests),
            ("make -C macos mac-test", .tests),
            ("make -j 8 lint", .tests),
            ("make lint test", .tests),
            ("make fmt", .writingCode),
            ("make", .build),
            ("make build", .build),
            ("make db-migrate", .database),
            ("just e2e", .tests),
            ("task build", .build),
            ("npm run build:prod", .build),
            ("npm run test:unit -- --watch=false", .tests),
            ("pnpm --filter web test", .tests),
            ("pnpm typecheck", .tests),
            ("yarn lint", .tests),
            ("bun run dev", .terminal),
            ("./gradlew :app:testDebugUnitTest", .tests),
            ("./gradlew assembleRelease", .build),
            ("mvn -q clean verify", .tests),
            ("mix deps.get", .install),
            ("nx run web:build", .build),
            ("turbo run lint", .tests),
        ])
    }

    func testToolchainsAreReadByTheirSubcommands() {
        assertKinds([
            ("go test ./internal/...", .tests),
            ("go vet ./...", .tests),
            ("go build ./cmd/vesper", .build),
            ("go mod tidy", .install),
            ("cargo clippy --all-targets", .tests),
            ("cargo check", .build),
            ("cargo nextest run", .tests),
            ("cargo fmt", .writingCode),
            ("swift test --filter ShellCommandActivityTests", .tests),
            ("swift package resolve", .install),
            ("xcodebuild -scheme App -destination 'platform=iOS Simulator,name=iPhone 16' test", .tests),
            ("xcodebuild -scheme App build", .build),
            ("dotnet test", .tests),
            ("dotnet restore", .install),
            ("flutter pub get", .install),
            ("deno fmt", .writingCode),
            ("python -m pytest -q", .tests),
            ("python3 -m pip install -r requirements.txt", .install),
            ("uv run pytest tests/", .tests),
            ("poetry run mypy src", .tests),
            ("bundle exec rspec spec/models", .tests),
            ("npx eslint .", .tests),
            ("npx tsc --noEmit", .tests),
            ("tsc -p .", .build),
            ("pytest -x", .tests),
            ("vitest run", .tests),
            ("ruff check .", .tests),
            ("prettier --write .", .writingCode),
            ("gofmt -l .", .writingCode),
            ("swiftformat .", .writingCode),
            ("cmake --build build -j", .build),
            ("ctest --output-on-failure", .tests),
            ("bazel test //...", .tests),
        ])
    }

    func testInstallersAreReadAsInstalls() {
        assertKinds([
            ("npm ci", .install),
            ("pnpm install --frozen-lockfile", .install),
            ("yarn", .install),
            ("pip install -e .", .install),
            ("brew install ripgrep", .install),
            ("cargo add serde", .install),
            ("bundle install", .install),
        ])
    }

    func testVersionControlIsReadBySubcommand() {
        assertKinds([
            ("git push -u origin feat/x", .push),
            ("git add -A && git commit -m 'Fix it'", .commit),
            ("gh pr create --fill", .pullRequest),
            ("gh pr view 870", .github),
            ("gh run watch", .github),
            ("git log --oneline -5", .repoHistory),
            ("git grep -n statusOf", .searchingCode),
        ])
    }

    func testEverydayToolsGetTheirScenes() {
        assertKinds([
            ("rg -n 'statusOf' macos", .searchingCode),
            ("fd Package.swift", .searchingCode),
            ("find . -name '*.go'", .searchingCode),
            ("sed -n '1,80p' main.go", .readingCode),
            ("cat README.md", .readingCode),
            ("ls -la", .readingCode),
            ("sed -i 's/a/b/' x.go", .writingCode),
            ("cat > notes.md <<'EOF'\ngo test ./...\ngit push\nEOF", .writingCode),
            ("curl -s https://example.com/api", .http),
            ("psql \"$DATABASE_URL\" -c 'select 1'", .database),
            ("sqlite3 app.db .tables", .database),
            ("./scripts/release.sh", .terminal),
            ("echo hi", .terminal),
        ])
    }

    func testTheMostTellingCommandInAChainWins() {
        assertKinds([
            ("cd server && go test ./... 2>&1 | tail -20", .tests),
            ("go build ./... && go test ./...", .tests),
            ("go test ./... | grep FAIL", .tests),
            ("cd macos && rg -n foo Sources | head", .searchingCode),
            ("git status && git diff --stat", .repoHistory),
            ("go test ./... && git commit -am wip && git push", .push),
            ("for f in *.go; do gofmt -l \"$f\"; done", .writingCode),
            ("until curl -sf http://localhost:8000/health; do sleep 1; done", .http),
            ("rg -l foo | xargs sed -i 's/foo/bar/'", .writingCode),
            ("FOO=1 timeout 120 go test ./...", .tests),
            ("sudo -u postgres psql", .database),
            ("nix develop -c make test", .tests),
        ])
    }

    /// Codex runs every command through `bash -lc '…'`; Antigravity's `run_command` sends `CommandLine`.
    func testHarnessShellWrappersAreLookedThrough() {
        assertKinds([
            ("bash -lc 'rg -n statusOf macos'", .searchingCode),
            ("/bin/bash -lc \"cd server && go test ./internal/runner\"", .tests),
            ("/bin/zsh -lc 'make lint'", .tests),
            ("sh -c 'npm ci'", .install),
        ])
        XCTAssertEqual(status("bash -lc 'go test ./...'", tool: "exec_command", key: "cmd").kind, .tests)
        XCTAssertEqual(status("rg -n statusOf", tool: "run_command", key: "CommandLine").kind, .searchingCode)
        XCTAssertEqual(
            ChatTurnActivity.targetOf(tool: "Bash", input: .object(["command": .string("bash -lc 'make test'")])),
            "make test"
        )
    }

    func testCommandsRunInAnotherMachineShowTheMachine() {
        assertKinds([
            ("mac make -C macos mac-test", .machine),
            ("mac --pull macos/.build/test-results.xml xcodebuild test", .machine),
            ("mac --no-sync --screenshot shot.png", .machine),
            ("mac open build/MyApp.app && sleep 3 && mac --no-sync --screenshot shot.png", .machine),
            ("docker compose up -d postgres", .machine),
            ("docker build -t app .", .machine),
            ("docker exec -it db psql -U vesper", .machine),
            ("docker run --rm -v \"$PWD\":/src -w /src golang:1.23 go test ./...", .machine),
            ("kubectl get pods", .machine),
            ("ssh build-box 'make test'", .machine),
            ("vagrant up", .machine),
            ("limactl start default", .machine),
        ])
        // The phrase says what runs inside.
        XCTAssertEqual(status("mac swift test --package-path macos").phrase, "running tests in the macOS VM")
        XCTAssertEqual(status("docker run --rm -w /src golang:1.23 go test ./...").phrase, "running tests in a container")
        XCTAssertEqual(status("docker exec -it db psql -U vesper").phrase, "querying the database in a container")
        XCTAssertEqual(status("ssh -p 2222 build-box make test").phrase, "running tests on another machine")
        XCTAssertEqual(status("mac --no-sync --screenshot shot.png").phrase, "taking a screenshot of the macOS VM")
    }

    func testVesperRunnerCommandsKeepTheirScenes() {
        assertKinds([
            ("cp chart.png .vesper-run/outbox/chart.png", .image),
            ("screenshot http://localhost:3000 -o shot.png", .webPage),
        ])
    }
}
