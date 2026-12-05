# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Claude Code with and without the SIECode map, on SIECode's own source as of one commit.

    python tests/claude_benchmark.py OUT_DIR MODEL[,MODEL] [CONDITION[,CONDITION]] [QUESTION_IDS]
    python tests/claude_benchmark.py --report OUT_DIR

Conditions: plain (Read, Glob and Grep), offered (the map as an MCP tool) and map (the tool and the
instruction SIECode adds to Claude Code's system prompt). Runs use your Claude Code login and are
billed to it. A model named gpt-... runs in Codex instead (see codex_agent.py), read-only, with the
same conditions. Each answer is checked for the names and file:line references the source shows.
The checks are strict about form, so read the saved answers before trusting a low score.
To run Claude Code against another server, such as a local llama-server, set ANTHROPIC_BASE_URL and
pass that server's model name. BENCH_WORKERS (default 4) runs that many at once, and BENCH_TIMEOUT
(seconds) ends a run that takes longer.
"""
import concurrent.futures
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import time
from collections import defaultdict
from pathlib import Path

import codex_agent

ROOT = Path(__file__).resolve().parent.parent
# The expected answers below are true of this commit.
SNAPSHOT = "56911ec"
PROJECT = Path(tempfile.gettempdir()) / f"siecode-benchmark-{SNAPSHOT}"
SIECODE = ROOT / "target" / "release" / "siecode.exe"

QUESTIONS = {
    "walk": ("I want to change project_search::walk so that its visit callback also receives the file size. "
             "List every place that must be updated and the tests that exercise it.",
             [r"\bsync\b", r"source_tools(\.rs|::search)", r"an_index_of_an_older_version_is_replaced",
              r"changes_made_by_anyone_are_seen", r"search_indexes_regular_source", r"search_paginates_scopes"]),
    "compact": ("Which functions call Journal::compact, and which tests cover it?",
                [r"\bwindow\b", r"journal\.rs:18[01]", r"compaction_keeps_request_pairs_and_archive"]),
    "path": ("How does a prompt sent with Workspace::send reach local_model::complete? Give the call chain.",
             [r"run_task", r"local_agent(::run\b|\.rs:2(19|44))", r"\bwork\b", r"local_agent\.rs:29[45]|line 29[45]"]),
    "write_live": ("Which functions call file_review::write_live?",
                   [r"file_review\.rs:46[67]|\bedit\b", r"file_review\.rs:4(79|80)|`write`|\bwrite\(|::write\b"]),
    "stop_all": ("What calls Processes::stop_all, and when does that happen?",
                 [r"desktop\.rs:112[01]", r"processes\.rs:34[12]", r"\b[Dd]rop\b"]),
    "settings": ("Where are the model settings loaded, saved, and built from environment variables? Name the callers.",
                 [r"desktop\.rs:25[01]", r"desktop\.rs:101[12]", r"local_agent\.rs:16[01]"]),
    "stop": ("What happens when the user presses the Stop button while the agent is working? "
             "Trace it to the code that stops the work.",
             [r"composer\.rs:4[89]", r"desktop\.rs:90[0-9]|fn cancel|`cancel`", r"cancelled"]),
    "database": ("Which functions open the project database through memory::database? List all of them.",
                 [r"pending_files", r"decide_backup", r"capture_agent_files", r"finish_agent_files",
                  r"propose_batch", r"write_live", r"\bpreview\b", r"decide_proposal", r"archived",
                  r"Journal::open|journal\.rs:106", r"\bcontext\b", r"begin_turn", r"finish_turn",
                  r"desktop_threads", r"record_agent_turn", r"agent_transcript", r"project_search"]),
}
WORKERS = int(os.environ.get("BENCH_WORKERS", "4"))
TIMEOUT = int(os.environ.get("BENCH_TIMEOUT", "900"))
SUFFIX = " Answer briefly with file:line references. Do not plan or ask; just answer."


def snapshot():
    if PROJECT.exists():
        return
    archive = subprocess.run(["git", "archive", SNAPSHOT, "src", "Cargo.toml"], cwd=ROOT,
                             capture_output=True, check=True).stdout
    with tarfile.open(fileobj=io.BytesIO(archive)) as files:
        files.extractall(PROJECT, filter="data")


def run(out, model, condition, key):
    path = out / f"{model}-{condition}-{key}.json"
    if codex_agent.is_codex(model):
        text, seconds = codex_agent.run(PROJECT, model, QUESTIONS[key][0] + SUFFIX, with_map=condition != "plain",
                                        instruct=condition == "map", write=False, timeout=TIMEOUT)
        path.write_text(text, encoding="utf8")
        return {"key": key, **codex_agent.usage(text, seconds), **score(key, codex_agent.answer(text))}
    command = ["claude", "--print", "--output-format", "json", "--verbose", "--model", model,
               "--tools", "Read,Glob,Grep", "--strict-mcp-config", "--setting-sources", "",
               "--permission-mode", "default"]
    if condition == "plain":
        command += ['--mcp-config={"mcpServers":{}}', "--allowedTools=Read,Glob,Grep"]
    else:
        servers = {"mcpServers": {"siecode": {"type": "stdio", "command": str(SIECODE),
                                              "args": ["mcp", "--project", str(PROJECT)]}}}
        command += [f"--mcp-config={json.dumps(servers)}", "--allowedTools=Read,Glob,Grep,mcp__siecode__map"]
        if condition == "map":
            command.append(f"--append-system-prompt={codex_agent.instructions()}")
    command.append(QUESTIONS[key][0] + SUFFIX)
    start = time.time()
    result = subprocess.run(command, cwd=PROJECT, capture_output=True, text=True, encoding="utf8",
                            stdin=subprocess.DEVNULL, timeout=TIMEOUT)
    path.write_text(result.stdout or result.stderr, encoding="utf8")
    return summary(path, key, time.time() - start)


def summary(path, key, seconds):
    events = json.loads(path.read_text(encoding="utf8"))
    calls = [c for e in events if e.get("type") == "assistant" for c in e["message"]["content"]
             if c.get("type") == "tool_use"]
    results = [c for e in events if e.get("type") == "user" and isinstance(e["message"]["content"], list)
               for c in e["message"]["content"] if c.get("type") == "tool_result"]
    final = [e for e in events if e.get("type") == "result"][0]
    usage = final["usage"]
    return {
        "key": key,
        "calls": len(calls),
        "map_calls": sum(c["name"].startswith("mcp__") for c in calls),
        "tool_chars": sum(len(json.dumps(c.get("content"))) for c in results),
        "input": usage["input_tokens"] + usage.get("cache_creation_input_tokens", 0)
        + usage.get("cache_read_input_tokens", 0),
        "output": usage["output_tokens"],
        "cost": final.get("total_cost_usd", 0),
        "seconds": round(seconds),
        **score(key, final.get("result", "")),
    }


def score(key, answer):
    checks = QUESTIONS[key][1]
    found = [bool(re.search(check, answer)) for check in checks]
    return {"score": sum(found) / len(found), "missing": [check for check, ok in zip(checks, found) if not ok]}


def report(out):
    rows = json.loads((Path(out) / "rows.json").read_text(encoding="utf8"))
    errors = [row for row in rows if "error" in row]
    groups = defaultdict(list)
    for row in rows:
        if "error" not in row:
            groups[(row["model"], row["condition"])].append(row)
    print(f"{'model':7} {'condition':9} {'runs':>4} {'score':>6} {'calls':>6} {'map':>4} {'tool chars':>10} "
          f"{'input tok':>9} {'out tok':>7} {'cost $':>7} {'sec':>5}")
    for (model, condition), group in sorted(groups.items()):
        def total(key):
            return sum(row[key] for row in group)
        print(f"{model:7} {condition:9} {len(group):>4} {total('score') / len(group):>6.0%} {total('calls'):>6} "
              f"{total('map_calls'):>4} {total('tool_chars'):>10} {total('input'):>9} {total('output'):>7} "
              f"{total('cost'):>7.3f} {total('seconds'):>5}")
    print("\nMissed:")
    for group in groups.values():
        for row in group:
            if row["missing"]:
                print(f"  {row['key']:10} {row['model']:6} {row['condition']:8} {row['missing']}")
    for row in errors:
        print("ERROR", row)


if __name__ == "__main__":
    if sys.argv[1] == "--report":
        report(sys.argv[2])
        sys.exit()
    snapshot()
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    models = sys.argv[2].split(",")
    conditions = sys.argv[3].split(",") if len(sys.argv) > 3 else ["plain", "map"]
    keys = sys.argv[4].split(",") if len(sys.argv) > 4 else list(QUESTIONS)
    jobs = [(m, c, k) for m in models for c in conditions for k in keys]
    rows = []
    with concurrent.futures.ThreadPoolExecutor(WORKERS) as pool:
        futures = {pool.submit(run, out, *job): job for job in jobs}
        for future in concurrent.futures.as_completed(futures):
            model, condition, key = futures[future]
            try:
                row = future.result()
            except Exception as error:  # a failed run is reported, not hidden
                row = {"key": key, "error": str(error)[:300]}
            row.update(model=model, condition=condition)
            rows.append(row)
            print(json.dumps(row), flush=True)
    (out / "rows.json").write_text(json.dumps(rows, indent=1), encoding="utf8")
    report(out)
