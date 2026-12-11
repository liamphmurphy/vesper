#!/usr/bin/env python3
"""Check that the Rust crates' SQL matches the Postgres schema.

Every SQL string literal in rust/crates and rust/bins (outside tests) is
PREPAREd against a migrated database, which resolves every table, column and
function without running anything. A query naming something the migrations
don't create fails here instead of as a 500 in production ("column c.chat_id
does not exist").

    scripts/check-rust-sql.py DATABASE_URL     # a database migrated to head

`make check-rust-sql` creates and migrates a scratch database on
TEST_DATABASE_URL's server first. format!() templates are checked when every
placeholder is a string constant from the same file (e.g. a column list);
templates with runtime values are skipped, so check those by hand.
"""
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCES = [ROOT / "rust/crates", ROOT / "rust/bins"]

# SQL here runs against other databases, not Vesper's Postgres.
NOT_POSTGRES = {
    "rust/crates/vesper-customapps/src/customapps/sqlite.rs": "custom apps' SQLite",
    "rust/crates/vesper-customapps/src/customapps/sqlite_guard.rs": "custom apps' SQLite",
    "rust/crates/vesper-customapps/src/customapps/service.rs": "custom apps' SQLite examples",
    "rust/crates/vesper-customapps/src/dbstudio/service.rs": "DB Studio's user databases",
    "rust/crates/vesper-comms/src/msgbridge/bridge.rs": "Messages' chat.db (SQLite)",
    "rust/crates/vesper-comms/src/mail/imap.rs": "IMAP commands",
}

SQL_START = re.compile(r"^\s*(WITH|SELECT|INSERT|UPDATE|DELETE)\b", re.I | re.S)
UNDEFINED = re.compile(r"does not exist|is ambiguous")
ESCAPES = {"n": "\n", "t": "\t", "r": "\r", '"': '"', "\\": "\\", "'": "'", "0": "\0"}


def literals(src):
    """Yields (text, offset) for each string literal before the first #[cfg(test)]."""
    cut = src.find("#[cfg(test)]")
    if cut >= 0:
        src = src[:cut]
    i, n = 0, len(src)
    while i < n:
        c = src[i]
        if src.startswith("//", i):
            j = src.find("\n", i)
            i = n if j < 0 else j
            continue
        if c == "'":
            m = re.match(r"'(\\.|[^\\'])'", src[i:])
            i += len(m.group(0)) if m else 1
            continue
        m = re.match(r'r(#*)"', src[i:])
        if m and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")):
            hashes = m.group(1)
            start = i + len(m.group(0))
            end = src.find('"' + hashes, start)
            if end < 0:
                return
            yield src[start:end], i
            i = end + 1 + len(hashes)
            continue
        if c == '"':
            j, out = i + 1, []
            while j < n and src[j] != '"':
                if src[j] == "\\" and j + 1 < n:
                    nx = src[j + 1]
                    if nx == "\n":  # line continuation drops leading whitespace
                        j += 2
                        while j < n and src[j] in " \t\n":
                            j += 1
                        continue
                    out.append(ESCAPES.get(nx, nx))
                    j += 2
                    continue
                out.append(src[j])
                j += 1
            yield "".join(out), i
            i = j + 1
            continue
        i += 1


CONST_DEF = re.compile(r"\bconst\s+([A-Z][A-Z0-9_]*)\s*:\s*&(?:'static\s+)?str\s*=\s*$")
PLACEHOLDER = re.compile(r"\{([^{}]*)\}")


def expand(text, consts):
    """Fills a format!() template's {CONST} placeholders from the file's string
    constants (e.g. a shared column list); None if any other placeholder is left."""
    t = text.replace("{{", "\0").replace("}}", "\1")
    missing = False

    def sub(m):
        nonlocal missing
        if m.group(1) in consts:
            return consts[m.group(1)]
        missing = True
        return ""

    t = PLACEHOLDER.sub(sub, t)
    return None if missing else t.replace("\0", "{").replace("\1", "}")


def statements():
    for base in SOURCES:
        for path in sorted(base.rglob("*.rs")):
            rel = path.relative_to(ROOT).as_posix()
            if (
                "/target/" in rel
                or "/tests/" in rel
                or rel.startswith("rust/crates/client/")
                or rel.endswith("_tests.rs")
                or rel.endswith("/tests.rs")
            ):
                continue
            if rel in NOT_POSTGRES:
                continue
            src = path.read_text(encoding="utf-8", errors="replace")
            lits = list(literals(src))
            consts = {}
            for text, at in lits:
                m = CONST_DEF.search(src[max(0, at - 200) : at])
                if m and "{" not in text:
                    consts[m.group(1)] = text
            for text, at in lits:
                if not SQL_START.match(text):
                    continue
                if "{" in text:
                    # A format!() template: check it only when every
                    # placeholder is a constant from this file.
                    text = expand(text, consts)
                    if text is None:
                        continue
                yield rel, src.count("\n", 0, at) + 1, text


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    db, psql = sys.argv[1], os.environ.get("PSQL", "psql")
    checked, bad = 0, []
    for k, (rel, line, sql) in enumerate(statements()):
        checked += 1
        stmt = f"PREPARE vesper_check_{k} AS {sql.rstrip().rstrip(';')};"
        r = subprocess.run(
            [psql, db, "-X", "-q", "-v", "ON_ERROR_STOP=1", "-c", stmt],
            capture_output=True,
            text=True,
        )
        err = r.stderr.strip()
        if r.returncode and UNDEFINED.search(err):
            bad.append(f"{rel}:{line}: {err.splitlines()[0]}")
    for b in bad:
        print(b)
    print(f"checked {checked} SQL literals, {len(bad)} reference something the schema lacks")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
