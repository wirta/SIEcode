# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""SIECode's own agent with a local model, with and without the map.

    python tests/local_benchmark.py run OUT_DIR [SUITE[,SUITE]] [CONDITION[,...]]
    python tests/local_benchmark.py verify OUT_DIR
    python tests/local_benchmark.py report OUT_DIR

Suites are the ones the Claude Code benchmarks use, with the same checks:

  questions  the eight questions of tests/claude_benchmark.py, checked against the source
  coding     the six tasks of tests/claude_coding_benchmark.py, judged by hidden tests
  sessions   the three tasks of tests/claude_session_benchmark.py: a first `ask` starts the
             work and a second one is asked only to continue

Conditions: plain (SIECODE_NO_MAP=1, so the agent has no map), map, and for sessions resume
(the second request continues the first task with --resume). Every run gets a fresh copy of
this repository. The model is the one saved in SIECode's settings: if no server answers, this
script starts it with `siecode model`, runs everything one at a time and stops it at the end.
"""
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import threading
import time
import urllib.request
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import claude_benchmark as questions  # noqa: E402
import claude_coding_benchmark as coding  # noqa: E402
import claude_session_benchmark as sessions  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
SIECODE = ROOT / "target" / "release" / "siecode.exe"
PORT = 8080
# A backstop for a run that goes in circles: it is stopped instead of waited out, and counts as
# failed. The agent stops repeated identical calls itself; progress lines show only a call's path,
# so reads of different lines of one file look the same here and are not counted as repeats.
LIMITS = {"calls": 120, "same_failure": 8, "seconds": 20 * 60}
# The agent's tool names, as its progress lines report them.
TOOLS = set(re.findall(r'^\s+\(\s*\n\s+"([a-z_]+)",', (ROOT / "src" / "local_agent.rs").read_text(encoding="utf8"),
                       re.M))


def server_up():
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{PORT}/v1/models", timeout=3) as reply:
            return reply.status == 200
    except OSError:
        return False


def start_model():
    """The model server this script started, or None when one already answers."""
    if server_up():
        return None
    process = subprocess.Popen([str(SIECODE), "model"], stdin=subprocess.DEVNULL)
    deadline = time.time() + 600
    while not server_up():
        if process.poll() is not None or time.time() > deadline:
            raise SystemExit("siecode model did not start the server")
        time.sleep(2)
    return process


def ask(folder, prompt, condition, task=None, siecode=SIECODE, stop_after=None, seconds=None):
    """One request in the named task; a new name starts a new conversation. With stop_after,
    the agent is stopped after that many tool calls, as a usage limit stops it."""
    task = task or f"bench:{time.time_ns()}"
    command = [str(siecode), "ask", "--project", str(folder), "--resume", task]
    env = dict(os.environ)
    env.pop("SIECODE_NO_MAP", None)
    if condition == "plain":
        env["SIECODE_NO_MAP"] = "1"
    start = time.time()
    process = subprocess.Popen(command + ["--", prompt], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               stdin=subprocess.DEVNULL, env=env, text=True, encoding="utf8", errors="replace")
    answer = []
    reader = threading.Thread(target=lambda: answer.append(process.stdout.read()), daemon=True)
    reader.start()
    progress, stopped = [], ""
    seen = defaultdict(int)
    for line in process.stderr:
        line = line.rstrip("\n")
        progress.append(line)
        words = line.split()
        if words and words[0] in TOOLS and " failed: " in line:
            seen[line] += 1
            if seen[line] >= LIMITS["same_failure"]:
                stopped = f"same_failure: {line[:120]}"
        elif words and words[0] in TOOLS:
            seen["calls"] += 1
        if seen["calls"] > LIMITS["calls"]:
            stopped = f"more than {LIMITS['calls']} tool calls"
        if stop_after and seen["calls"] >= stop_after:
            stopped = f"stopped after {stop_after} tool calls"
        if time.time() - start > (seconds or LIMITS["seconds"]):
            stopped = f"more than {seconds or LIMITS['seconds']} s"
        if stopped:
            process.kill()
            break
    process.wait()
    reader.join(10)
    calls = [line.split()[0] for line in progress if line.split() and line.split()[0] in TOOLS]
    if stopped:
        progress.append(f"[Stopped by the benchmark's loop guard: {stopped}]")
    return {
        "answer": "".join(answer),
        "progress": "\n".join(progress),
        "stopped": stopped,
        "task": task,
        "exit": process.returncode,
        "calls": len(calls),
        "map_calls": calls.count("map"),
        "failed_calls": sum(" failed: " in line for line in progress),
        "context": sum(int(n) for line in progress for n in re.findall(r"^context (\d+) tokens$", line)),
        "generated": sum(int(n) for line in progress for n in re.findall(r"^generated (\d+) tokens", line)),
        "seconds": round(time.time() - start),
    }


def fresh_snapshot(folder):
    shutil.rmtree(folder, ignore_errors=True)
    archive = subprocess.run(["git", "archive", questions.SNAPSHOT, "src", "Cargo.toml"], cwd=ROOT,
                             capture_output=True, check=True).stdout
    with tarfile.open(fileobj=io.BytesIO(archive)) as files:
        files.extractall(folder, filter="data")


def save(out, name, run):
    (out / f"{name}.txt").write_text(f"{run['progress']}\n=== ANSWER ===\n{run['answer']}", encoding="utf8")
    return {key: value for key, value in run.items() if key not in ("answer", "progress")}


def run_questions(out, condition):
    for key, (question, checks) in questions.QUESTIONS.items():
        folder = out / f"q-{condition}-{key}"
        fresh_snapshot(folder)
        result = ask(folder, question + questions.SUFFIX, condition)
        found = [bool(re.search(check, result["answer"])) for check in checks]
        row = save(out, folder.name, result)
        row.update(suite="questions", condition=condition, task=key, score=sum(found) / len(found),
                   missing=[check for check, ok in zip(checks, found) if not ok])
        yield row


def run_coding(out, condition):
    for task, spec in coding.TASKS.items():
        folder = out / f"c-{condition}-{task}"
        shutil.rmtree(folder, ignore_errors=True)
        coding.prepare(folder, spec)
        row = save(out, folder.name, ask(folder, spec["prompt"] + coding.SUFFIX, condition))
        row.update(suite="coding", condition=condition, task=task)
        yield row


def run_sessions(out, condition):
    for task, spec in sessions.TASKS.items():
        folder = out / f"s-{condition}-{task}"
        shutil.rmtree(folder, ignore_errors=True)
        coding.prepare(folder, spec)
        # The first session is the same in every condition: the agent as users get it.
        first = ask(folder, spec["first"] + sessions.NO_COMMANDS, "map")
        save(out, folder.name + "-1", first)
        resume = first["task"] if condition == "resume" else None
        second = ask(folder, spec["second"] + sessions.NO_COMMANDS, "plain" if condition == "plain" else "map",
                     resume)
        row = save(out, folder.name + "-2", second)
        row.update(suite="sessions", condition=condition, task=task, first_seconds=first["seconds"])
        yield row


SUITES = {"questions": run_questions, "coding": run_coding, "sessions": run_sessions}


def folder_of(out, row):
    return out / f"{row['suite'][0]}-{row['condition']}-{row['task']}"


def report(out):
    rows = json.loads((out / "rows.json").read_text(encoding="utf8"))
    groups = defaultdict(list)
    for row in rows:
        groups[(row["suite"], row["condition"])].append(row)
    print(f"{'suite':9} {'condition':9} {'result':>8} {'calls':>6} {'map':>4} {'failed':>6} "
          f"{'context tok':>11} {'gen tok':>8} {'sec':>6}")
    for (suite, condition), group in sorted(groups.items()):
        def total(key):
            return sum(row.get(key, 0) for row in group)
        if suite == "questions":
            result = f"{total('score') / len(group):.0%}"
        else:
            result = f"{sum(bool(row.get('passed')) for row in group)}/{len(group)}"
        print(f"{suite:9} {condition:9} {result:>8} {total('calls'):>6} {total('map_calls'):>4} "
              f"{total('failed_calls'):>6} {total('context'):>11} {total('generated'):>8} {total('seconds'):>6}")
    print()
    for row in sorted(rows, key=lambda row: (row["suite"], row["task"], row["condition"])):
        mark = f"{row['score']:.0%}" if row["suite"] == "questions" else ("PASS" if row.get("passed") else "FAIL")
        why = row.get("missing") if row["suite"] == "questions" else row.get("why", "")
        if row.get("stopped"):
            why = f"STOPPED {row['stopped']}; {why}"
        print(f"  {row['suite']:9} {row['task']:12} {row['condition']:7} {mark:>4} {row['calls']:>3}c "
              f"{row['seconds']:>5}s  {why}")


if __name__ == "__main__":
    action, out = sys.argv[1], Path(sys.argv[2]).resolve()
    if action == "report":
        report(out)
    elif action == "verify":
        rows = json.loads((out / "rows.json").read_text(encoding="utf8"))
        specs = {"coding": coding.TASKS, "sessions": sessions.TASKS}
        for row in rows:
            if row["suite"] in specs:
                row["passed"], row["why"] = coding.verify_one(folder_of(out, row), specs[row["suite"]][row["task"]],
                                                              out / "cargo-target")
                print(row["suite"], row["task"], row["condition"], row["passed"], row["why"], flush=True)
                (out / "rows.json").write_text(json.dumps(rows, indent=1), encoding="utf8")
        report(out)
    else:
        out.mkdir(parents=True, exist_ok=True)
        suites = sys.argv[3].split(",") if len(sys.argv) > 3 else list(SUITES)
        conditions = sys.argv[4].split(",") if len(sys.argv) > 4 else ["plain", "map", "resume"]
        rows_file = out / "rows.json"
        rows = json.loads(rows_file.read_text(encoding="utf8")) if rows_file.exists() else []
        model = start_model()
        try:
            for suite in suites:
                for condition in conditions:
                    if condition == "resume" and suite != "sessions":
                        continue
                    for row in SUITES[suite](out, condition):
                        rows = [r for r in rows if (r["suite"], r["condition"], r["task"]) !=
                                (row["suite"], row["condition"], row["task"])] + [row]
                        print(json.dumps(row), flush=True)
                        rows_file.write_text(json.dumps(rows, indent=1), encoding="utf8")
        finally:
            if model:
                model.terminate()
        report(out)
