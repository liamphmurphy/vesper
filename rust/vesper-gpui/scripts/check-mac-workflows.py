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
    card = client.api("retention/cards", {"front": "Question", "back": "Answer", "deck": "Study",
                                           "tags": ["Sapphire"], "source_title": "Copper notebook"})
    for query in ("sapphire", "copper"):
        assert client.api("retention/cards?deck=Study&q=" + query)["cards"][0]["id"] == card["id"]
    assert not client.api("retention/cards?deck=Study&q=unknown")["cards"]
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
    assert result["path"].startswith("Meetings/")
    page = "knowledge/pages/" + result["page_id"]
    send(client, "PUT", page, {"body_md": "Reviewed by hand"})
    assert client.request(root + "/fuse-export", {"folder": "Meetings"})[0] == 409
    assert client.api(page)["body_md"] == "Reviewed by hand"
    other = client.api("recordings", {"title": "Planning", "status": "transcribing"})["id"]
    target = "recordings/" + other
    send(client, "PATCH", target, {"status": "ready", "duration_ms": 900, "action_items": [
        {"id": "one", "text": "Review copper figures", "done": False},
        {"id": "two", "text": "Done already", "done": True},
    ]})
    result = client.api(target + "/fuse-export", {"folder": "Projects/Meetings", "sync_reminders": True})
    assert result["path"].startswith("Projects/Meetings/")
    assert len(result["reminders_created"]) == 1
    client.api("calendar/reminders", {"title": "Review copper figures", "list_name": "Meetings",
                                     "notes": f"Planning\n[Meeting {other}/one]"})
    assert len(client.api(f"calendar/reminders?q={other}&limit=200")["reminders"]) == 1
    old = result["path"]
    moved = "knowledge/pages/" + result["page_id"]
    send(client, "PUT", moved, {"path": "Projects/Reviewed/Planning"})
    replacement = client.api("knowledge/pages", {"path": old, "title": "Replacement", "body_md": "Keep this"})
    assert client.request(target + "/fuse-export", {"target_path": old})[0] == 409
    assert client.api("knowledge/pages/" + replacement["id"])["body_md"] == "Keep this"
    assert client.api(moved)["path"] == "Projects/Reviewed/Planning"
    print("Transcript search, recall, export conflicts and reminder deduplication passed")


def inherited_http(client):
    workspace = client.api("http/workspaces", {"name": "Local fixture"})["workspace"]["id"]
    path = "http/workspaces/" + workspace
    client.api(path + "/folders", {
        "name": "Nested",
        "default_auth": {"type": "apikey", "api_key_name": "example", "api_key_in": "query",
                         "api_key_value": "{{placeholder}}"},
    })
    folder = client.api(path)["folders"][0]
    folder["name"] = "Renamed"
    folder["default_headers"] = [{"key": "Accept", "value": "application/json", "enabled": True}]
    send(client, "PUT", "http/folders/" + folder["id"], folder)
    saved = client.api(path)["folders"][0]
    assert saved["name"] == "Renamed" and saved["default_auth"]["api_key_in"] == "query"
    token_url = "https://example.invalid/token"
    folder["default_auth"] = {"type": "oauth2", "oauth2": {
        "token_url": token_url, "client_id": "sample", "client_secret": "{{placeholder}}", "scope": "read",
    }}
    send(client, "PUT", "http/folders/" + folder["id"], folder)
    assert client.api(path)["folders"][0]["default_auth"]["oauth2"]["token_url"] == token_url
    client.api(path + "/environments", {
        "name": "Local", "variables": [{"key": "var", "secret_handle": "sample", "enabled": True, "value": ""}],
    })
    environment = client.api(path)["environments"][0]
    environment["variables"][0]["secret_handle"] = "other"
    send(client, "PUT", "http/environments/" + environment["id"], environment)
    assert client.api(path)["environments"][0]["variables"][0]["secret_handle"] == "other"
    print("Inherited HTTP authentication and variable rebinding passed")


def eval_case(client):
    case = {
        "name": "Imported", "prompt": "Evaluate", "system_prompt": "Follow constraints",
        "source_chat_id": "f6277b7c-bb6b-4c9e-a07f-aa9bbc078933", "source_message_seq": 18,
        "assertions": [{"kind": "contains", "value": "yes"}, {"kind": "min_length", "min": 3}],
    }
    suite = client.api("evals/suites", {"name": "Demo", "cases": [case]})
    path = "evals/suites/" + suite["id"]
    sample = client.api(path)["cases"][0]
    sample["system_prompt"] = "New instruction"
    sample["assertions"][0]["kind"] = "exact"
    send(client, "PATCH", path, {"name": suite["name"], "description": "", "cases": [sample]})
    saved = client.api(path)["cases"][0]
    for key in ("id", "source_chat_id", "source_message_seq", "system_prompt", "assertions"):
        assert saved[key] == sample[key]
    print("Evaluation case provenance and multiple assertions passed")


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
        inherited_http(client)
        eval_case(client)
        vault(client)
        course(client, 1.25)
        course(client, None)
