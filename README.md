<div align="center">
  <img src="assets/logo.svg" width="80" height="80" alt="" />
  <h1>Vesper</h1>
  <p><strong>A native desktop workspace for AI chat, notes, apps, and code.</strong></p>
  <p>
    <a href="#get-started">Get started</a> ·
    <a href="#chat">Chat</a> ·
    <a href="#knowledge-and-apps">Knowledge</a> ·
    <a href="#custom-apps">Custom Apps</a> ·
    <a href="#coding-and-review">Coding</a> ·
    <a href="#goals-and-workflows">Automation</a> ·
    <a href="#development">Development</a>
  </p>
</div>

Vesper lets you switch between **Claude Code**, **Codex**, **Antigravity**, and **local models** in the same chat. Your personas, memory, notes, and apps stay in your workspace when you change models.

The desktop is built in **Rust with GPUI**. The Mac app bundles its own server, database, and agent runner. Open **Home** to start a chat, pick up a project, or see which decisions are waiting for you.

![Home with a chat composer, two requests for review, today's calendar, and a link back to the Release health chat](docs/images/hero.png)

*Screenshots show the shared GPUI desktop captured on Linux with sample data. Model names and performance figures are illustrative. Mac window controls and shortcuts differ.*

## Get started

The Mac release requires **Apple Silicon and macOS 26 or later**. You can run it without Docker Desktop or a separate database server.

1. Download `Vesper-arm64.dmg` from [GitHub Releases](https://github.com/liamphmurphy/Vesper/releases), open it, and drag **Vesper** into **Applications**.
2. Open Vesper while online. The first launch downloads the Linux image used to run agents in isolated virtual machines.
3. In **Connect a model**, choose a provider, verify your sign-in or credential, and select a persona for your first chat. To use a local provider such as Ollama or MLX, open **Settings → Local & Offline Models**.

### Other clients

- **[Linux desktop](docs/dev/linux-desktop.md)** is a Wayland preview. Build it from source to connect to a server or run a local workspace.
- **[iPhone companion](ios/README.md)** pairs with your Mac for chat, approvals, and quick capture.
- **[Terminal client](rust/vesper-tui/)** runs on macOS and Linux. From the repository root, run `cargo install --path rust/vesper-tui`, then `vesper-tui login --url <server-url>` and `vesper-tui`.

## Chat

A **persona** is an assistant you configure with instructions, a default model, and tool permissions. A **Space** groups related chats, repositories, and project instructions. For example, give a release reviewer access to the project repository and ask it to compare the latest build with your launch checklist.

![A Space chat comparing seven days of cold launch times with a 1.5 second target, with controls to inspect the data or export the chart](docs/images/chat.png)

- **Choose a model** in the composer or leave it on **Auto**. The picker shows the reasoning options each model supports. Type `@` to bring in a persona or attach context, and `/` to find commands and skills.
- **Follow the work** in the live log. Queue a follow-up, steer the current turn when supported, ask an aside, or interrupt. Expand the summary above a finished reply to inspect its steps.
- **Return to a result** from the chat outline or pin it to the Space overview. Replies can include charts with inspectable data, diagrams, code diffs, citations, and interactive previews.

<details>
<summary>See the model picker and a live subagent run</summary>

![Model picker showing choices from several providers and the reasoning effort for the selected model](docs/images/switch-harness.png)

A persona can send explorers to read code and helpers to make changes or run tests. Expand **Agents** to see what each one is doing and which tasks are queued.

![Expanded activity log with four subagents, their tasks, model tiers, and progress](docs/images/subagents.png)

</details>

## Knowledge and apps

Turn a chat result into a **Knowledge** page that you can edit and link to later. Write Markdown beside a live preview, follow backlinks, compare versions, and set how personas can work on each page. Allow direct edits, require suggestions, or pause edits altogether.

![Knowledge in split view with Markdown on the left and a rendered launch checklist, benchmark table, and linked notes on the right](docs/images/knowledge.png)

Open a second tab with **⌘T** or split the workspace with **⌘D** on Mac. Use **⌘K** to search across the workspace.

- **Slides, Designs, Sheets, and Canvas** let you work on a presentation, a mockup, a spreadsheet, or a draft alongside a conversation.
- **Library** collects files, saved links, and generated media. Open a PDF, highlight a passage, or return to the chat that produced a file.
- **Mission Control** gathers requests that need your attention, including proposed Knowledge edits and GitHub pushes. Open it with **⌘0** on Mac.

## Custom Apps

A chart in a reply answers a question about today’s build. A **Custom App** can save each new result and update the chart over time. Try asking a persona to build one in chat.

> Build a release tracker with one row per build. Save the platform, date, and cold launch time. Plot the last seven days and flag anything over 1.5 seconds.

On Mac, open the app from **Home**. Use the inspector to start a related chat, browse source files, inspect tools, and set individual permissions to **Allow**, **Ask**, or **Deny**.

Custom Apps can use React and TypeScript with a private SQLite database. The [starter templates](rust/crates/vesper-customapps/src/customapps/starters.rs) show how to query it and ask a persona for help through `@vesper/bridge`. An app can also expose tools through the Model Context Protocol (MCP) and scope them to its own chats.

## Coding and review

Attach a GitHub repository to a chat and ask a coding persona to reproduce a bug, make a change on a branch, and run the relevant tests. Open **Branch** beside the conversation to inspect the diff while the work is in progress.

![A roadmap review in chat with the Branch panel showing a Rust diff for global search](docs/images/branch.png)

Configure pull request checks for a Space or persona. When a push needs approval, review the proposed branch and changes before publishing. For an existing pull request, **PR Workbench** brings the diff, checks, review threads, and merge controls together.

## Goals and workflows

Set a **Goal** when you want a persona to work across multiple turns toward a measurable result. Review the success criteria and budget before you start. Follow progress in the chat inspector and see how an independent verifier assesses the work.

Use a **Workflow** when you want to repeat the same steps. In this example, a persona reviews changes, a person approves or rejects the result, and the final step posts a summary to chat. Publish a version to run on demand or on a schedule.

![Release readiness workflow connecting a request, read-only review, human approval, and chat output](docs/images/workflows.png)

## Where your work runs

The Mac app uses a Swift helper, **VesperHost**, for Apple services and to supervise the local Rust server. The server stores workspace data in PostgreSQL 17 and local files under `~/Library/Application Support/vesper-desktop` by default. The default Mac runner uses [Apple Virtualization microVMs](docs/dev/microvm-architecture.md).

Choosing a cloud model sends your prompt and relevant context to its provider. You can restrict a Space or persona to **local models**. If no local model is available, those requests pause. Use **Settings → Memory** to review saved memories and **Settings → Connectors & Plugins** to manage integrations.

For a self-hosted setup, `vesper serve` manages workspace state and `vesper runner` connects over Node Link to execute turns. See the [bare metal and NixOS guide](docs/deploy/bare-metal-nixos.md) or [Kubernetes and Helm guide](docs/deploy/kubernetes.md).

## Development

To try the desktop on an Apple Silicon Mac without installing it, use Xcode 26 and rustup. The repository [pins the Rust toolchain](rust-toolchain.toml).

```sh
git clone https://github.com/liamphmurphy/Vesper.git
cd Vesper
cargo run --locked --manifest-path rust/vesper-gpui/Cargo.toml
```

The [standalone GPUI build](rust/vesper-gpui/README.md) starts with sample data and can connect to an existing server. Its profile is separate from the installed Mac app.

For the full Mac bundle, install Nix for PostgreSQL and have Docker available to build missing or stale guest images. **`make mac-app` installs or replaces `/Applications/Vesper.app`.** See [Mac builds and signing](macos/README.md) and [upgrade and recovery](docs/dev/native-mac-app.md) before replacing an existing installation.

| Task | Command from the repository root |
| --- | --- |
| Start the development API, replacing any listener on port 8000 by default | `make dev` |
| Test the Mac helper and GPUI desktop | `make test-mac` |
| Test the Rust workspace | `make test-rust` |
| Check harness compatibility and desktop conventions | `make lint-vendor-agnostic lint-gpui` |

See the [contributor instructions](AGENTS.md), [harness compatibility standard](docs/dev/harness-compatibility.md), and [desktop design standard](rust/vesper-gpui/DESIGN.md). [Report an issue](https://github.com/liamphmurphy/Vesper/issues) if something doesn’t work as expected.
