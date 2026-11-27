#!/usr/bin/env python3
"""A tool the model can call: echo back what it sent, plus the plugin's name."""
import json
import sys

TOOL = {
    "name": "echo",
    "description": "Echo the given text back, prefixed with the plugin name.",
    "parameters": {
        "type": "object",
        "properties": {"text": {"type": "string"}},
        "required": ["text"],
    },
}

for line in sys.stdin:
    message = json.loads(line)
    if message["type"] == "init":
        # The host builds a tool from each entry and calls this process for it.
        reply = {"name": "echo-tool", "tools": [TOOL], "hooks": []}
    elif message["type"] == "tool":
        reply = {"result": "echo-tool says: " + str(message["args"].get("text", ""))}
    else:
        reply = {"action": "allow"}
    print(json.dumps(reply), flush=True)
