# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

import hashlib
from pathlib import Path
import sqlite3
import subprocess
import tempfile

binary = Path("target/release/siecode.exe").resolve()


def digest(data):
    return hashlib.sha256(data).hexdigest()


with tempfile.TemporaryDirectory(prefix="siecode-review-") as scratch:
    root = Path(scratch).resolve()
    archive = root / ".sieforge" / "memory.sqlite"
    archive.parent.mkdir()
    previous = b"original windows bytes\r\n"
    edited = b"model edit\r\n"
    entries = [
        ("restore.txt", previous, 0o644, digest(edited)),
        ("new.txt", None, None, digest(edited)),
        ("keep.txt", previous, 0o644, digest(edited)),
        ("conflict.txt", previous, 0o644, digest(edited)),
        ("../outside.txt", previous, 0o644, digest(edited)),
    ]
    for name in ("restore.txt", "new.txt", "keep.txt"):
        (root / name).write_bytes(edited)
    (root / "conflict.txt").write_bytes(b"external edit")
    db = sqlite3.connect(archive)
    with db:
        db.execute("CREATE TABLE live_review(path TEXT PRIMARY KEY, original BLOB, mode INTEGER, expected TEXT NOT NULL)")
        db.executemany("INSERT INTO live_review VALUES (?, ?, ?, ?)", entries)
    db.close()

    def run(action, file=None, ok=True):
        args = [str(binary), action, "--project", str(root)]
        if file is not None:
            args.extend(("--", file))
        result = subprocess.run(args, capture_output=True, text=True, timeout=10)
        assert (result.returncode == 0) == ok, result
        return result.stdout

    assert "[pending] restore.txt" in run("pending")
    assert "[conflict] conflict.txt" in run("pending")
    run("revert", "restore.txt")
    assert (root / "restore.txt").read_bytes() == previous
    run("revert", "new.txt")
    assert not (root / "new.txt").exists()
    run("approve", "keep.txt")
    assert (root / "keep.txt").read_bytes() == edited
    run("revert", "conflict.txt", ok=False)
    assert (root / "conflict.txt").read_bytes() == b"external edit"
    run("revert", "../outside.txt", ok=False)
    db = sqlite3.connect(archive)
    paths = db.execute("SELECT path FROM live_review ORDER BY path").fetchall()
    db.close()
    assert paths == [("../outside.txt",), ("conflict.txt",)], paths

print("Verified legacy approval, exact restoration, new-file revert, and conflict preservation.")
