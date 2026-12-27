# Developer notes

Background for people and agents working on Vesper itself. None of this is
needed to run it; start with the [README](../../README.md) and the
[guide](../guide.md) for that.

- [native-mac-app.md](native-mac-app.md): the native Swift macOS app, how it
  supervises `vesper app`, and how to build and test it.
- [microvm-architecture.md](microvm-architecture.md): architecture, security
  gates, single-DMG packaging, and bare-metal macOS build-out plan for the
  `microvm` runner backend.
- [test-environments.md](test-environments.md) and [playgrounds.md](playgrounds.md):
  ADRs for per-turn test environments and live playground previews.
- [auto-approval-mode.md](auto-approval-mode.md): architecture spec for
  cross-harness `auto` tool approval mode on `host` and `contained` chats
  (deterministic gate, warm classifier sessions, and escalation UX).

The visual design references live in [../design-system/](../design-system/).
