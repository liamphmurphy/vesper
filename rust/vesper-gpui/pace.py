#!/usr/bin/env python3
"""Script the demo reply at the harness boundary, before Node Link and SSE.

The process runner forwards completed Claude assistant blocks. Emit a sequence
of those, followed by one full result, so a short fake turn exercises streaming.
The repository's fake harness still makes the actual propose_persona MCP call.
"""
import json
from pathlib import Path
import subprocess
import sys
import time


SETTLE_REPLY = "\n\n".join(
    ["**The release is on track.** Here is how the last three builds compare."]
    + ['~~~stats\n[{"label":"Builds","value":3},{"label":"Passing","value":"100%"},'
       '{"label":"Cold launch","value":"1.4 s"}]\n~~~']
    + [f"Build {n} kept the same startup path and shaved a little more off the cold "
       "launch, mostly from loading fonts lazily and deferring the Knowledge index "
       "until the first search. Nothing in the crash reports points at the new code."
       for n in range(1, 25)]
    + ['~~~chart\n{"type":"line","title":"Cold launch (s)","categories":["B1","B2","B3"],'
       '"series":[{"name":"Cold","values":[1.9,1.6,1.4]}]}\n~~~',
       "That leaves the installer as the one thing still worth a manual pass.",
       "```followups\n- Check the installer | Run it on a clean Mac | Run the installer on a clean Mac\n```"])


def reply(text):
    if text.startswith("Chat reply: ") and "read settle-demo" in text:
        return SETTLE_REPLY
    if text == "Proposed Atlas (error=<nil>)":
        return ("I proposed **Atlas** for this conversation. Review the request below "
                "to add them to Desktop Lab.\n\n"
                "The new persona starts with all capabilities off.\n\n"
                '```json\n{"name": "Atlas", "code": false, "images": false}\n```')
    if text.startswith("Chat reply: ") and "Introduce yourself in a sentence" in text:
        return "Hello, I’m **Atlas**. I can help organize your notes in this chat."
    return text


def emit(record):
    print(json.dumps(record), flush=True)


with subprocess.Popen([Path(__file__).parent / "claude", *sys.argv[1:]],
                      stdout=subprocess.PIPE) as child:
    for line in child.stdout:
        record = json.loads(line)
        if record.get("type") == "assistant":
            blocks = record["message"]["content"]
            if len(blocks) == 1 and blocks[0]["type"] == "text":
                text = reply(blocks[0]["text"])
                # Long replies stream faster, as a real model's would.
                step, pause = (160, .05) if len(text) > 2000 else (24, .24)
                for offset in range(0, len(text), step):
                    blocks[0]["text"] = text[offset:offset + step]
                    emit(record)
                    time.sleep(pause)
                continue
        if record.get("type") == "result" and not record.get("is_error"):
            record["result"] = reply(record["result"])
        emit(record)
sys.exit(child.returncode)
