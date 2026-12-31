# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Drive the release binary against a scripted model server. Never a model quality claim."""
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

from map_client import PROGRAM

binary = Path(os.environ.get("SIECODE_TEST_BINARY", PROGRAM)).resolve()
requests = []
replies = []


def say(text):
    return {"message": {"role": "assistant", "content": text}, "finish_reason": "stop"}


def call(name, **arguments):
    return {"message": {"role": "assistant", "content": None, "tool_calls": [
        {"id": "call_1", "type": "function", "function": {
            "name": name, "arguments": json.dumps(arguments)}}]}, "finish_reason": "tool_calls"}


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, body, status=200, kind="application/json"):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        assert self.path == "/v1/models", self.path
        self.reply(json.dumps({"data": [{"id": "fixture", "context_length": 164096}]}).encode())

    def do_POST(self):
        assert self.path == "/v1/chat/completions", self.path
        requests.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        reply = replies.pop(0)
        if reply is None:
            self.reply(b'{"error": "fixture"}', 500)
        elif isinstance(reply, list):
            events = [{"choices": [{"delta": {"content": part}}]} for part in reply]
            events.append({"choices": [{"delta": {}, "finish_reason": "stop"}]})
            body = "".join(f"data: {json.dumps(event)}\n\n" for event in events) + "data: [DONE]\n\n"
            self.reply(body.encode(), kind="text/event-stream")
        else:
            self.reply(json.dumps({"choices": [reply]}).encode())


server = HTTPServer(("127.0.0.1", 0), Model)
threading.Thread(target=server.serve_forever, daemon=True).start()
with tempfile.TemporaryDirectory(prefix="siecode-smoke-") as scratch:
    root = Path(scratch).resolve()
    legacy = root / ".sieforge" / "memory.sqlite"
    legacy.parent.mkdir()
    db = sqlite3.connect(legacy)
    db.executescript("CREATE TABLE conversation_archive(id INTEGER PRIMARY KEY, task_id TEXT, role TEXT, content TEXT); INSERT INTO conversation_archive VALUES (1, 'legacy', 'user', 'earlier history');")
    db.close()
    digest = hashlib.sha256(legacy.read_bytes()).digest()
    # Saved model settings live in the folder for programs' data; an empty one keeps the user's out of the test.
    settings = tempfile.TemporaryDirectory(prefix="siecode-smoke-settings-")
    env = dict(os.environ, SIECODE_LLAMA_PORT=str(server.server_port),
               LOCALAPPDATA=settings.name, XDG_DATA_HOME=settings.name)
    env.pop("SIECODE_LLAMA_MODEL", None)

    def run(action, prompt=None, *, ok=True, task=None, script=()):
        replies[:] = script
        args = [str(binary), action, "--project", str(root)]
        if task is not None:
            args.extend(("--resume", task))
        if prompt is not None:
            args.extend(("--", prompt))
        result = subprocess.run(args, env=env, capture_output=True, text=True, encoding="utf-8", timeout=30)
        assert (result.returncode == 0) == ok, result
        assert not replies, replies
        return result.stdout

    def sent():
        return [item["content"] for item in requests[-1]["messages"][1:]]

    assert run("ask", "first", script=[say("answer 1")]).strip() == "answer 1"
    assert run("ask", "second", script=[["stream ", "complete"]]).strip() == "stream complete"
    assert requests[-1]["model"] == "fixture" and requests[-1]["stream"] is True
    assert sent() == ["first", "answer 1", "second"]
    run("ask", "failed", ok=False, script=[None])
    history = run("history")
    assert all(item in history for item in ["earlier history", "answer 1", "Interrupted"]), history

    # A file far beyond the old 4096-character limit is read by line and edited exactly.
    path = root / "example.rs"
    original = "".join(f"fn item_{i}() {{ work({i}); }}\r\n" for i in range(2000)).encode()
    path.write_bytes(original)
    script = [call("read", path="example.rs"), call("read", path="example.rs", start=1900, lines=20),
              call("edit", path="example.rs", edits=[{"old": "work(1905);", "new": "work(0);"}]),
              call("run", command="echo no"), say("edited")]
    assert run("ask", "edit it", script=script).strip() == "edited"
    tools = [m["content"] for m in requests[-1]["messages"] if m["role"] == "tool"]
    assert '"kind":"outline"' in tools[0] and "1906: fn item_1905" in tools[1]
    # The command line cannot ask, so a command without a saved rule is declined.
    assert "Permission was denied" in tools[3], tools[3]
    assert path.read_bytes() == original.replace(b"work(1905);", b"work(0);")
    assert "[pending] example.rs" in run("pending")
    diff = run("preview", "example.rs")
    assert "-fn item_1905() { work(1905); }" in diff and len(diff) < 2000, diff
    run("revert", "example.rs")
    assert path.read_bytes() == original

    assert run("ask", "resume", task="legacy", script=[say("a")]).strip() == "a"
    assert sent() == ["earlier history", "resume"]
    run("ask", "continue", task="legacy", script=[say("b")])
    assert sent() == ["earlier history", "resume", "a", "continue"]
    assert run("ask", "fresh", task="bench:1", script=[say("n")]).strip() == "n"
    assert sent() == ["fresh"]
    run("ask", "default", script=[say("c")])
    assert "earlier history" not in sent() and "first" in sent()
    assert hashlib.sha256(legacy.read_bytes()).digest() == digest
server.shutdown()
server.server_close()
print("Verified streaming, continuation, failure, large-file read/edit/revert, blocked commands, and read-only archive.")
