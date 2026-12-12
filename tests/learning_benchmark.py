# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Whether what was done in a project before makes a later, different task cheaper and better.

    python tests/learning_benchmark.py run OUT_DIR MODEL[,MODEL] [TASK[,...]|all] [RUNS]
    python tests/learning_benchmark.py verify OUT_DIR
    python tests/learning_benchmark.py report OUT_DIR

Each task has two requests. A first session does the first with SIECode attached. A second session
then gets a different request that needs what the first found out or was told, without any mention
of it. Both sessions work as in real use: they read, edit and run commands. The second session runs
three times on the same code:

  plain    a copy of the first session's folder without SIECode
  map      a copy with SIECode, but with no memory: no facts, no earlier sessions
  memory   a copy with SIECode and what the first session left: its memory and its session
  before   as memory, with the SIECode build named by BENCH_SIECODE_BEFORE, such as one from an
           earlier commit, to measure what a change to SIECode does

BENCH_CONDITIONS chooses some of them. Agents find earlier sessions by the folder's path, so the
first session is carried into the memory copies, and only they can see it. `verify` judges the second session's work with a
hidden test and the whole test suite, as tests/claude_coding_benchmark.py does. A model named
gpt-... runs in Codex. Runs are billed to your logins. BENCH_WORKERS (default 4) runs that many
tasks at once.
"""
import concurrent.futures
import json
import os
import shutil
import subprocess
import sys
import time
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import claude_coding_benchmark as coding  # noqa: E402
import codex_agent  # noqa: E402
import continuation_benchmark as continuation  # noqa: E402

CONDITIONS = os.environ.get("BENCH_CONDITIONS", "plain,map,memory").split(",")
ORDER = ["plain", "map", "memory", "before"]
BEFORE = Path(os.environ.get("BENCH_SIECODE_BEFORE", coding.SIECODE))
EDIT_TESTS = r'''
#[test]
fn several_edits_apply_in_order() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("f.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    crate::file_review::edit(root.path(), "f.txt", &[("one", "ONE ONE ONE"), ("three", "3"), ("four", "FOUR")])
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("f.txt")).unwrap(),
        "ONE ONE ONE\ntwo\n3\nFOUR\n"
    );
}

#[test]
fn a_later_edit_can_change_what_an_earlier_one_wrote() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("g.txt"), "alpha\nbeta\n").unwrap();
    crate::file_review::edit(root.path(), "g.txt", &[("alpha", "gamma"), ("gamma\nbeta", "delta")]).unwrap();
    assert_eq!(std::fs::read_to_string(root.path().join("g.txt")).unwrap(), "delta\n");
}
'''

TASKS = {
    # How a map operation is wired through, and a rule that only the user's words hold.
    "map_operation": {
        "first": coding.TASKS["callers"]["prompt"] + " A rule for this and every later map operation: "
                 "when it finds nothing for a name that exists, the whole answer is exactly "
                 "`Nothing found for NAME.`, with the name as it was asked.",
        "second": "Add a `callees` operation to the project map in the Rust code: `callees NAME` lists the "
                  "definitions that NAME itself directly uses, one per line with file:line. Make it "
                  "available everywhere the map's other operations are.",
        "language": "rust",
        "test": r'''
#[test]
fn callees_lists_direct_uses() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("lib.rs"),
        "pub fn save() {}\npub fn load() {}\npub fn first() { save(); load(); }\npub fn second() { first(); }\n",
    )
    .unwrap();
    let _ = AtomicBool::new(false);
    let answer = crate::code_map::command(root.path(), "callees second").unwrap();
    assert!(answer.contains("first"), "{answer}");
    assert!(!answer.contains("save"), "{answer}");
    let answer = crate::code_map::command(root.path(), "callees first").unwrap();
    assert!(answer.contains("save") && answer.contains("load"), "{answer}");
    let answer = crate::code_map::command(root.path(), "callees save").unwrap();
    assert!(answer.starts_with("Nothing found for save."), "{answer}");
    let input = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let mut output = Vec::new();
    crate::mcp::serve(root.path(), input.as_bytes(), &mut output).unwrap();
    assert!(String::from_utf8(output).unwrap().contains("\"callees\""));
}
''',
    },
    # A bug's cause found from one symptom; the second request reports another symptom of it.
    "edit_bug": {
        "first": "Bug report: when the local agent's edit tool gets several replacements for one file, the "
                 "second and later replacements land in the wrong place or corrupt the file. A single "
                 "replacement works. Find the cause in the Rust code and explain it, but do not change "
                 "anything yet: I want to review it first.",
        "second": "Bug report: when one call of the local agent's edit tool replaces text that an earlier "
                  "replacement in the same call wrote, it fails with 'expected exactly one matching block, "
                  "found 0', although that text is in the file after the first replacement. Fix it.",
        "language": "rust",
        "inject": coding.TASKS["edit_bug"]["inject"],
        "inject2": coding.TASKS["edit_bug"]["inject2"],
        "test": EDIT_TESTS,
    },
    # The Python index learned through a bug fix, then changed. Less carries over here.
    "python_index": {
        "first": coding.TASKS["camel_bug"]["prompt"],
        "second": coding.TASKS["path_prefix"]["prompt"],
        "language": "python",
        "inject": coding.TASKS["camel_bug"]["inject"],
        "test": coding.TASKS["path_prefix"]["test"],
    },
}


def session(folder, model, prompt, with_map, keep, siecode=coding.SIECODE):
    """One session in the folder, as in real use: its output and the coding benchmark's figures.
    The model `local` is SIECode's own agent with the local model, through `siecode ask`."""
    if model == "local":
        result = continuation.local.ask(folder, prompt, "map" if with_map else "plain", siecode=siecode,
                                        seconds=coding.TIMEOUT)
        shutil.rmtree(folder / "target", ignore_errors=True)
        return result["progress"] + "\n" + result["answer"], continuation.local_figures(result)
    if codex_agent.is_codex(model):
        text, seconds = codex_agent.run(folder, model, prompt, with_map=with_map, write=True, keep=keep,
                                        timeout=coding.TIMEOUT, siecode=siecode)
        row = codex_agent.usage(text, seconds)
    else:
        # Claude Code's shell tool is PowerShell on Windows and Bash elsewhere; it keeps the one it has.
        tools = "Read,Edit,Write,Glob,Grep,Bash,PowerShell"
        command = ["claude", "--print", "--output-format", "json", "--verbose", "--model", model,
                   "--tools", tools, "--strict-mcp-config", "--setting-sources", "",
                   "--permission-mode", "acceptEdits"]
        if with_map:
            servers = {"mcpServers": {"siecode": {"type": "stdio", "command": str(siecode),
                                                  "args": ["mcp", "--project", str(folder)]}}}
            command += [f"--mcp-config={json.dumps(servers)}", f"--allowedTools={tools},mcp__siecode__map",
                        f"--append-system-prompt={codex_agent.instructions()}"]
        else:
            command += ['--mcp-config={"mcpServers":{}}', f"--allowedTools={tools}"]
        start = time.time()
        result = subprocess.run(command + [prompt], cwd=folder, capture_output=True, text=True,
                                encoding="utf8", stdin=subprocess.DEVNULL, timeout=coding.TIMEOUT)
        text = result.stdout or result.stderr
        path = folder.parent / f"{folder.name}.tmp.json"
        path.write_text(text, encoding="utf8")
        row = coding.usage(path, time.time() - start)
        path.unlink()
    # What a session built is not part of the project, and is large.
    shutil.rmtree(folder / "target", ignore_errors=True)
    return text, row


def map_use(text):
    """The map operations a session asked, and what came back from the project's memory."""
    asked = []
    if text.lstrip().startswith("["):
        events = json.loads(text)
        results = {c["tool_use_id"]: json.dumps(c.get("content")) for e in events if e.get("type") == "user"
                   and isinstance(e["message"]["content"], list) for c in e["message"]["content"]
                   if c.get("type") == "tool_result"}
        for event in events:
            if event.get("type") != "assistant":
                continue
            for call in event["message"]["content"]:
                if call.get("type") == "tool_use" and call["name"].startswith("mcp__siecode"):
                    asked.append((call["input"], results.get(call["id"], "")))
    else:
        for event in codex_agent.events(text):
            item = event.get("item", {})
            if event.get("type") == "item.completed" and item.get("type") == "mcp_tool_call" \
                    and item.get("server") == "siecode":
                asked.append((item.get("arguments") or {}, json.dumps(item.get("result"))))
    if not asked and not text.lstrip().startswith(("[", "{")):
        # SIECode's own agent reports each map call as a progress line: `map` and either its
        # arguments or only what it is about.
        operations = []
        for line in text.splitlines():
            if line.startswith("map "):
                try:
                    operations.append(json.loads(line[4:]).get("operation", "map"))
                except ValueError:
                    operations.append("map")
        return {"operations": operations, "learned": operations.count("learn"), "saw_facts": 0,
                "saw_work": 0, "saw_history": sum(op in ("history", "message") for op in operations)}
    operations = [str(arguments.get("operation", "?")) for arguments, _ in asked]
    return {
        "operations": operations,
        "learned": sum(op == "learn" for op in operations),
        "saw_facts": sum("Learned (" in result for _, result in asked),
        "saw_work": sum("Earlier work on this" in result for _, result in asked),
        "saw_history": sum(op in ("history", "message") for op in operations),
    }


def folder_name(agent, condition, task, run):
    return f"{agent}-{condition}-{task}-{run}"


def run_task(out, model, task, run):
    spec = TASKS[task]
    agent = "local" if model == "local" else "codex" if codex_agent.is_codex(model) else "claude"
    first = out / folder_name(agent, "first", task, run)
    shutil.rmtree(first, ignore_errors=True)
    coding.prepare(first, spec)
    if agent == "local":
        continuation.allow(first)
    text, row = session(first, model, spec["first"], with_map=True, keep=True)
    (out / f"{first.name}-first.json").write_text(text, encoding="utf8")
    before = {**row, **map_use(text)}
    session_id = None if agent == "local" else continuation.session_id(text, agent == "codex")
    # The same code for every condition: the first session's folder as it left it.
    folders = {}
    for condition in CONDITIONS:
        folder = out / folder_name(agent, condition, task, run)
        shutil.rmtree(folder, ignore_errors=True)
        memory = condition in ("memory", "before")
        skip = ["target"] if memory else [".siecode", "target"]
        shutil.copytree(first, folder, ignore=shutil.ignore_patterns(*skip))
        if memory:
            continuation.fresh_history(folder)
            # SIECode's own agent keeps its sessions in the copied memory.
            if session_id:
                continuation.carry_session(first, folder, session_id, agent == "codex")
        if agent == "local":
            continuation.allow(folder)
        folders[condition] = folder
    rows = []
    for condition in CONDITIONS:
        folder = folders[condition]
        siecode = BEFORE if condition == "before" else coding.SIECODE
        text, row = session(folder, model, spec["second"], with_map=condition != "plain", keep=False,
                            siecode=siecode)
        (out / f"{folder.name}-second.json").write_text(text, encoding="utf8")
        row.update(map_use(text), agent=agent, model=model, condition=condition, task=task, run=run,
                   first_learned=before["learned"], first_calls=before["calls"], first_input=before["input"])
        print(json.dumps(row), flush=True)
        rows.append(row)
    return rows


def report(out):
    rows = json.loads((out / "rows.json").read_text(encoding="utf8"))
    groups = defaultdict(list)
    for row in rows:
        groups[(row["model"], row["condition"])].append(row)
    print("Second sessions:")
    print(f"{'model':18} {'condition':9} {'solved':>7} {'calls':>6} {'map':>4} {'history':>7} {'facts':>5} "
          f"{'work':>5} {'input tok':>9} {'out tok':>8} {'cost $':>7} {'sec':>5}")
    for (model, condition), group in sorted(groups.items(), key=lambda g: (g[0][0], ORDER.index(g[0][1]))):
        def total(key):
            return sum(row.get(key, 0) for row in group)
        solved = sum(bool(row.get("passed")) for row in group)
        print(f"{model:18} {condition:9} {solved:>3}/{len(group):<3} {total('calls'):>6} {total('map_calls'):>4} "
              f"{total('saw_history'):>7} {total('saw_facts'):>5} {total('saw_work'):>5} {total('input'):>9} "
              f"{total('output'):>8} {total('cost'):>7.3f} {total('seconds'):>5}")
    print("\nFirst sessions: facts kept with learn")
    for row in rows:
        if row["condition"] == CONDITIONS[-1]:
            print(f"  {row['task']:14} {row.get('run', 0)} {row['model']:18} learn {row['first_learned']}, "
                  f"{row['first_calls']} calls, {row['first_input']} input tokens")
    print()
    for row in sorted(rows, key=lambda row: (row["task"], row["model"], row.get("run", 0),
                                             ORDER.index(row["condition"]))):
        mark = "PASS" if row.get("passed") else "FAIL"
        print(f"  {row['task']:14} {row.get('run', 0)} {row['model']:18} {row['condition']:7} {mark} "
              f"{row.get('calls', 0):>3}c {row.get('input', 0):>8}t {row.get('seconds', 0):>4}s  "
              f"{' '.join(row.get('operations', []))[:60]}  {row.get('why', row.get('error', ''))[:80]}")


if __name__ == "__main__":
    action, out = sys.argv[1], Path(sys.argv[2]).resolve()
    if action == "report":
        report(out)
    elif action == "verify":
        rows = json.loads((out / "rows.json").read_text(encoding="utf8"))
        for row in rows:
            if "error" not in row:
                folder = out / folder_name(row["agent"], row["condition"], row["task"], row.get("run", 0))
                row["passed"], row["why"] = coding.verify_one(folder, TASKS[row["task"]], out / "cargo-target")
                print(row["task"], row["model"], row["condition"], row["passed"], row["why"], flush=True)
                (out / "rows.json").write_text(json.dumps(rows, indent=1), encoding="utf8")
        report(out)
    else:
        out.mkdir(parents=True, exist_ok=True)
        models = sys.argv[3].split(",")
        tasks = sys.argv[4].split(",") if len(sys.argv) > 4 and sys.argv[4] != "all" else list(TASKS)
        runs = int(sys.argv[5]) if len(sys.argv) > 5 else 1
        jobs = [(model, task, run) for run in range(runs) for model in models for task in tasks]
        rows = []
        with concurrent.futures.ThreadPoolExecutor(coding.WORKERS) as pool:
            futures = {pool.submit(run_task, out, *job): job for job in jobs}
            for future in concurrent.futures.as_completed(futures):
                model, task, run = futures[future]
                try:
                    found = future.result()
                except Exception as error:  # a failed task is reported, not hidden
                    found = [{"error": str(error)[:300], "agent": "?", "model": model, "condition": condition,
                              "task": task, "run": run, "first_learned": 0, "first_calls": 0,
                              "first_input": 0} for condition in CONDITIONS]
                rows.extend(found)
                (out / "rows.json").write_text(json.dumps(rows, indent=1), encoding="utf8")
        report(out)
