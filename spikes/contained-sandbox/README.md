# Spike and lab: contained host sandbox

Evidence for the ADR (Knowledge: Architecture/Contained host backend:
kernel-sandboxed host turns). Not built by the workspace.

- `probe/`: the original standalone nono 0.83 probe (`info`, `apply`,
  `proxy`, `e2e`). Kept for the record; the shipped code no longer uses
  `nono-proxy`.
- `lab/`: boots Alpine's `linux-virt` kernel (Landlock built in) under QEMU
  inside Docker and runs `vesper-node`'s `contained_lab` example through the
  real path: `ContainedSession` (in-house proxy + Unix-socket bridge),
  `contained::wrap_argv` (bubblewrap) and the `vesper-contained-exec`
  sidecar (Landlock + seccomp). Vesper's microVM kernel has no Landlock
  (`deploy/microvm/kernel.fragment.config`), so this is how Linux is tested
  from an agent run. Build context: this `lab/` as `lab/` (its `Dockerfile`
  at the root), the repo's `rust/` (without `target/` dirs) and `protocol/`;
  `docker build` then `docker run` and read the log.
- `lab/results-contained-bwrap-landlock.txt`: the implementation's run
  (17/17). `lab/results-landlock-v10.txt`: the spike's Landlock-only run,
  showing the three holes bubblewrap closes.
