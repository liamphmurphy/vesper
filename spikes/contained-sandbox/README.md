# Spike: contained host sandbox on nono

Evidence for the ADR. Not built by the workspace.

- `probe/`: standalone nono 0.83 probe. `info` (kernel support), `apply`
  (fail-closed check), `proxy` (nono-proxy domain filtering as a library),
  `e2e` (proxy in the parent, a helper applies the sandbox and execs a child
  that tries allowed and denied access). With `PROBE_HELPER` set, `e2e` uses
  the branch's real `vesper-sandbox-exec` and a Vesper `ContainedPolicy`.
- `lab/`: boots Alpine's `linux-virt` kernel (Landlock built in) under QEMU
  inside Docker and runs `e2e` both ways. Vesper's microVM kernel has no
  Landlock (`deploy/microvm/kernel.fragment.config`), so this is how it was
  tested from an agent run. Build context: this `lab/` as `lab/`, `probe/`
  as `probe/`, the repo's `rust/` and `protocol/rich_blocks_skill.md`.
- `lab/results-landlock-v10.txt`: the run the findings come from.
