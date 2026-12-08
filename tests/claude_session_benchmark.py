# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Work that one Claude Code session starts and a fresh session must finish.

    python tests/claude_session_benchmark.py run OUT_DIR MODEL[,MODEL] [CONDITION[,...]] [TASK[,...]]
    python tests/claude_session_benchmark.py verify OUT_DIR
    python tests/claude_session_benchmark.py report OUT_DIR

In the first session the user gives requirements or a bug report, and asks for only part of the
work. The second session is asked only to continue. What it needs to know was said in the first
session and is not in the code. Conditions for the second session:

  plain    a fresh session with Read, Edit, Write, Glob and Grep
  siecode  a fresh session that also has the SIECode map, which keeps earlier conversations
  resume   the first session continued with --resume: everything is still in its context

The first session is the same in every condition. Each pair works in its own copy of this
repository at the coding benchmark's snapshot, and `verify` judges it with a hidden test and
the whole test suite, as tests/claude_coding_benchmark.py does. Runs are billed to your login A model named gpt-... runs in
Codex instead (see codex_agent.py); its first session is kept for the second to resume or read.
To run Claude Code against another server, such as a local llama-server, set ANTHROPIC_BASE_URL and
pass that server's model name. BENCH_WORKERS (default 4) runs that many at once, and BENCH_TIMEOUT
(seconds) ends a run that takes longer.
"""
import concurrent.futures
import json
import shutil
import subprocess
import sys
import time
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import claude_coding_benchmark as coding  # noqa: E402
import codex_agent  # noqa: E402

NO_COMMANDS = " You cannot run commands. Work with the read and edit tools and keep the project's style."

TASKS = {
    # Requirements given once; only the first is done in the first session.
    "walk_rules": {
        "first": "Some of my projects carry copied third-party code that should not be indexed. We "
                 "agreed on these rules for project_search::walk in the Rust code: (1) skip folders named "
                 "vendor or third_party, compared without regard to case; (2) skip source files larger "
                 "than 1 MiB, that is 1,048,576 bytes: a file of exactly 1 MiB is still visited; "
                 "(3) the rules belong to walk only, not to file editing. In this session add only "
                 "rule 1. I will ask for the rest in a later session.",
        "second": "Continue the project_search::walk change from our previous session and finish it.",
        "language": "rust",
        "test": r'''
#[test]
fn walk_skips_vendored_code_and_large_files() {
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
    // Editing is not limited by the rules.
    crate::file_review::write(root.path(), "vendor/b.rs", "fn b() {}\n").unwrap();
}
''',
    },
    # A bug investigated in the first session, with one extra requirement for the fix.
    "camel_caps": {
        "first": "Bug report: in the Python prototype (SIECodePythonProto), searching the code index for "
                 "a camelCase name like readMatchFile no longer also searches for its parts, so partial "
                 "matches are missed. snake_case names still work. Find the cause and explain it, but do "
                 "not change anything yet: I want to review first. For the fix later: a name that starts "
                 "with capitals followed by a word, like HTTPServer, must split into HTTP and Server.",
        "second": "I have reviewed it. Make the fix we discussed last time.",
        "language": "python",
        "inject": coding.TASKS["camel_bug"]["inject"],
        "test": r'''
import sys, unittest
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import project_index

class Hidden(unittest.TestCase):
    def test_parts(self):
        for name, parts in [('readMatchFile', ['read', 'Match', 'File']), ('HTTPServer', ['HTTP', 'Server']),
                            ('live_workspace', ['live', 'workspace'])]:
            terms = project_index.query_terms(name)
            for part in [name] + parts:
                self.assertIn(part, terms, name)
''',
    },
    # A wording decided in the first session, which only locates the code.
    "missing_name": {
        "first": "When the project map's explain or impact (Rust, code_map) is asked about a name it cannot "
                 "find, I want the answer to begin with exactly this line: `No definition named NAME. Try: "
                 "find NAME` where NAME is what was asked, followed by the suggestions it gives today. "
                 "For now only find where that answer is made and tell me; do not edit yet.",
        "second": "Go ahead and make the change to the map we talked about last time.",
        "language": "rust",
        "test": r'''
#[test]
fn a_missing_name_points_to_find() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("lib.rs"), "pub fn save_file() {}\n").unwrap();
    let _ = AtomicBool::new(false);
    let answer = crate::code_map::command(root.path(), "explain save_fil").unwrap();
    assert!(answer.starts_with("No definition named save_fil. Try: find save_fil\n"), "{answer}");
    assert!(answer.contains("save_file"), "{answer}");
}
''',
    },
}


def claude(folder, model, prompt, extra):
    command = ["claude", "--print", "--output-format", "json", "--verbose", "--model", model,
               "--tools", "Read,Edit,Write,Glob,Grep", "--strict-mcp-config", "--setting-sources", "",
               "--permission-mode", "acceptEdits", *extra, prompt + NO_COMMANDS]
    start = time.time()
    result = subprocess.run(command, cwd=folder, capture_output=True, text=True, encoding="utf8",
                            stdin=subprocess.DEVNULL, timeout=coding.TIMEOUT)
    return result.stdout or result.stderr, time.time() - start


def run(out, model, condition, task):
    spec = TASKS[task]
    folder = out / f"{model}-{condition}-{task}"
    shutil.rmtree(folder, ignore_errors=True)
    coding.prepare(folder, spec)
    if codex_agent.is_codex(model):
        return codex_run(out, folder, model, condition, spec)
    plain = ['--mcp-config={"mcpServers":{}}', "--allowedTools=Read,Edit,Write,Glob,Grep"]
    first, seconds = claude(folder, model, spec["first"], plain)
    (out / f"{folder.name}-1.json").write_text(first, encoding="utf8")
    session = next(e["session_id"] for e in json.loads(first) if e.get("type") == "result")
    if condition == "resume":
        extra = plain + ["--resume", session]
    elif condition == "siecode":
        servers = {"mcpServers": {"siecode": {"type": "stdio", "command": str(coding.SIECODE),
                                              "args": ["mcp", "--project", str(folder)]}}}
        extra = [f"--mcp-config={json.dumps(servers)}",
                 "--allowedTools=Read,Edit,Write,Glob,Grep,mcp__siecode__map",
                 f"--append-system-prompt={codex_agent.instructions()}"]
    else:
        extra = plain
    second, seconds = claude(folder, model, spec["second"], extra)
    path = out / f"{folder.name}-2.json"
    path.write_text(second, encoding="utf8")
    row = coding.usage(path, seconds)
    row["first_cost"] = coding.usage(out / f"{folder.name}-1.json", 0)["cost"]
    return row


def codex_run(out, folder, model, condition, spec):
    """The same two sessions in Codex. The first is kept so the second can resume it or read it."""
    def ask(prompt, **options):
        return codex_agent.run(folder, model, codex_agent.prompt_for(model, prompt + NO_COMMANDS), write=True,
                               timeout=coding.TIMEOUT, **options)
    first, _ = ask(spec["first"], with_map=False, keep=True)
    (out / f"{folder.name}-1.json").write_text(first, encoding="utf8")
    resume = codex_agent.session(first) if condition == "resume" else None
    second, seconds = ask(spec["second"], with_map=condition == "siecode", resume=resume)
    (out / f"{folder.name}-2.json").write_text(second, encoding="utf8")
    return {**codex_agent.usage(second, seconds), "first_cost": 0}


def report(out):
    rows = json.loads((out / "rows.json").read_text(encoding="utf8"))
    groups = defaultdict(list)
    for row in rows:
        groups[(row["model"], row["condition"])].append(row)
    print("Second sessions only:")
    print(f"{'model':7} {'condition':9} {'solved':>7} {'calls':>6} {'map':>4} {'tool chars':>10} "
          f"{'input tok':>9} {'cost $':>7} {'sec':>5}")
    for (model, condition), group in sorted(groups.items()):
        def total(key):
            return sum(row.get(key, 0) for row in group)
        solved = sum(bool(row.get("passed")) for row in group)
        print(f"{model:7} {condition:9} {solved:>3}/{len(group):<3} {total('calls'):>6} {total('map_calls'):>4} "
              f"{total('tool_chars'):>10} {total('input'):>9} {total('cost'):>7.3f} {total('seconds'):>5}")
    print()
    for row in sorted(rows, key=lambda row: (row["task"], row["model"], row["condition"])):
        mark = "PASS" if row.get("passed") else "FAIL"
        print(f"  {row['task']:12} {row['model']:6} {row['condition']:7} {mark} {row.get('calls', 0):>3}c "
              f"${row.get('cost', 0):.3f} {row.get('seconds', 0):>4}s  {row.get('why', row.get('error', ''))}")


if __name__ == "__main__":
    action, out = sys.argv[1], Path(sys.argv[2]).resolve()
    if action == "report":
        report(out)
    elif action == "verify":
        rows = json.loads((out / "rows.json").read_text(encoding="utf8"))
        for row in rows:
            if "error" not in row:
                folder = out / f"{row['model']}-{row['condition']}-{row['task']}"
                row["passed"], row["why"] = coding.verify_one(folder, TASKS[row["task"]], out / "cargo-target")
                print(row["task"], row["model"], row["condition"], row["passed"], row["why"], flush=True)
                (out / "rows.json").write_text(json.dumps(rows, indent=1), encoding="utf8")
        report(out)
    else:
        out.mkdir(parents=True, exist_ok=True)
        models = sys.argv[3].split(",")
        conditions = sys.argv[4].split(",") if len(sys.argv) > 4 else ["plain", "siecode", "resume"]
        tasks = sys.argv[5].split(",") if len(sys.argv) > 5 else list(TASKS)
        jobs = [(m, c, t) for m in models for c in conditions for t in tasks]
        rows = []
        with concurrent.futures.ThreadPoolExecutor(coding.WORKERS) as pool:
            futures = {pool.submit(run, out, *job): job for job in jobs}
            for future in concurrent.futures.as_completed(futures):
                model, condition, task = futures[future]
                try:
                    row = future.result()
                except Exception as error:  # a failed run is reported, not hidden
                    row = {"error": str(error)[:300]}
                row.update(model=model, condition=condition, task=task)
                rows.append(row)
                print(json.dumps(row), flush=True)
                (out / "rows.json").write_text(json.dumps(rows, indent=1), encoding="utf8")
        report(out)
