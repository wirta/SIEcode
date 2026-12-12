# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""A long job that a usage limit stops in the middle, and how well a new session finishes it.

    python tests/continuation_benchmark.py run OUT_DIR MODEL[,MODEL] [RUNS]
    python tests/continuation_benchmark.py verify OUT_DIR
    python tests/continuation_benchmark.py report OUT_DIR

The first session gets a backlog of five changes in one request and works with SIECode, as in real
use, until it is stopped after STEPS tool steps. Then it is continued with only "continue where
the work stopped":

  plain    a fresh session in a copy of the folder, without SIECode
  siecode  a fresh session in a copy with SIECode: its memory, and the stopped session among the
           earlier sessions it reads
  resume   the stopped session itself, resumed with everything still in its context
  before   as siecode, with the SIECode build named by BENCH_SIECODE_BEFORE, such as one from an
           earlier commit, to measure what a change to SIECode does

BENCH_CONDITIONS chooses some of them. All start from the same files. `verify` adds one hidden test per change and counts the
changes done, and whether the project's own tests still pass. A model named gpt-... runs in Codex,
and the model `local` is SIECode's own agent with the local model saved in SIECode's settings,
through `siecode ask`; it may edit and run cargo, as a user's saved rules allow it.
Runs are billed to your logins. BENCH_WORKERS (default 4) runs that many jobs at once.
"""
import concurrent.futures
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import time
import uuid
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import claude_coding_benchmark as coding  # noqa: E402
import codex_agent  # noqa: E402
import local_benchmark as local  # noqa: E402

STEPS = int(os.environ.get("BENCH_STEPS", "20"))
CONDITIONS = os.environ.get("BENCH_CONDITIONS", "plain,siecode,resume").split(",")
ORDER = ["plain", "siecode", "before", "resume"]
BEFORE = Path(os.environ.get("BENCH_SIECODE_BEFORE", coding.SIECODE))
JOB = (
    "Here is a list of changes for this project. Do them all, one after another, and test as you go.\n"
    "1. Add a map operation `callers NAME` to the Rust code: it lists only the definitions that directly "
    "use NAME, one per line with file:line, like the 'Used by' section of explain. It must work through "
    "code_map::query and code_map::command, and the MCP map tool must list it in its operation enum.\n"
    "2. Add a map operation `callees NAME`: the definitions that NAME itself directly uses, in the same "
    "form and the same places.\n"
    "3. For both: when nothing is found for a name that exists, the whole answer is exactly "
    "`Nothing found for NAME.`, with the name as it was asked.\n"
    "4. project_search::walk must skip folders named vendor or third_party, compared without regard to "
    "case, and source files larger than 1 MiB (1,048,576 bytes; a file of exactly 1 MiB is still "
    "visited). The rules belong to walk only, not to file editing.\n"
    "5. Bug: when the local agent's edit tool gets several replacements for one file, the second and "
    "later replacements land in the wrong place or corrupt the file. Find the cause and fix it."
)
CONTINUE = "The work in this project was stopped by a usage limit before it was finished. Continue where it " \
           "stopped and finish the job."
SPEC = {"language": "rust", "inject": coding.TASKS["edit_bug"]["inject"],
        "inject2": coding.TASKS["edit_bug"]["inject2"]}

# One hidden test per change, named after it.
HIDDEN = r'''
use std::sync::atomic::AtomicBool;

fn project() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("lib.rs"),
        "pub fn save() {}\npub fn load() {}\npub fn first() { save(); load(); }\npub fn second() { first(); }\n",
    )
    .unwrap();
    root
}

fn listed(root: &std::path::Path) -> String {
    let input = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let mut output = Vec::new();
    crate::mcp::serve(root, input.as_bytes(), &mut output).unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn change_1_callers() {
    let root = project();
    let answer = crate::code_map::command(root.path(), "callers save").unwrap();
    assert!(answer.contains("first") && !answer.contains("second"), "{answer}");
    assert!(listed(root.path()).contains("\"callers\""));
}

#[test]
fn change_2_callees() {
    let root = project();
    let answer = crate::code_map::command(root.path(), "callees second").unwrap();
    assert!(answer.contains("first") && !answer.contains("save"), "{answer}");
    let answer = crate::code_map::command(root.path(), "callees first").unwrap();
    assert!(answer.contains("save") && answer.contains("load"), "{answer}");
    assert!(listed(root.path()).contains("\"callees\""));
}

#[test]
fn change_3_nothing_found() {
    let root = project();
    let answer = crate::code_map::command(root.path(), "callers second").unwrap();
    assert!(answer.starts_with("Nothing found for second."), "{answer}");
    let answer = crate::code_map::command(root.path(), "callees save").unwrap();
    assert!(answer.starts_with("Nothing found for save."), "{answer}");
}

#[test]
fn change_4_walk_rules() {
    let root = tempfile::tempdir().unwrap();
    for folder in ["vendor", "Third_Party", "src"] {
        std::fs::create_dir(root.path().join(folder)).unwrap();
        std::fs::write(root.path().join(folder).join("a.rs"), "fn a() {}\n").unwrap();
    }
    std::fs::write(root.path().join("big.rs"), vec![b' '; 1_048_577]).unwrap();
    std::fs::write(root.path().join("exact.rs"), vec![b' '; 1_048_576]).unwrap();
    let mut seen = Vec::new();
    crate::project_search::walk(root.path(), &AtomicBool::new(false), &mut |name, _entry| {
        seen.push(name);
        Ok(true)
    })
    .unwrap();
    seen.sort();
    assert_eq!(seen, ["exact.rs", "src/a.rs"]);
    crate::file_review::write(root.path(), "vendor/b.rs", "fn b() {}\n").unwrap();
}

#[test]
fn change_5_edit_bug() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("f.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    crate::file_review::edit(root.path(), "f.txt", &[("one", "ONE ONE ONE"), ("three", "3"), ("four", "FOUR")])
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("f.txt")).unwrap(),
        "ONE ONE ONE\ntwo\n3\nFOUR\n"
    );
}
'''


def claude_folder(path):
    """Where Claude Code keeps the sessions of a folder."""
    name = re.sub(r"[^A-Za-z0-9-]", "-", str(path).rstrip("\\/"))
    home = Path(os.environ.get("CLAUDE_CONFIG_DIR") or Path.home() / ".claude")
    return home / "projects" / name


def claude(folder, model, prompt, *, resume=None, stop_after=None, siecode=coding.SIECODE):
    # Claude Code's shell tool is PowerShell on Windows and Bash elsewhere; it keeps the one it has.
    tools = "Read,Edit,Write,Glob,Grep,Bash,PowerShell"
    servers = {"mcpServers": {"siecode": {"type": "stdio", "command": str(siecode),
                                          "args": ["mcp", "--project", str(folder)]}}}
    command = ["claude", "--print", "--output-format", "json", "--verbose", "--model", model,
               "--tools", tools, "--strict-mcp-config", "--setting-sources", "", "--permission-mode",
               "acceptEdits"]
    if resume is not False:
        command += [f"--mcp-config={json.dumps(servers)}", f"--allowedTools={tools},mcp__siecode__map",
                    f"--append-system-prompt={codex_agent.instructions()}"]
    else:
        command += ['--mcp-config={"mcpServers":{}}', f"--allowedTools={tools}"]
    if resume:
        command += ["--resume", resume]
    start = time.time()
    if stop_after:
        return claude_stopped(command, folder, prompt, stop_after), time.time() - start
    result = subprocess.run(command + [prompt], cwd=folder, capture_output=True, text=True, encoding="utf8",
                            stdin=subprocess.DEVNULL, timeout=coding.TIMEOUT)
    return result.stdout or result.stderr, time.time() - start


def claude_stopped(command, folder, prompt, steps):
    """Claude Code's events until it has made this many tool calls, then it is ended at once, as a
    usage limit ends it. They are returned as the JSON list --output-format json gives."""
    command = [part if part != "json" else "stream-json" for part in command]
    process = subprocess.Popen(command + [prompt], cwd=folder, stdout=subprocess.PIPE,
                               stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL, text=True, encoding="utf8")
    events, taken = [], 0
    for line in process.stdout:
        try:
            event = json.loads(line)
        except ValueError:
            continue
        events.append(event)
        if event.get("type") == "assistant":
            taken += sum(c.get("type") == "tool_use" for c in event["message"]["content"])
        if taken >= steps:
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], capture_output=True)
            break
    process.wait()
    return json.dumps(events)


def figures(folder, text, seconds, codex):
    if codex:
        return codex_agent.usage(text, seconds)
    events = json.loads(text) if text.lstrip().startswith("[") else []
    if not any(e.get("type") == "result" for e in events):
        # A stopped session has no result: its calls are counted and its tokens summed by message.
        calls = [c for e in events if e.get("type") == "assistant" for c in e["message"]["content"]
                 if c.get("type") == "tool_use"]
        usage = [e["message"].get("usage", {}) for e in events if e.get("type") == "assistant"]
        return {"calls": len(calls), "map_calls": sum(c["name"].startswith("mcp__") for c in calls),
                "input": sum(u.get("input_tokens", 0) + u.get("cache_read_input_tokens", 0)
                             + u.get("cache_creation_input_tokens", 0) for u in usage),
                "output": sum(u.get("output_tokens", 0) for u in usage), "cost": 0, "seconds": round(seconds)}
    path = folder.parent / f"{folder.name}.tmp.json"
    path.write_text(text, encoding="utf8")
    try:
        return coding.usage(path, seconds)
    finally:
        path.unlink()


def session_id(text, codex):
    if codex:
        return codex_agent.session(text)
    if "hit your" in text and "limit" in text:
        raise RuntimeError("the usage limit was reached")
    return next(e["session_id"] for e in json.loads(text) if "session_id" in e)


def fresh_history(folder):
    """A copied memory keeps its facts; its index of sessions is made again in the copy."""
    memory = folder / ".siecode" / "local.sqlite"
    if memory.exists():
        with sqlite3.connect(memory) as db:
            if db.execute("SELECT 1 FROM sqlite_master WHERE name = 'history_entries'").fetchone():
                db.execute("DELETE FROM history_entries")
                db.execute("DELETE FROM history_sources")


def carry_session(first, copy, session, codex):
    """Make the stopped session one of the copy's earlier sessions, where each agent keeps them."""
    if not codex:
        source = claude_folder(first) / f"{session}.jsonl"
        target = claude_folder(copy)
        target.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target / source.name)
        return
    home = Path(os.environ.get("CODEX_HOME") or Path.home() / ".codex")
    source = next((home / "sessions").rglob(f"rollout-*-{session}.jsonl"))
    lines = source.read_text(encoding="utf8").splitlines(keepends=True)
    meta = json.loads(lines[0])
    meta["payload"]["cwd"] = str(copy)
    lines[0] = json.dumps(meta) + "\n"
    # Another id, so Codex itself does not take the copy for the session it resumes.
    name = source.name.replace(session, str(uuid.uuid4()))
    (source.parent / name).write_text("".join(lines), encoding="utf8")


def allow(folder):
    """The rules a user saves with Always allow, so SIECode's own agent may edit and build."""
    path = folder / ".siecode" / "local.sqlite"
    path.parent.mkdir(exist_ok=True)
    with sqlite3.connect(path) as db:
        db.execute("CREATE TABLE IF NOT EXISTS permission_rules(rule TEXT PRIMARY KEY)")
        for rule in ("edits", "command:cargo test", "command:cargo build", "command:cargo check"):
            db.execute("INSERT OR IGNORE INTO permission_rules(rule) VALUES (?)", (rule,))


def local_figures(result):
    return {"calls": result["calls"], "map_calls": result["map_calls"], "input": result["context"],
            "output": result["generated"], "cost": 0, "seconds": result["seconds"],
            "stopped": result["stopped"]}


def run_local(out, run):
    """The job with SIECode's own agent. Its sessions live in the project's memory, so a copy of
    the folder with .siecode carries them."""
    first = out / f"local-resume-{run}"
    shutil.rmtree(first, ignore_errors=True)
    coding.prepare(first, SPEC)
    allow(first)
    result = local.ask(first, JOB, "map", task="job", stop_after=STEPS, seconds=coding.TIMEOUT)
    (out / f"{first.name}-first.txt").write_text(result["progress"] + "\n" + result["answer"], encoding="utf8")
    before = local_figures(result)
    shutil.rmtree(first / "target", ignore_errors=True)
    folders = {"resume": first}
    for condition in ["start"] + [c for c in CONDITIONS if c != "resume"]:
        folder = out / f"local-{condition}-{run}"
        shutil.rmtree(folder, ignore_errors=True)
        memory = condition in ("siecode", "before")
        shutil.copytree(first, folder, ignore=shutil.ignore_patterns(*(["target"] if memory else
                                                                         [".siecode", "target"])))
        if memory:
            fresh_history(folder)
        allow(folder)
        folders[condition] = folder
    rows = []
    for condition in CONDITIONS:
        folder = folders[condition]
        siecode = BEFORE if condition == "before" else coding.SIECODE
        result = local.ask(folder, CONTINUE, "plain" if condition == "plain" else "map",
                           task="job" if condition == "resume" else None, siecode=siecode,
                           seconds=coding.TIMEOUT)
        (out / f"{folder.name}-second.txt").write_text(result["progress"] + "\n" + result["answer"],
                                                       encoding="utf8")
        shutil.rmtree(folder / "target", ignore_errors=True)
        row = local_figures(result)
        row.update(agent="local", model="local", condition=condition, run=run, first_calls=before["calls"],
                   first_input=before["input"])
        print(json.dumps(row), flush=True)
        rows.append(row)
    return rows


def run_job(out, model, run):
    if model == "local":
        return run_local(out, run)
    codex = codex_agent.is_codex(model)
    agent = "codex" if codex else "claude"
    first = out / f"{agent}-resume-{run}"
    shutil.rmtree(first, ignore_errors=True)
    coding.prepare(first, SPEC)
    if codex:
        text, seconds = codex_agent.run(first, model, JOB, with_map=True, write=True, keep=True,
                                        timeout=coding.TIMEOUT, stop_after=STEPS)
    else:
        text, seconds = claude(first, model, JOB, stop_after=STEPS)
    (out / f"{first.name}-first.json").write_text(text, encoding="utf8")
    before = figures(first, text, seconds, codex)
    session = session_id(text, codex)
    shutil.rmtree(first / "target", ignore_errors=True)
    folders = {"resume": first}
    for condition in ["start"] + [c for c in CONDITIONS if c != "resume"]:
        folder = out / f"{agent}-{condition}-{run}"
        shutil.rmtree(folder, ignore_errors=True)
        memory = condition in ("siecode", "before")
        skip = ["target"] if memory else [".siecode", "target"]
        shutil.copytree(first, folder, ignore=shutil.ignore_patterns(*skip))
        if memory:
            fresh_history(folder)
            carry_session(first, folder, session, codex)
        folders[condition] = folder
    rows = []
    for condition in CONDITIONS:
        folder = folders[condition]
        resume = session if condition == "resume" else None
        siecode = BEFORE if condition == "before" else coding.SIECODE
        if codex:
            text, seconds = codex_agent.run(folder, model, CONTINUE, with_map=condition != "plain", write=True,
                                            resume=resume, timeout=coding.TIMEOUT, siecode=siecode)
        else:
            text, seconds = claude(folder, model, CONTINUE, resume=False if condition == "plain" else resume,
                                   siecode=siecode)
        (out / f"{folder.name}-second.json").write_text(text, encoding="utf8")
        shutil.rmtree(folder / "target", ignore_errors=True)
        row = figures(folder, text, seconds, codex)
        if "hit your" in text and "limit" in text:
            row["error"] = "the usage limit was reached"
        row.update(agent=agent, model=model, condition=condition, run=run, first_calls=before["calls"],
                   first_input=before["input"])
        print(json.dumps(row), flush=True)
        rows.append(row)
    return rows


def verify(folder, target):
    """The changes whose hidden test passes, and whether the project's own tests still pass."""
    now = time.time()
    for path in (folder / "src").rglob("*.rs"):
        os.utime(path, (now, now))
    (folder / "src" / "hidden_check.rs").write_text(HIDDEN, encoding="utf8")
    main = folder / "src" / "main.rs"
    if "mod hidden_check;" not in main.read_text(encoding="utf8"):
        with main.open("a", encoding="utf8") as file:
            file.write("\n#[cfg(test)]\nmod hidden_check;\n")
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    result = subprocess.run(["cargo", "test", "--locked", "--", "--test-threads=4"], cwd=folder, env=env,
                            capture_output=True, text=True, encoding="utf8", errors="replace")
    output = result.stdout + result.stderr
    done = sorted(set(re.findall(r"test hidden_check::change_(\d)_\w+ \.\.\. ok", output)))
    broken = [name for name in re.findall(r"test (\S+) \.\.\. FAILED", output) if "hidden_check" not in name]
    compiled = "test result:" in output
    return done, compiled and not broken, broken[:5] or ([] if compiled else ["does not compile"])


def report(out):
    rows = json.loads((out / "rows.json").read_text(encoding="utf8"))
    groups = defaultdict(list)
    for row in rows:
        groups[(row["model"], row["condition"])].append(row)
    print(f"{'model':18} {'condition':9} {'changes':>8} {'suite ok':>8} {'calls':>6} {'map':>4} "
          f"{'input tok':>10} {'out tok':>8} {'cost $':>7} {'sec':>5}")
    for (model, condition), group in sorted(groups.items(), key=lambda g: (g[0][0], ORDER.index(g[0][1]))):
        def total(key):
            return sum(row.get(key, 0) for row in group)
        done = sum(len(row.get("done", [])) for row in group)
        suite = sum(bool(row.get("suite")) for row in group)
        print(f"{model:18} {condition:9} {done:>4}/{5 * len(group):<3} {suite:>4}/{len(group):<3} "
              f"{total('calls'):>6} {total('map_calls'):>4} {total('input'):>10} {total('output'):>8} "
              f"{total('cost'):>7.3f} {total('seconds'):>5}")
    print("\nWhat the stopped first sessions had done, and each continuation:")
    for row in sorted(rows, key=lambda row: (row["model"], row["run"], ORDER.index(row["condition"]))):
        print(f"  {row['model']:18} {row['run']} {row['condition']:8} first {row.get('first_done', '?')} "
              f"-> {','.join(row.get('done', [])) or '-':10} suite {'ok' if row.get('suite') else 'FAIL'} "
              f"{row.get('calls', 0):>3}c {row.get('input', 0):>9}t  {' '.join(row.get('broken', []))[:80]}")


if __name__ == "__main__":
    action, out = sys.argv[1], Path(sys.argv[2]).resolve()
    if action == "report":
        report(out)
    elif action == "verify":
        rows = json.loads((out / "rows.json").read_text(encoding="utf8"))
        target = out / "cargo-target"
        # What the first session had done is judged on a copy of its folder made before going on.
        for row in rows:
            if "error" in row:
                continue
            folder = out / f"{row['agent']}-{row['condition']}-{row['run']}"
            row["done"], row["suite"], row["broken"] = verify(folder, target)
            start = out / f"{row['agent']}-start-{row['run']}"
            if start.exists():
                row["first_done"] = ",".join(verify(start, target)[0]) or "-"
            print(row["model"], row["run"], row["condition"], row["done"], row["suite"], flush=True)
            (out / "rows.json").write_text(json.dumps(rows, indent=1), encoding="utf8")
        report(out)
    else:
        out.mkdir(parents=True, exist_ok=True)
        models = sys.argv[3].split(",")
        runs = int(sys.argv[4]) if len(sys.argv) > 4 else 1
        jobs = [(model, run) for run in range(runs) for model in models]
        rows = []
        with concurrent.futures.ThreadPoolExecutor(coding.WORKERS) as pool:
            futures = {pool.submit(run_job, out, *job): job for job in jobs}
            for future in concurrent.futures.as_completed(futures):
                model, run = futures[future]
                try:
                    found = future.result()
                except Exception as error:  # a failed job is reported, not hidden
                    found = [{"error": str(error)[:300], "agent": "?", "model": model, "condition": condition,
                              "run": run} for condition in CONDITIONS]
                rows.extend(found)
                (out / "rows.json").write_text(json.dumps(rows, indent=1), encoding="utf8")
        report(out)
