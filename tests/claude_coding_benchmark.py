# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Real coding tasks for Claude Code with and without the SIECode map.

    python tests/claude_coding_benchmark.py run OUT_DIR MODEL[,MODEL] [CONDITION[,...]] [TASK[,...]]
    python tests/claude_coding_benchmark.py verify OUT_DIR
    python tests/claude_coding_benchmark.py report OUT_DIR

Each run gets a fresh copy of this repository at SNAPSHOT, with the task's bug injected when there
is one, and may only read and edit files: Read, Edit, Write, Glob, Grep, and the map in the map
condition. `verify` then adds a hidden test to each copy, runs it with the project's whole test
suite, and checks for regressions. Runs use your Claude Code login and are billed to it. A model
named gpt-... runs in Codex instead (see codex_agent.py), in a sandbox that can write the copy.
To run Claude Code against another server, such as a local llama-server, set ANTHROPIC_BASE_URL and
pass that server's model name. BENCH_WORKERS (default 4) runs that many at once, and BENCH_TIMEOUT
(seconds) ends a run that takes longer.
"""
import concurrent.futures
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import time
from collections import defaultdict
from pathlib import Path

import codex_agent

ROOT = Path(__file__).resolve().parent.parent
SNAPSHOT = "38529a9"
PROTOTYPE = ROOT / "benchmark-data" / f"prototype-{SNAPSHOT}.tar"
SIECODE = ROOT / "target" / "release" / "siecode.exe"
SUFFIX = (" You cannot run commands. Make the change with the edit tools, keep the project's style, "
          "and finish with a one-paragraph summary of what you changed.")

WORKERS = int(os.environ.get("BENCH_WORKERS", "4"))
TIMEOUT = int(os.environ.get("BENCH_TIMEOUT", "1800"))
RUST_PREAMBLE = "use std::sync::atomic::AtomicBool;\n"
TASKS = {
    "rename": {
        "prompt": "Rename the Rust function file_review::write_live to write_with_backup and update "
                  "everything that uses it. Behaviour must not change.",
        "language": "rust",
        "test": "",
        "absent": r"\bwrite_live\b",
    },
    "walk_size": {
        "prompt": "In the Rust code, change project_search::walk so that its visit callback also receives "
                  "the file's size in bytes: the callback type becomes "
                  "FnMut(String, &fs::DirEntry, u64) -> Result<bool, String>. Update every caller, and in "
                  "sync use the passed size where it currently reads the length itself.",
        "language": "rust",
        "test": r'''
#[test]
fn walk_passes_file_sizes() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.rs"), "fn a() {}\n").unwrap();
    std::fs::create_dir(root.path().join("sub")).unwrap();
    std::fs::write(root.path().join("sub/b.py"), "x = 1\n").unwrap();
    let mut seen: Vec<(String, u64)> = Vec::new();
    crate::project_search::walk(root.path(), &AtomicBool::new(false), &mut |name, _entry, size| {
        seen.push((name, size));
        Ok(true)
    })
    .unwrap();
    seen.sort();
    assert_eq!(seen, vec![("a.rs".to_owned(), 10), ("sub/b.py".to_owned(), 6)]);
}
''',
    },
    "edit_bug": {
        "prompt": "Bug report: when the local agent's edit tool gets several replacements for one file, the "
                  "second and later replacements land in the wrong place or corrupt the file. A single "
                  "replacement works. Find the cause in the Rust code and fix it.",
        "language": "rust",
        # The source is normalized once, before earlier replacements change the text.
        "inject": ("src/file_review.rs",
                   "    for (index, (old, new)) in edits.iter().enumerate() {\n        let (old, new) = (normalized(old), normalized(new));\n        let number = index + 1;\n",
                   "    let source = normalized(&text);\n    for (index, (old, new)) in edits.iter().enumerate() {\n        let (old, new) = (normalized(old), normalized(new));\n        let number = index + 1;\n"),
        "inject2": ("src/file_review.rs",
                    "        let source = normalized(&text);\n        let count = source.matches(&old).count();",
                    "        let count = source.matches(&old).count();"),
        "test": r'''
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
''',
    },
    "callers": {
        "prompt": "Add a `callers` operation to the project map in the Rust code: `callers NAME` lists only "
                  "the definitions that directly use NAME, one per line with file:line, like the 'Used by' "
                  "section of explain. It must work through code_map::query and code_map::command, and the "
                  "MCP map tool must list it in its operation enum.",
        "language": "rust",
        "test": r'''
#[test]
fn callers_lists_direct_users() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("lib.rs"),
        "pub fn save() {}\npub fn first() { save(); }\npub fn second() { first(); }\n",
    )
    .unwrap();
    let _ = AtomicBool::new(false);
    let answer = crate::code_map::command(root.path(), "callers save").unwrap();
    assert!(answer.contains("first"), "{answer}");
    assert!(!answer.contains("second"), "{answer}");
    let input = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let mut output = Vec::new();
    crate::mcp::serve(root.path(), input.as_bytes(), &mut output).unwrap();
    assert!(String::from_utf8(output).unwrap().contains("\"callers\""));
}
''',
    },
    "camel_bug": {
        "prompt": "In the Python prototype (SIECodePythonProto), searching the code index for a camelCase "
                  "name like readMatchFile no longer also searches for its parts (read, Match, File), so "
                  "partial matches are missed. snake_case names still work. Find and fix it.",
        "language": "python",
        "inject": ("SIECodePythonProto/project_index.py",
                   "re.split(r'_|(?<=[a-z0-9])(?=[A-Z])',word)", "re.split(r'_',word)"),
        "test": r'''
import sys, unittest
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import project_index

class Hidden(unittest.TestCase):
    def test_camel_case_parts(self):
        terms = project_index.query_terms('readMatchFile')
        for term in ['readMatchFile', 'read', 'Match', 'File']:
            self.assertIn(term, terms)

    def test_snake_case_parts(self):
        terms = project_index.query_terms('live_workspace')
        for term in ['live_workspace', 'live', 'workspace']:
            self.assertIn(term, terms)
''',
    },
    "path_prefix": {
        "prompt": "In the Python prototype (SIECodePythonProto), let code search be limited to one folder: "
                  "add an optional parameter path_prefix='' to project_index.query that keeps only hits "
                  "whose path starts with it, and pass it from the server's action that returns 'facts' "
                  "and 'code', reading it from the action's 'path' field.",
        "language": "python",
        "test": r'''
import sys, tempfile, unittest
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import core, project_index

class Hidden(unittest.TestCase):
    def test_prefix_limits_hits(self):
        with tempfile.TemporaryDirectory() as folder:
            base = Path(folder)
            project = base / 'p'
            (project / 'a').mkdir(parents=True)
            (project / 'b').mkdir()
            (project / 'a' / 'x.py').write_text('needle_value = 1\n')
            (project / 'b' / 'y.py').write_text('needle_value = 2\n')
            store = core.Store(base / 'm.sqlite')
            try:
                store.active_thread = 't'
                workspace = core.Workspace(project, base / 'threads')
                project_index.update(store, workspace)
                hits = project_index.query(store, 'needle_value', 8, path_prefix='a/')['hits']
                self.assertEqual([hit['path'] for hit in hits], ['a/x.py'])
                self.assertEqual(len(project_index.query(store, 'needle_value', 8)['hits']), 2)
            finally:
                store.close()

    def test_server_passes_the_path(self):
        server = (Path(__file__).resolve().parents[1] / 'server.py').read_text(encoding='utf8')
        line = next(line for line in server.splitlines() if "'facts'" in line and "'code'" in line)
        # By keyword or by position, the action's path must reach the query.
        self.assertRegex(line, r"act(\.get\(|\[)'path'")
''',
    },
}


def prepare(folder, spec):
    archive = subprocess.run(["git", "archive", SNAPSHOT], cwd=ROOT, capture_output=True, check=True).stdout
    with tarfile.open(fileobj=io.BytesIO(archive)) as files:
        files.extractall(folder, filter="data")
    # The Python prototype is not published. Every task needs the copy it had at the snapshot,
    # saved on the developer's machine: some tasks edit it, and the snapshot's Rust tests read it.
    if not PROTOTYPE.exists():
        raise SystemExit(f"The benchmark needs the unpublished prototype copy {PROTOTYPE}")
    with tarfile.open(PROTOTYPE) as files:
        files.extractall(folder, filter="data")
    for key in ("inject", "inject2"):
        if key in spec:
            name, old, new = spec[key]
            path = folder / name
            text = path.read_text(encoding="utf8").replace("\r\n", "\n")
            assert text.count(old) == 1, old
            path.write_text(text.replace(old, new), encoding="utf8", newline="\n")


def run(out, model, condition, task):
    folder = out / f"{model}-{condition}-{task}"
    shutil.rmtree(folder, ignore_errors=True)
    prepare(folder, TASKS[task])
    if codex_agent.is_codex(model):
        prompt = codex_agent.prompt_for(model, TASKS[task]["prompt"] + SUFFIX)
        text, seconds = codex_agent.run(folder, model, prompt, with_map=condition != "plain", write=True,
                                        timeout=TIMEOUT)
        (out / f"{folder.name}.json").write_text(text, encoding="utf8")
        return codex_agent.usage(text, seconds)
    text, seconds = run_claude(folder, model, TASKS[task]["prompt"] + SUFFIX,
                               siecode=None if condition == "plain" else SIECODE)
    path = out / f"{folder.name}.json"
    path.write_text(text, encoding="utf8")
    return usage(path, seconds)


def run_claude(folder, model, prompt, *, siecode=None, resume=None):
    tools = "Read,Edit,Write,Glob,Grep"
    # The project's CLAUDE.md, as in real use and as Codex reads AGENTS.md, but no user settings.
    command = ["claude", "--print", "--output-format", "json", "--verbose", "--model", model,
               "--tools", tools, "--strict-mcp-config", "--setting-sources", "project",
               "--permission-mode", "acceptEdits"]
    if siecode is None:
        command += ['--mcp-config={"mcpServers":{}}', f"--allowedTools={tools}"]
    else:
        servers = codex_agent.claude_servers(siecode, folder)
        command += [f"--mcp-config={json.dumps(servers)}", f"--allowedTools={tools},mcp__siecode__map",
                    f"--append-system-prompt={codex_agent.instructions(siecode, folder)}"]
    if resume:
        command.extend(["--resume", resume])
    command.append(prompt)
    start = time.time()
    result = subprocess.run(command, cwd=folder, capture_output=True, text=True, encoding="utf8",
                            stdin=subprocess.DEVNULL, timeout=TIMEOUT)
    return result.stdout or result.stderr, time.time() - start


def usage(path, seconds):
    return claude_usage(json.loads(path.read_text(encoding="utf8")), seconds)


def claude_usage(events, seconds):
    calls = [c for e in events if e.get("type") == "assistant" for c in e["message"]["content"]
             if c.get("type") == "tool_use"]
    results = [c for e in events if e.get("type") == "user" and isinstance(e["message"]["content"], list)
               for c in e["message"]["content"] if c.get("type") == "tool_result"]
    final = [e for e in events if e.get("type") == "result"][0]
    tokens = final["usage"]
    return {
        "calls": len(calls),
        "map_calls": sum(c["name"] == "mcp__siecode__map" for c in calls),
        "edits": sum(c["name"] in ("Edit", "Write") for c in calls),
        "tool_chars": sum(len(json.dumps(c.get("content"))) for c in results),
        "input": tokens["input_tokens"] + tokens.get("cache_creation_input_tokens", 0)
        + tokens.get("cache_read_input_tokens", 0),
        "output": tokens["output_tokens"],
        "cost": final.get("total_cost_usd", 0),
        "seconds": round(seconds),
    }


def verify_one(folder, spec, target):
    """Whether the hidden test and every existing test pass, and why not."""
    if spec.get("absent"):
        left = [str(p.relative_to(folder)) for p in (folder / "src").rglob("*.rs")
                if re.search(spec["absent"], p.read_text(encoding="utf8"))]
        if left:
            return False, f"still named in {left}"
    if spec["language"] == "rust":
        # Copies share one build folder, and Cargo rebuilds only sources newer than its last build.
        # Without this, a copy whose files are older is judged by another copy's test binary.
        now = time.time()
        for path in (folder / "src").rglob("*.rs"):
            os.utime(path, (now, now))
        if spec["test"]:
            (folder / "src" / "hidden_check.rs").write_text(RUST_PREAMBLE + spec["test"], encoding="utf8")
            main = folder / "src" / "main.rs"
            if "mod hidden_check;" not in main.read_text(encoding="utf8"):
                with main.open("a", encoding="utf8") as file:
                    file.write("\n#[cfg(test)]\nmod hidden_check;\n")
        env = dict(os.environ, CARGO_TARGET_DIR=str(target))
        result = subprocess.run(["cargo", "test", "--locked"], cwd=folder, env=env, capture_output=True,
                                text=True, encoding="utf8", errors="replace")
        output = result.stdout + result.stderr
        if result.returncode == 0:
            return True, re.findall(r"test result: .*", output)[-1]
        failed = re.findall(r"^    (\S+)$", output, re.M) or re.findall(r"^error.*", output, re.M)[:3]
        return False, "; ".join(failed)[:300]
    proto = folder / "SIECodePythonProto"
    (proto / "tests" / "hidden_check.py").write_text(spec["test"], encoding="utf8")
    hidden = subprocess.run([sys.executable, "-m", "unittest", "discover", "-s", "tests", "-p", "hidden_check.py"],
                            cwd=proto, capture_output=True, text=True, encoding="utf8", errors="replace")
    if hidden.returncode != 0:
        return False, hidden.stderr.strip().splitlines()[-1][:300]
    suite = subprocess.run([sys.executable, "-m", "unittest", "discover", "-s", "tests", "-p", "test_*.py"],
                           cwd=proto, capture_output=True, text=True, encoding="utf8", errors="replace")
    problems = sum(int(n) for n in re.findall(r"(?:failures|errors)=(\d+)", suite.stderr.splitlines()[-1]))
    # 13 tests fail at the snapshot already, for reasons that have nothing to do with the tasks.
    return problems <= BASELINE_PYTHON_PROBLEMS, f"hidden ok, {problems} existing problems"


BASELINE_PYTHON_PROBLEMS = 13


def report(out):
    rows = json.loads((out / "rows.json").read_text(encoding="utf8"))
    groups = defaultdict(list)
    for row in rows:
        groups[(row["model"], row["condition"])].append(row)
    print(f"{'model':7} {'condition':9} {'solved':>7} {'calls':>6} {'map':>4} {'edits':>6} {'tool chars':>10} "
          f"{'input tok':>9} {'out tok':>8} {'cost $':>7} {'sec':>5}")
    for (model, condition), group in sorted(groups.items()):
        def total(key):
            return sum(row.get(key, 0) for row in group)
        solved = sum(bool(row.get("passed")) for row in group)
        print(f"{model:7} {condition:9} {solved:>3}/{len(group):<3} {total('calls'):>6} {total('map_calls'):>4} "
              f"{total('edits'):>6} {total('tool_chars'):>10} {total('input'):>9} {total('output'):>8} "
              f"{total('cost'):>7.3f} {total('seconds'):>5}")
    print()
    for row in sorted(rows, key=lambda row: (row["task"], row["model"], row["condition"])):
        mark = "PASS" if row.get("passed") else "FAIL"
        print(f"  {row['task']:11} {row['model']:6} {row['condition']:6} {mark} {row.get('calls', 0):>3}c "
              f"${row.get('cost', 0):.3f} {row.get('seconds', 0):>4}s  {row.get('why', row.get('error', ''))}")


if __name__ == "__main__":
    action, out = sys.argv[1], Path(sys.argv[2]).resolve()
    if action == "report":
        report(out)
    elif action == "verify":
        rows = json.loads((out / "rows.json").read_text(encoding="utf8"))
        target = out / "cargo-target"
        for row in rows:
            if "error" in row:
                continue
            folder = out / f"{row['model']}-{row['condition']}-{row['task']}"
            row["passed"], row["why"] = verify_one(folder, TASKS[row["task"]], target)
            print(row["task"], row["model"], row["condition"], row["passed"], row["why"], flush=True)
            (out / "rows.json").write_text(json.dumps(rows, indent=1), encoding="utf8")
        report(out)
    else:
        out.mkdir(parents=True, exist_ok=True)
        models = sys.argv[3].split(",")
        conditions = sys.argv[4].split(",") if len(sys.argv) > 4 else ["plain", "map"]
        tasks = sys.argv[5].split(",") if len(sys.argv) > 5 else list(TASKS)
        jobs = [(m, c, t) for m in models for c in conditions for t in tasks]
        rows = []
        with concurrent.futures.ThreadPoolExecutor(WORKERS) as pool:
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
