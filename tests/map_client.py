"""Send benchmark requests over one local SIECode MCP connection."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess

# The program that `cargo build --release` makes on this system.
PROGRAM = Path(__file__).resolve().parents[1] / "target/release" / ("siecode.exe" if os.name == "nt" else "siecode")


@contextmanager
def client(exe, root):
    with subprocess.Popen([exe, "mcp", "--project", root], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, encoding="utf-8") as server:
        request = 0

        def call(operation, target, to=""):
            nonlocal request
            request += 1
            args = dict(operation=operation, target=target, to=to)
            msg = dict(jsonrpc="2.0", id=request, method="tools/call",
                       params=dict(name="map", arguments=args))
            server.stdin.write(json.dumps(msg) + "\n")
            server.stdin.flush()
            reply = json.loads(server.stdout.readline())
            if reply["id"] != request or reply["result"]["isError"]:
                raise AssertionError(reply)
            return reply["result"]["content"][0]["text"]

        try:
            yield call
        finally:
            server.stdin.close()
            try:
                status = server.wait(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()
                raise
            if status:
                raise RuntimeError(f"MCP server exited with {status}")
