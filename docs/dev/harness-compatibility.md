# Harness compatibility

People should be able to switch harnesses without losing their work or learning a different Vesper workflow. This standard applies to every contributor, including coding agents and delegated tasks.

## Where behavior belongs

| Decision | Source |
| --- | --- |
| Which harnesses Vesper supports | [`agentdef::HARNESSES`](../../rust/crates/vesper-harness/src/agentdef/mod.rs) lists Claude Code, Codex, Antigravity and Local. |
| Which adapter handles a turn | [The registry](../../rust/crates/vesper-harness/src/registry.rs) resolves the wire name. Adapters handle CLI invocation, session details and provider event formats. |
| What the harness can do | [`caps_of`](../../rust/crates/vesper-harness/src/agentdef/enforce.rs) describes runner capabilities. Use the server's catalog and exposed capabilities in clients. Preserve server authorization and approval checks. |
| What the person sees | Keep shared actions, progress, cancellation, retry and recovery in the common service or client. Follow the [desktop standard](../../rust/vesper-gpui/DESIGN.md). |

Prefer a shared implementation, such as a Vesper tool or a normalized event, over a separate path per provider. A harness name is appropriate for identity, branding, credentials and protocol translation. It must not decide whether a common feature is offered.

## When capabilities differ

- Use the advertised capability and test the available and unavailable states. A missing capability is no basis for granting access.
- Preserve the draft, attachments and selected harness. If a safe fallback exists, make its effect clear. Otherwise explain what is unavailable and how to proceed. Never silently switch providers or discard input.
- For example, two harnesses can expose the same model ID. Resolve it within the selected harness. Offer only the listed reasoning efforts and omit the field when none is selected. On retry, preserve the original choices even if the next draft uses a different model.

## Proving a change

Add regression coverage for each affected workflow, including failure and recovery. Use the existing [adapter conformance suite](../../rust/crates/vesper-harness/tests/conformance.rs) for adapter behavior. The [shared chat fixture](../../protocol/chat-harnesses.json) supplies synthetic, deliberately overlapping model IDs for [model selection](../../rust/vesper-gpui/src/shell/composer/models.rs) and [multipart delivery](../../rust/vesper-gpui/src/live/delivery_tests.rs). Its model names and efforts are test inputs. The live catalog remains authoritative.

When adding a harness, update the registry, capability declarations, conformance cases and fixture together. The registry test rejects missing, duplicate and obsolete fixture entries.

Run the relevant checks from the repository root.

```sh
make lint-vendor-agnostic
cargo test --locked --manifest-path rust/Cargo.toml -p vesper-harness --lib registry::tests
cargo test --locked --manifest-path rust/Cargo.toml -p vesper-harness --test conformance
cargo test --locked --manifest-path rust/vesper-gpui/Cargo.toml --features snapshots harness
```

The diff lint catches common name comparisons and dependencies on provider-specific tools in shared code, including GPUI. It cannot establish behavioral parity. In the PR, report the harnesses exercised, observed behavior, fallbacks and remaining gaps. Distinguish fixture and loopback tests from live provider runs. These checks need no provider credentials.
