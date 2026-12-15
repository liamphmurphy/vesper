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


def reply(text):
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
                for offset in range(0, len(text), 24):
                    blocks[0]["text"] = text[offset:offset + 24]
                    emit(record)
                    time.sleep(.24)
                continue
        if record.get("type") == "result" and not record.get("is_error"):
            record["result"] = reply(record["result"])
        emit(record)
sys.exit(child.returncode)
