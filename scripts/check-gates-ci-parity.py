#!/usr/bin/env python3
"""Transition shim delegating to `rust/xtask check-gates-parity`.

Kept solely while base-branch `.vesper/gates.yaml` invokes
`python3 scripts/check-gates-ci-parity.py`; remove once `.vesper/gates.yaml`
on `main` invokes `make lint-gates-parity`.
"""
import os, subprocess, sys
from pathlib import Path

root = Path(__file__).resolve().parent.parent
env = os.environ.copy()
env.setdefault("CARGO_TARGET_DIR", os.path.join(env.get("TMPDIR", "/tmp"), "vesper-xtask-target"))
sys.exit(subprocess.call(
    ["cargo", "run", "-q", "--manifest-path", str(root / "rust/Cargo.toml"), "-p", "xtask", "--", "check-gates-parity"],
    env=env,
))
