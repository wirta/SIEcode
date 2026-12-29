"""Ask find for the files that a project's own commits changed, by the commits' titles.

The map reads the project as it was before all of those commits, so no answer is in it yet. A
title is not a query an agent wrote, and a commit can touch files its title does not describe, so
compare builds rather than reading the numbers alone. Any Git clone with some history works.

    python -B tests/find_commit_benchmark.py path/to/clone [more clones] \\
        --before old/siecode.exe --after target/release/siecode.exe
"""
import argparse
import re
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from map_client import client

ROOT = Path(__file__).resolve().parents[1]
CODE = re.compile(r"\.(rs|cs|py|php|[jt]sx?|mjs|cjs)$")
# Neither what tests the code nor what shows its use is where a change is made.
ASIDE = re.compile(r"(^|/)(tests?|spec|testing|bench(marks?)?|examples?|docs?)/|(^|/)test_"
                   r"|[._]?(tests?|spec)\.\w+$", re.I)
CHORE = re.compile(r"\b(bump|release|version|typos?|changelog|deps|prepare|merge)\b", re.I)
PLACE = re.compile(r"([\w@./\\+-]+\.\w+)(?::\d+| \(outline\))")


def git(root, *args):
    return subprocess.run(["git", "-C", root, *args], check=True, capture_output=True,
                          encoding="utf-8", errors="replace").stdout


def described(title):
    """A title without the number and the kind of its change, such as `fix(router):`."""
    title = re.sub(r"\s*\(?#\d+\)?", "", title)
    return re.sub(r"^\w+(\([^)]*\))?!?:\s*", "", title).strip()[:200]


def cases(repo, count):
    """The commit to read the project at, and each later commit's title with its files."""
    log = git(repo, "log", "--no-merges", "--format=%h", f"-{count + 1}").split()
    start, later = log[-1], log[:-1]
    there = set(git(repo, "ls-tree", "-r", "--name-only", start).splitlines())
    found = []
    for commit in later:
        title = described(git(repo, "log", "-1", "--format=%s", commit))
        changed = git(repo, "diff-tree", "-r", "--root", "--no-commit-id", "--name-only", commit)
        files = {f for f in changed.splitlines()
                 if f in there and CODE.search(f) and not ASIDE.search(f)}
        if len(re.findall(r"\w+", title)) >= 3 and 1 <= len(files) <= 4 and not CHORE.search(title):
            found.append((title, files))
    return start, found


def ranks(exe, repo, start, asked):
    """The place of the first right file in each answer, or 0."""
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as temp:
        copy = Path(temp) / repo.name
        subprocess.run(["git", "clone", "-q", "--no-checkout", repo, copy], check=True)
        git(copy, "-c", "advice.detachedHead=false", "checkout", "-q", start)
        with client(exe, copy) as ask:
            answers = [ask("find", title) for title, _ in asked]
    found = []
    for answer, (_, files) in zip(answers, asked):
        rows = answer.partition("Best matches:\n")[2].split("\n\n")[0].splitlines()
        places = [match[1] for row in rows if (match := PLACE.search(row))]
        found.append(next((i for i, place in enumerate(places, 1) if place in files), 0))
    return found


def report(label, found):
    share = lambda most: sum(0 < rank <= most for rank in found) / max(len(found), 1)
    inverse = sum(1 / rank for rank in found if rank) / max(len(found), 1)
    print(f"{label:32} {len(found):4} searches  first {share(1):4.0%}  in 3 {share(3):4.0%}  "
          f"in 10 {share(10):4.0%}  mean 1/rank {inverse:.3f}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repos", nargs="+", type=lambda path: Path(path).resolve())
    parser.add_argument("--commits", type=int, default=170)
    parser.add_argument("--before", type=Path)
    parser.add_argument("--after", type=Path, default=ROOT / "target/release/siecode.exe")
    args = parser.parse_args()
    builds = {name: exe.resolve() for name, exe in
              (("before", args.before), ("after", args.after)) if exe}
    with ThreadPoolExecutor(4) as pool:
        found = dict(zip(args.repos, pool.map(lambda repo: cases(repo, args.commits), args.repos)))
        jobs = [(name, repo) for name in builds for repo in args.repos]
        results = dict(zip(jobs, pool.map(lambda job: ranks(builds[job[0]], job[1], *found[job[1]]),
                                          jobs)))
    for name in builds:
        for repo in args.repos:
            report(f"{name} {repo.name}", results[name, repo])
        report(f"{name} all", [rank for repo in args.repos for rank in results[name, repo]])


if __name__ == "__main__":
    main()
