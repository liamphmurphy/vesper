"""Check the Instant+ sample matrix and recompute the report without using a model."""
import csv
from pathlib import Path
from statistics import median
import sys

from plus import MODELS, trials


def load(directory):
    rows = []
    for group in ("main", "quick", "repeat", "abandon"):
        with (directory / f"{group}.csv").open() as f:
            records = list(csv.DictReader(f))
        expected = []
        for name, mode, scenario, lead, n in trials(group):
            for turn in (range(1, n + 1) if n else [0]):
                expected.append((name, *MODELS[name], mode, scenario,
                                 str(lead if mode != "stream" else 0), str(turn)))
        fields = "harness model effort mode scenario lead_ms turn".split()
        assert [tuple(row[k] for k in fields) for row in records] == expected, group
        for row in records:
            assert row["status"] in ("ok", "failed", "blocked", "abandoned")
            if row["status"] == "ok":
                assert 0 < int(row["call_ms"]) <= int(row["word_ms"]) <= int(row["saved_ms"])
                assert int(row["chunks"]) > 0
                if row["acp_word_ms"]:
                    assert int(row["acp_word_ms"]) <= int(row["word_ms"])
                    assert row["acp_chunks"] == row["chunks"]
            else:
                assert row["word_ms"] == ""
            if row["status"] == "abandoned":
                assert row["prime_ms"] and row["turn"] == "0"
            rows.append(row)
    return rows


def latency(rows, limit):
    values = [int(r["word_ms"]) for r in rows if r["status"] == "ok"]
    hits = sum(ms < limit for ms in values)
    return f"{median(values) if values else '-'}ms ({hits}/{len(rows)})"


def describe(rows):
    for name in (*MODELS, "all"):
        group = [r for r in rows if name == "all" or r["harness"] == name]
        for mode, lead in [("stream", "0"), ("ready", "3000"), ("plus", "3000"),
                           ("ready", "500"), ("plus", "500")]:
            subset = [r for r in group if r["mode"] == mode and r["lead_ms"] == lead]
            first = [r for r in subset if r["turn"] == "1"]
            follow = [r for r in subset if r["turn"] != "1"]
            print(name, mode, lead, "first", latency(first, 1500),
                  "follow", latency(follow, 750) if follow else "-")
        if name == "all":
            continue
        primes = [r for r in group if r["prime_ms"]]
        for r in primes:
            if r["status"] == "abandoned":
                print(name, "abandoned", {k: v for k, v in r.items() if k.startswith("prime_")})
        for key in ("prime_ms", "ready_ms", "prime_input", "prime_cached", "prime_output", "prime_usd"):
            vals = [float(r[key]) for r in primes if r[key]]
            if vals:
                print(name, key, median(vals), "n", len(vals))
    acp = [r for r in rows if r["acp_word_ms"]]
    for key in ("open_ms", "config_ms"):
        times = [int(r[key]) for r in rows if r["harness"] == "antigravity" and r[key]]
        if times:
            print("ACP", key, median(times), "n", len(times))
    if not acp:
        return
    print("ACP", len(acp), "turns", median(int(r["acp_chunks"]) for r in acp), "chunks")
    for end, start in [("acp_text_ms", "call_ms"), ("delta_ms", "acp_text_ms"),
                       ("word_ms", "acp_word_ms"), ("acp_last_ms", "acp_text_ms")]:
        values = [int(r[end]) - int(r[start]) for r in acp]
        print(end, "minus", start, "median", median(values), "range", min(values), max(values))


def describe_apple(path):
    with path.open() as f:
        rows = list(csv.DictReader(f))
    assert len(rows) == 8
    valid = [r for r in rows if r["status"] == "ok"]
    for flag in ("false", "true"):
        words = [int(r["word_ms"]) for r in valid if r["prewarm"] == flag]
        print("Apple native prewarm", flag, "word_ms", median(words) if words else "-", "n", len(words))
    if valid:
        print("Apple native complete minus word_ms",
              median(int(r["complete_ms"]) - int(r["word_ms"]) for r in valid))


if __name__ == "__main__":
    directory = Path(sys.argv[1]) if len(sys.argv) == 2 else Path(__file__).with_name("plus")
    describe(load(directory))
    if (directory / "apple.csv").exists():
        describe_apple(directory / "apple.csv")
