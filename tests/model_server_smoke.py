# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only
"""Start a stand-in llama-server through `siecode model` on Linux, and check that it and what it
started end with SIECode, also when SIECode is killed and can do nothing about it."""
import os
from pathlib import Path
import signal
import socket
import subprocess
import tempfile
import time

from map_client import PROGRAM

SERVER = '''#!/usr/bin/env python3
import json, os, subprocess, sys
from http.server import BaseHTTPRequestHandler, HTTPServer

if "--help" in sys.argv:
    sys.exit()
child = subprocess.Popen(["sleep", "300"])
with open(os.environ["NUMBERS"], "w") as file:
    print(os.getpid(), child.pid, file=file)


class Model(BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps({"data": [{"id": "fixture"}]}).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


port = int(sys.argv[len(sys.argv) - 1 - sys.argv[::-1].index("--port") + 1])
HTTPServer(("127.0.0.1", port), Model).serve_forever()
'''


def runs(number):
    try:
        return Path(f"/proc/{number}/stat").read_text().rsplit(")", 1)[1].split()[0] not in "ZX"
    except FileNotFoundError:
        return False


def check(way):
    with tempfile.TemporaryDirectory(prefix="siecode model's ") as scratch:
        root = Path(scratch)
        server, model, numbers = root / "llama server", root / "model.gguf", root / "numbers"
        server.write_text(SERVER)
        server.chmod(0o755)
        model.touch()
        with socket.socket() as free:
            free.bind(("127.0.0.1", 0))
            port = free.getsockname()[1]
        env = dict(os.environ, XDG_DATA_HOME=scratch, NUMBERS=str(numbers), SIECODE_LLAMA_PORT=str(port),
                   SIECODE_LLAMA_SERVER=str(server), SIECODE_LLAMA_GGUF=str(model))
        with subprocess.Popen([PROGRAM, "model"], env=env, stdout=subprocess.PIPE, text=True) as siecode:
            ready = siecode.stdout.readline()
            assert "Model ready" in ready, ready
            started = [int(number) for number in numbers.read_text().split()]
            assert len(started) == 2 and all(map(runs, started)), started
            siecode.send_signal(way)
        deadline = time.monotonic() + 5
        while any(map(runs, started)):
            assert time.monotonic() < deadline, f"{started} go on after {way.name}"
            time.sleep(0.02)


for way in (signal.SIGINT, signal.SIGTERM, signal.SIGKILL):
    check(way)
print("The model server and what it started ended with SIECode: interrupted, ended and killed.")
