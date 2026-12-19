"""Run only with explicit live logins and a disposable TEST_DATABASE_URL."""
import csv
import json
import os
from pathlib import Path
import subprocess
import sys

MODELS = {
    "claude-code": ("haiku", "low"),
    "codex": ("gpt-6-luna", "low"),
    "antigravity": ("gemini-4-hydrogen", "low"),
    "local": ("apple-foundation-default", ""),
}
TEST = "golden_spine_tests::instant::instant_live"
USAGE = "input output cached usd source".split()
FIELDS = (
    "harness model effort mode scenario lead_ms turn status open_ms config_ms prime_ms ready_ms".split()
    + ["prime_" + key for key in USAGE]
    + "call_ms acp_thought_ms acp_text_ms acp_word_ms acp_last_ms acp_chunks delta_ms word_ms saved_ms chunks".split()
    + USAGE
)


def trials(group):
    # Reverse the order for the second scenario to reduce ordering effects.
    for scenario in ("cafe", "books"):
        modes, lead, turns = {
            "main": (["stream", "ready", "plus"], 3000, 4),
            "repeat": (["plus", "ready"], 3000, 1),
            "quick": (["ready", "plus"], 500, 1),
            "abandon": (["abandon"], 0, 0),
        }[group]
        if scenario == "books":
            if not turns:
                return
            modes.reverse()
        for i, mode in enumerate(modes):
            harnesses = list(MODELS)
            for harness in harnesses[i:] + harnesses[:i]:
                yield harness, mode, scenario, lead, turns


def run(binary, harness, mode, scenario, lead, turns):
    model, effort = MODELS[harness]
    env = dict(os.environ, SPIKE_MODE=mode, SPIKE_CASES=scenario,
               SPIKE_HARNESS=harness, SPIKE_MODEL=model, SPIKE_EFFORT=effort,
               SPIKE_LEAD_MS=str(lead), SPIKE_TURNS=str(turns or 1))
    if harness != "local":
        env.pop("SPIKE_LOCAL_PORT", None)
    result = subprocess.run([binary, TEST, "--ignored", "--exact", "--nocapture"],
                            capture_output=True, env=env, text=True, timeout=150)
    setup = {}
    samples = []
    for line in result.stdout.splitlines():
        if line.startswith("PREP "):
            setup = json.loads(line[5:])
            usage = setup.pop("usage") or {}
            setup.update({"prime_" + k: v for k, v in usage.items()})
        if line.startswith("SPIKE "):
            data = json.loads(line[6:])
            assert data["seq"] == len(samples) + 1
            probe = data["probe"]
            usage = probe.pop("usage")
            samples.append(dict(word_ms=data["word_ms"], saved_ms=data["saved_ms"],
                                chunks=data["chunks"], **probe, **usage))
    base = dict(harness=harness, model=model, effort=effort, mode=mode, scenario=scenario,
                lead_ms=0 if mode == "stream" else lead)
    if result.returncode:
        print(result.stderr[-650:], file=sys.stderr)
    else:
        assert "1 passed" in result.stdout and len(samples) == turns
        assert setup or mode == "stream"
    print(harness, mode, scenario, setup.get("ready_ms"), [x["word_ms"] for x in samples], flush=True)
    if not turns:
        yield {**base, **setup, "turn": 0, "status": "failed" if result.returncode else "abandoned"}
    for i in range(turns):
        row = {**base, "turn": i + 1}
        if i == 0:
            row.update(setup)
        if i < len(samples):
            yield dict(row, status="ok", **samples[i])
        else:
            yield dict(row, status="failed" if i == len(samples) else "blocked")


def main():
    binary, group, output = sys.argv[1:]
    if not os.environ.get("TEST_DATABASE_URL") or not os.environ.get("SPIKE_LOCAL_PORT"):
        sys.exit("Set TEST_DATABASE_URL and SPIKE_LOCAL_PORT before running live trials")
    with Path(output).open("x", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=FIELDS, lineterminator="\n")
        writer.writeheader()
        for trial in trials(group):
            writer.writerows(run(binary, *trial))
            f.flush()


if __name__ == "__main__":
    main()
