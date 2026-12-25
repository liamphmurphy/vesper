"""Run GPUI against a throwaway, authenticated Vesper server on loopback."""
from contextlib import contextmanager
from http.client import HTTPConnection
from http.cookies import SimpleCookie
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import urlencode
import json
import os
import secrets
import socket
import subprocess as sp
import time
import argparse

HERE = Path(__file__).resolve().parent
BIN = HERE.parent / "target/debug"


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


@contextmanager
def database(root, env):
    password = secrets.token_hex(24)
    pw = root / "pw"
    pw.write_text(password)
    data = root / "db"
    sp.run(["initdb", "-D", data, "-U", "vesper", "--no-locale", "-E", "UTF8",
            "-A", "scram-sha-256", "--pwfile", pw], check=True, env=env, stdout=sp.DEVNULL)
    pw.unlink()
    pg = ["pg_ctl", "-D", data, "-w"]
    p = port()
    sp.run(pg + ["-l", root / "postgres.log", "-o", f"-p {p} -h 127.0.0.1 -k ''", "start"],
           env=env, check=True, stdout=sp.DEVNULL)
    try:
        yield f"postgres://vesper:{password}@127.0.0.1:{p}/postgres?sslmode=disable"
    finally:
        sp.run(pg + ["-m", "fast", "stop"], env=env, check=True, stdout=sp.DEVNULL)


class Demo:
    def __init__(self):
        self.port = port()
        self.cookie = None

    def request(self, path, data=None):
        conn = HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            headers = {"Content-Type": "application/json"}
            if self.cookie:
                headers["Cookie"] = "vesper_session=" + self.cookie
            conn.request("GET" if data is None else "POST", "/api/v1/" + path,
                         None if data is None else json.dumps(data), headers)
            res = conn.getresponse()
            return res.status, res.getheader("Set-Cookie"), res.read()
        finally:
            conn.close()

    def api(self, path, data=None):
        status, _, body = self.request(path, data)
        if not 200 <= status < 300:
            raise RuntimeError(f"{path.split('?')[0]} failed with HTTP {status}")
        return json.loads(body)

    def verify_login(self):
        # Drive the browser half using only this disposable server's cookie.
        with sp.Popen([HERE / "target/debug/vesper-gpui", "--auth-check", str(self.port)],
                      cwd=HERE, stdout=sp.PIPE, text=True) as app:
            try:
                code = next(line.split()[1] for line in app.stdout if line.startswith("test-verification "))
                assert code.replace("-", "").replace("_", "").isalnum()
                path = "/auth/cli/" + code
                conn = HTTPConnection("127.0.0.1", self.port, timeout=10)
                headers = {"Cookie": "vesper_session=" + self.cookie}
                conn.request("GET", path, headers=headers)
                page = conn.getresponse().read().decode()
                csrf = page.split('name="csrf" value="')[1].split('"')[0]
                headers["Content-Type"] = "application/x-www-form-urlencoded"
                conn.request("POST", path + "/approve", urlencode({"csrf": csrf}), headers)
                assert b"Approved" in conn.getresponse().read()
                conn.close()
                if app.wait(timeout=28):
                    raise RuntimeError("GPUI sign-in failed")
                print("Browser-link approval, device authentication and draft isolation passed.")
            finally:
                if app.poll() is None:
                    app.kill()

    def login(self, env, root):
        for _ in range(200):
            try:
                if self.request("chat-spaces")[0] == 401:
                    break
            except OSError:
                pass
            time.sleep(.1)
        else:
            raise RuntimeError("Expected a loopback server requiring sign-in")
        code = sp.check_output([BIN / "vesper", "sign-in-link", "-code"],
                               env=env, cwd=root, text=True).strip()
        status, header, _ = self.request("sign-in?" + urlencode({"code": code}))
        if status != 303 or not header:
            raise RuntimeError("Could not redeem sign-in code")
        self.cookie = SimpleCookie(header)["vesper_session"].value
        persona = self.api("personas", {"name": "Nova", "code_mode": False,
                                        "suggest_followups": False, "capabilities": {
                                            "personas": True, "images": False, "code": False}})
        self.api("chat-spaces", {"name": "Desktop Lab", "persona_id": persona["id"]})
        print("Anonymous request rejected. Authenticated space created.", flush=True)


@contextmanager
def server(**harness):
    with TemporaryDirectory(prefix="gpui-", dir="/tmp") as name:
        root = Path(name)
        env = dict(HOME=name, PATH=os.environ["PATH"], LANG="en_US.UTF-8", TMPDIR=name)
        with database(root, env) as db:
            demo = Demo()
            addr = f"127.0.0.1:{demo.port}"
            url = "http://" + addr
            env.update(DATABASE_URL=db, PUBLIC_URL=url, API_ADDR=addr, RUNNER_BACKEND="fake",
                       RUNNER_MCP_URL=url + "/mcp", RUNNER_DATA_DIR=name + "/runs",
                       BLOB_DIR=name + "/blobs", FAKE_HARNESS_MODE="chat-image",
                       FAKE_HARNESS_STREAM_DELTAS="0")
            env.update(harness)
            for key, tool in [("CLAUDE", "claude"), ("CODEX", "codex"), ("ANTIGRAVITY", "agy")]:
                (root / tool).symlink_to(BIN / "fake-harness")
                env["RUNNER_" + key + "_BIN"] = str(root / tool)
            (root / "paced-claude").write_bytes((HERE / "pace.py").read_bytes())
            (root / "paced-claude").chmod(0o700)
            env["RUNNER_CLAUDE_BIN"] = name + "/paced-claude"
            with (root / "server.log").open("w") as log:
                proc = sp.Popen([BIN / "vesper", "serve"], env=env, cwd=root,
                                stdout=log, stderr=log)
                try:
                    demo.login(env, root)
                    # Available only for seeding the disposable loopback fixtures.
                    demo.fixture_db = db
                    yield demo
                finally:
                    proc.terminate()
                    try:
                        proc.wait(timeout=5)
                    except sp.TimeoutExpired:
                        proc.kill()
                        proc.wait()


def seed_previews(demo):
    sheet = demo.api("sheets", {"title": "Performance", "sheets": [{
        "name": "Launch", "cells": {key: {"raw": value} for key, value in [
            ("A1", "Day"), ("B1", "Seconds"), ("A2", "Mon"), ("B2", "1.9"),
            ("A3", "Tue"), ("B3", "1.6"), ("A4", "Wed"), ("B4", "=B3-0.4")
        ]}
    }]})
    book = sheet["workbook"]["id"]
    chart = demo.api(f"sheets/{book}/charts", {
        "title": "Cold launch", "sheet_name": "Launch", "chart_type": "line",
        "range_a1": "A1:B4", "category_col": "A", "value_cols": ["B"]
    })
    ids = []
    for name, body in [
        ("sheet-range", f"workbook: {book}\nsheet: Launch\nrange: A1:B4"),
        ("sheet-chart", f"workbook: {book}\nchart: {chart['id']}"),
        ("base", "view: table\nlimit: 4"),
    ]:
        title = f"Review {name}"
        page = demo.api("wiki/pages", {"title": title, "path": title,
            "body_md": f"```{name}\n{body}\n```"})
        ids.append(page["id"])
    return ids


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--smoke", action="store_true", help="check approval in a capture build")
    mode.add_argument("--decline", action="store_true", help="check decline in a capture build")
    mode.add_argument("--multi", action="store_true", help="check concurrent chat isolation")
    mode.add_argument("--workflows", action="store_true", help="chat mutations and Spaces lifecycle")
    mode.add_argument("--interrupt", action="store_true", help="exercise queue, steer and stop")
    mode.add_argument("--settle", action="store_true",
                      help="record every frame as a tool-using reply streams and settles")
    mode.add_argument("--destinations",action="store_true",help="exercise connected personal, document and developer tools")
    mode.add_argument("--engineering", action="store_true", help="check engineering and settings against an isolated server")
    mode.add_argument("--pages", action="store_true", help="Home send, Mission sources and Library uploads")
    mode.add_argument("--spaces", action="store_true", help="check task linking, chat moves and cleanup")
    mode.add_argument("--linked-data", action="store_true", help="read Sheet, chart and Base embeds in Knowledge")
    mode.add_argument("--knowledge", action="store_true", help="check Knowledge and an encrypted two-launch session")
    if os.uname().sysname == "Darwin":
        mode.add_argument("--saved-preview", action="store_true", help="verify a saved app in Chat and after relaunch")
    args = parser.parse_args()
    extra = ["--" + key.replace("_", "-") for key, enabled in vars(args).items() if enabled]
    # The settle check answers after an opening line and one tool call.
    harness = dict(FAKE_HARNESS_MODE="chat-read",
                   FAKE_HARNESS_OPENING="Let me pull the release numbers.") if args.settle else {}
    with server(**harness) as demo:
        if args.linked_data:
            extra.extend(seed_previews(demo))
        if args.pages or args.knowledge:
            # A small valid PNG, generated locally without image dependencies.
            import struct
            import zlib
            def chunk(kind, data):
                return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
            png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 64, 64, 8, 2, 0, 0, 0))
            png += chunk(b"IDAT", zlib.compress((b"\0" + b"\x41\x97\xff" * 64) * 64)) + chunk(b"IEND", b"")
            (HERE / "target/hub-sample.png").write_bytes(png)
        if args.knowledge:
            if os.uname().sysname == "Darwin":
                sp.run(["xcrun","swiftc","-parse-as-library","src/shell/hub/library/Reader.swift",
                        "-o","target/debug/VesperReader"], cwd=HERE, check=True)
            # Two distinct vector pages, so paging exercises real PDF rendering.
            objects = [b"<< /Type /Catalog /Pages 2 0 R >>",
                       b"<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>"]
            for n in (5, 6):
                objects.append(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 480 280] "
                               b"/Resources << /Font << /F 7 0 R >> >> /Contents %d 0 R >>" % n)
            for n in (1, 2):
                stream = b"0.18 0.32 0.54 rg BT /F 28 Tf 55 130 Td (Design review - page %d) Tj ET" % n
                objects.append(b"<< /Length %d >>\nstream\n" % len(stream) + stream + b"\nendstream")
            objects.append(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
            pdf = b"%PDF-1.4\n"
            xref = b"xref\n0 8\n0000000000 65535 f \n"
            for i, obj in enumerate(objects,1):
                xref += b"%010d 00000 n \n" % len(pdf)
                pdf += b"%d 0 obj\n" % i + obj + b"\nendobj\n"
            pdf += xref + b"trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF" % len(pdf)
            (HERE / "target/review.pdf").write_bytes(pdf)
            with TemporaryDirectory(prefix="gpui-state-",dir="/tmp") as state:
                user = demo.api("me")["id"]
                demo.api("wiki/pages", {"title":"Release checklist","path":"Release checklist","body_md":"# Release checklist"})
                for step in ("--knowledge", "--relaunch"):
                    sp.run([HERE / "target/debug/vesper-gpui", "--demo", str(demo.port), step, state, user],
                           input=demo.cookie, text=True, cwd=HERE, check=True, timeout=85)
                    files = list(Path(state).glob("*.workspace"))
                    assert len(files)==1
                    raw = files[0].read_bytes()
                    assert b"Unsent draft" not in raw and b"Home draft" not in raw and demo.cookie.encode() not in raw
                pages = demo.api("knowledge/pages")["rows"]
                note = next(p for p in pages if p["title"] == "Design review")
                body = demo.api("knowledge/pages/" + note["id"])["body_md"]
                assert "Recovered note" in body and "Remote addition" in body
                print("Verified encrypted relaunch, unsent chat draft, note recovery and server state.")
            raise SystemExit(0)
        if args.workflows:
            demo.verify_login()
        sp.run([HERE / "target/debug/vesper-gpui", "--demo", str(demo.port), *extra],
               input=demo.cookie, text=True, cwd=HERE, check=True, timeout=100 if extra else None)

        if getattr(args, "saved_preview", False):
            sp.run([HERE / "target/debug/vesper-gpui", "--demo", str(demo.port), "--reopen-preview"],
                   input=demo.cookie, text=True, cwd=HERE, check=True, timeout=40)
        if args.spaces:
            assert [s["name"] for s in demo.api("chat-spaces")["spaces"]] == ["Desktop Lab"]
            assert not demo.api("chats?space=all&persona_id=all")["chats"]
            print("Server confirmed removal of the test chat and temporary space.")
        if args.multi:
            sp.run([HERE / "target/debug/vesper-gpui", "--demo", str(demo.port), "--resume"],
                   input=demo.cookie, text=True, cwd=HERE, check=True, timeout=30)
            chats = demo.api("chats?space=all&persona_id=all")["chats"]
            if len(chats) != 2 or {c["title"] for c in chats} != {"First conversation", "Second conversation"}:
                raise AssertionError("Expected exactly two persisted conversations")
            print("Server confirmed two independent chats and no empty chat.")
