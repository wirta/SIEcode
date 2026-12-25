"""Replay the find queries agents asked in a project's own history on a copy without it.

The expected files are the ones the agent edited after the query, before the next user
message. Edits depend less on the map's answer than reads, which mostly follow it. The copy
has no .siecode folder, so the history cannot point to the answer. Queries were asked of
older code, so the absolute numbers are a lower bound. Compare builds on the same copy.

    python -B tests/find_history_benchmark.py --project C:/Projects/Waris \\
        --before old/siecode.exe --after target/release/siecode.exe

The output contains queries and paths from the project. Keep it local.
"""
import argparse
import json
import re
import shutil
import sqlite3
import subprocess
import tempfile
from contextlib import closing
from pathlib import Path

from map_client import client

FIND_JS = re.compile(r"""operation\s*:\s*(['"])find\1\s*,\s*target\s*:\s*(['"`])(.*?)\2""", re.S)
FIND_LOADED = re.compile(r"""load\((['"])m\1\)\)\(\s*(['"])find\2\s*,\s*(['"`])(.*?)\3""", re.S)
PATCH = re.compile(r"\*\*\* Update File: ([^\n\\`'\"$]+)")
PLACE = re.compile(r"([\w./\\-]+\.\w+):(\d+)")


def finds(text):
    """The find queries in one recorded call, from Claude's JSON or Codex's scripts."""
    head, _, rest = text.partition(" ")
    if head == "mcp__siecode__map":
        try:
            args = json.loads(rest)
        except ValueError:
            return []
        if args.get("operation") == "find":
            return [args.get("target") or ""]
        query = args.get("query") or ""
        return [query[5:]] if query.startswith("find ") else []
    if head == "exec":
        return ([m.group(3) for m in FIND_JS.finditer(text)]
                + [m.group(4) for m in FIND_LOADED.finditer(text)])
    return []


def edits(text):
    """Files a recorded call changed in place. New files could not have been found."""
    head, _, rest = text.partition(" ")
    if head in ("Edit", "MultiEdit", "NotebookEdit"):
        try:
            return [json.loads(rest)["file_path"]]
        except (ValueError, KeyError, TypeError):
            return []
    if head in ("exec", "apply_patch"):
        return [path.strip() for path in PATCH.findall(text)]
    return []


def relative(path, root):
    path = path.replace("\\", "/")
    prefix = str(root).replace("\\", "/").rstrip("/") + "/"
    if path.lower().startswith(prefix.lower()):
        path = path[len(prefix):]
    return path.lstrip("./") if path.startswith("./") else path


def cases(project, snapshot):
    """One case per distinct query, with the files edited in the same task."""
    database = project / ".siecode/local.sqlite"
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
        rows = db.execute(
            "SELECT session, role, text FROM history_entries ORDER BY session, id").fetchall()
    found, seen = [], set()
    for i, (session, role, text) in enumerate(rows):
        if role != "call":
            continue
        for query in finds(text):
            query = query.removeprefix("--more ").strip()
            if not query or query in seen:
                continue
            edited = []
            for later_session, later_role, later_text in rows[i + 1:]:
                if later_session != session or later_role == "user":
                    break
                if later_role == "call":
                    for path in edits(later_text):
                        path = relative(path, project)
                        if path not in edited and (snapshot / path).is_file():
                            edited.append(path)
            if edited:
                seen.add(query)
                found.append((query, edited))
    return found


def snapshot(source, dest):
    """Copy what Git would see, without SIECode's own folder. The map lists a binary file by
    its name only, so an empty file stands in for it and the copy stays small."""
    names = subprocess.check_output(
        ["git", "-C", source, "ls-files", "-z", "--cached", "--others", "--exclude-standard"]
    ).decode().split("\0")
    for name in names:
        src = source / name
        if (not name or not src.is_file() or src.is_symlink() or ".siecode" in src.parts
                or not src.resolve().is_relative_to(source)):
            continue
        target = dest / name
        target.parent.mkdir(parents=True, exist_ok=True)
        with open(src, "rb") as file:
            binary = b"\0" in file.read(8192)
        if binary:
            target.touch()
        else:
            # A copy with the source's old times can vanish during a run: Windows clears
            # files in the temporary folder that look a week old.
            shutil.copyfile(src, target)


def ranked_paths(answer):
    """The files of the Best matches rows, in order."""
    paths, inside = [], False
    for line in answer.splitlines():
        if line == "Best matches:":
            inside = True
            continue
        if inside:
            if not line.startswith("  "):
                break
            place = PLACE.search(line.split("  //", 1)[0])
            paths.append(place.group(1) if place else None)
    return paths


def rank(paths, expected):
    return next((i for i, path in enumerate(paths, 1) if path in expected), None)


def summary(label, ranks, sizes):
    n = len(ranks)
    hit = lambda k: sum(r is not None and r <= k for r in ranks)
    mrr = sum(1 / r for r in ranks if r) / n
    return (f"{label:>8}: top1 {hit(1)}/{n}  top3 {hit(3)}/{n}  top10 {hit(10)}/{n}  "
            f"MRR {mrr:.3f}  mean answer {sum(sizes) // n} chars")


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--project", type=Path, required=True, action="append",
                        help="A project with SIECode history. Repeat for several.")
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    parser.add_argument("--verbose", action="store_true", help="Show every case")
    opts = parser.parse_args()
    totals = {"before": ([], [], [], []), "after": ([], [], [], [])}
    pairs = []
    with tempfile.TemporaryDirectory() as folder:
        for project in opts.project:
            project = project.resolve()
            source = Path(folder) / (project.name + "-source")
            snapshot(project, source)
            found = cases(project, source)
            print(f"{project.name}: {len(found)} queries followed by edits of existing files")
            answers = {}
            for label, binary in (("before", opts.before), ("after", opts.after)):
                # Each build reads the same copy into an index of its own.
                shutil.rmtree(source / ".siecode", ignore_errors=True)
                with client(binary.resolve(), source) as call:
                    answers[label] = [call("find", query) for query, _ in found]
            shutil.rmtree(source, ignore_errors=True)
            for i, (query, edited) in enumerate(found):
                row = []
                for label in ("before", "after"):
                    paths = ranked_paths(answers[label][i])
                    any_rank, first_rank = rank(paths, set(edited)), rank(paths, {edited[0]})
                    ranks, firsts, sizes, _ = totals[label]
                    ranks.append(any_rank)
                    firsts.append(first_rank)
                    sizes.append(len(answers[label][i]))
                    row.append((any_rank, first_rank))
                pairs.append(row)
                if opts.verbose or row[0] != row[1]:
                    show = lambda r: "-" if r is None else str(r)
                    print(f"  {query[:70]!r}: edited {len(edited)}, any "
                          f"{show(row[0][0])}->{show(row[1][0])}, first edited "
                          f"{show(row[0][1])}->{show(row[1][1])}")
    print("\nAny edited file in the results:")
    for label in ("before", "after"):
        print(summary(label, totals[label][0], totals[label][2]))
    print("First edited file in the results:")
    for label in ("before", "after"):
        print(summary(label, totals[label][1], totals[label][2]))
    worse = sum(1 for b, a in pairs if (a[0] or 99) > (b[0] or 99))
    better = sum(1 for b, a in pairs if (a[0] or 99) < (b[0] or 99))
    print(f"Paired by any edited file: {better} better, {worse} worse, "
          f"{len(pairs) - better - worse} unchanged")


if __name__ == "__main__":
    main()
