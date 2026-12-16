"""Connected contract checks using the same disposable server as demo.py."""
from http.client import HTTPConnection
import io
import json
from pathlib import Path
import subprocess
import sys
import time
from uuid import UUID
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import demo


def send(client, method, route, data, mime="application/json"):
    conn = HTTPConnection("127.0.0.1", client.port, timeout=15)
    try:
        payload = data if isinstance(data, bytes) else json.dumps(data)
        conn.request(method, "/api/v1/" + route, payload, {
            "Cookie": "vesper_session=" + client.cookie, "Content-Type": mime,
        })
        response = conn.getresponse()
        body = response.read()
        if not 200 <= response.status < 300:
            raise RuntimeError(f"{method} {route} failed ({response.status}) {body[:300]!r}")
        return json.loads(body) if body else None
    finally:
        conn.close()


def sql(client, command):
    return subprocess.check_output(
        ["psql", client.fixture_db, "-XqAt", "-v", "ON_ERROR_STOP=1"],
        text=True, input=command,
    ).strip()


def course(client, cap):
    created = client.api("learn/courses", {
        "topic": "Test graphs", "goal": "Understand edges", "level": "some",
        "minutes_budget": 60,
    })
    course_id = UUID(created["summary"]["id"])
    # The fake harness doesn't author courses. Seed a validated outline and
    # submit only its ordered keys through the real API.
    lessons = [{"key": name, "title": name.title(), "minutes": 15,
                "objectives": ["Describe " + name], "prereqs": deps}
               for name, deps in [("nodes", []), ("edges", []), ("paths", ["nodes"])]]
    outline = {"summary": "Graphs and paths", "units": [{
        "title": "Graph theory", "question": "How are graphs connected?", "lessons": lessons,
    }]}
    sql(client, f"""UPDATE learning_courses SET state='outline_ready',
        outline=$json${json.dumps(outline)}$json$::jsonb WHERE id='{course_id}';""")
    root = "learn/courses/" + str(course_id)
    send(client, "PUT", root + "/outline", {
        "units": [{"title": "Graph theory", "lessons": ["edges", "nodes", "paths"]}],
        "known": ["nodes"],
    })
    saved = client.api(root)["outline"]["units"][0]["lessons"]
    assert [x["key"] for x in saved] == ["edges", "nodes", "paths"]
    assert saved[1]["known"] and saved[1]["objectives"] == lessons[0]["objectives"]
    assert saved[2]["prereqs"] == ["nodes"]
    limits = {"max_sources": 20, "max_minutes": 30}
    if cap is not None:
        limits["max_cost_usd"] = cap
    client.api(root + "/approve", limits)
    value = sql(client, f"SELECT max_cost_micros FROM learning_courses WHERE id='{course_id}';")
    assert value == ("" if cap is None else str(int(cap * 1_000_000))), value
    print("Outline round trip and approval passed", cap)


def retention(client):
    card = client.api("retention/cards", {"front": "Question", "back": "Answer", "deck": "Study"})
    queue = client.api("retention/queue?deck=Study")
    entry = queue["due"][0]
    assert entry["card"]["id"] == card["id"]
    assert all(entry["previews"][key] for key in ("again", "hard", "good", "easy"))
    root = "retention/cards/" + entry["card"]["id"]
    client.api(root + "/review", {"rating": 3, "duration_ms": 3000})
    assert not client.api("retention/queue?deck=Study")["due"]
    for suspended in (True, False):
        send(client, "PATCH", root, {"suspended": suspended})
        cards = client.api("retention/cards?deck=Study&include_suspended=true")["cards"]
        assert cards[0].get("suspended", False) == suspended
    print("Retention review and suspension passed")


def meeting(client):
    key = client.api("recordings", {"title": "Standup", "status": "transcribing"})["id"]
    root = "recordings/" + key
    client.api(root + "/segments", {"replace": True, "segments": [
        {"id": "one", "start_ms": 0, "end_ms": 810, "text": "Copper calibration", "speaker": "A"},
    ]})
    send(client, "PATCH", root, {"speaker_rename": {"from": "A", "to": "Maya"}})
    assert client.api(root)["segments"][0]["speaker"] == "Maya"
    assert client.api("recordings/search?q=copper")["hits"][0]["recording_id"] == key
    client.api(root + "/copilot-context", {"query": "copper", "limit": 6})
    send(client, "PATCH", root, {"status": "ready", "duration_ms": 900, "action_items": [
        {"id": "one", "text": "Review copper figures", "done": False},
    ]})
    for sync, expected in [(False, 0), (True, 1), (True, 0)]:
        result = client.api(root + "/fuse-export", {"folder": "Meetings", "sync_reminders": sync})
        assert len(result["reminders_created"]) == expected
    print("Transcript search, rename, recall and idempotent reminder sync passed")


def vault(client):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as archive:
        archive.writestr("First.md", "# First\nTest")
    path = "knowledge/imports"
    job = send(client, "POST", path + "?folder=Test", buf.getvalue(), "application/zip")
    path += "/" + job["id"]
    for target in ["preview", "done"]:
        for _ in range(60):
            job = client.api(path)
            if job["state"] == target:
                break
            time.sleep(0.25)
        assert job["state"] == target, job["state"]
        if target == "preview":
            client.api(path + "/confirm", {"policy": "skip"})
    client.api(path + "/undo", {})
    print("Vault preview, import and undo passed")


if __name__ == "__main__":
    with demo.server() as client:
        retention(client)
        meeting(client)
        vault(client)
        course(client, 1.25)
        course(client, None)
