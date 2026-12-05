# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Compare project indexing and the first lexical result on the same Windows fixture.

Needs the Python prototype in SIECodePythonProto/, which is kept on the developer's machine only.
"""
import json
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
RUST = ROOT / "target/release/siecode.exe"
PROTOTYPE = ROOT / "SIECodePythonProto"
QUERY = "needle12345"
FILES = 2000

PYTHON_FIXTURE = """
from pathlib import Path
import sys
sys.path.insert(0, sys.argv[1])
from core import Store
from live_workspace import LiveWorkspace
import project_index
project = Path(sys.argv[2])
db = Store(project / '.sieforge' / 'memory.sqlite')
try:
    ws = LiveWorkspace(project, db)
    if sys.argv[3] == 'index':
        project_index.update(db, ws)
    else:
        print(project_index.query(db, sys.argv[4])['hits'])
finally:
    db.close()
"""


def timed(command, expected=None):
    start = time.perf_counter()
    result = subprocess.run(command, capture_output=True, text=True, encoding="utf-8", check=True)
    elapsed = (time.perf_counter() - start) * 1000
    if expected is not None and expected not in result.stdout:
        raise AssertionError(f"Expected {expected!r} in: {result.stdout}")
    return elapsed


def summarize(samples):
    return {"median_ms": round(statistics.median(samples), 1),
            "range_ms": [round(min(samples), 1), round(max(samples), 1)]}


def benchmark():
    with tempfile.TemporaryDirectory(prefix="siecode-benchmark-") as dirname:
        folder = Path(dirname)
        (folder / ".sieforge").mkdir()
        content = "pub fn example() { let value = 42; }\n" * 24
        for index in range(FILES):
            (folder / f"source_{index:05}.rs").write_text(content, encoding="utf-8")
        (folder / "target_file.rs").write_text(f"fn {QUERY}() {{}}\n", encoding="utf-8")
        commands = {
            "rust": {
                "index": [str(RUST), "reindex", "--project", str(folder)],
                "query": [str(RUST), "source-search", "--project", str(folder), "--", QUERY],
            },
            "python": {
                mode: [sys.executable, "-B", "-c", PYTHON_FIXTURE, str(PROTOTYPE),
                       str(folder), mode, QUERY] for mode in ("index", "query")
            },
        }
        output = {"files": FILES + 1, "utf8_bytes": len(content.encode()) * FILES + len(f"fn {QUERY}() {{}}\n")}
        for impl in ("rust", "python"):
            build = timed(commands[impl]["index"])
            lookups = [timed(commands[impl]["query"], "target_file.rs") for _ in range(5)]
            output[impl] = {"initial_index_ms": round(build, 1), "query": summarize(lookups)}
        print(json.dumps(output, indent=2))


if __name__ == "__main__":
    benchmark()
