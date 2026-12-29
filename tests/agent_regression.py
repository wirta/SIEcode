# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Compare real CLI agents without a map and with two SIECode binaries.

Use a new private output folder. Repeating a command skips recorded trials.
Raw events, workspaces and diffs are local only. See docs/performance.md.
"""
import argparse
import concurrent.futures
import csv
import difflib
import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path

import claude_coding_benchmark as coding
import claude_session_benchmark as sessions
import codex_agent

SNAPSHOT = "dcfc7b9"
TASKS = {k: coding.TASKS[k] for k in ("edit_bug", "walk_size", "callers")}
TASKS["walk_rules"] = sessions.TASKS["walk_rules"]
ARMS = ("plain", "before", "after")


def prepare(folder):
    # Exclude old benchmarks and their published results, including the hidden checks.
    archive = subprocess.check_output(
        ["git", "archive", SNAPSHOT, "Cargo.toml", "Cargo.lock", "src", "assets", "AGENTS.md",
         "CLAUDE.md", "docs/architecture.md", "docs/migration.md", "docs/README.md",
         "docs/development.md"], cwd=coding.ROOT)
    with tarfile.open(fileobj=io.BytesIO(archive)) as files:
        files.extractall(folder, filter="data")
    # Windows' cleanup of temporary files takes those with the dates of an old commit.
    for path in folder.rglob("*"):
        os.utime(path)


def restore_snapshot(folder):
    """Temp cleanup can leave an empty directory or just the map database."""
    with tempfile.TemporaryDirectory() as tmp:
        clean = Path(tmp)
        prepare(clean)
        expected = files(clean)
        for name in expected:
            path = folder / name
            if not path.exists():
                path.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(clean / name, path)
        if files(folder) != expected:
            raise RuntimeError("The benchmark snapshot differs from Git. Use a fresh output directory.")


def inject(folder, task):
    if task == "edit_bug":
        path = folder / "src/file_review.rs"
        text = path.read_text(encoding="utf8")
        loop = "    for (index, (old, new)) in edits.iter().enumerate() {"
        line = "        let source = normalized(&text);\n"
        assert text.count(loop) == text.count(line) == 1
        path.write_text(text.replace(line, "").replace(loop, line[4:] + loop),
                        encoding="utf8", newline="\n")


def ask(folder, model, prompt, binary, log, keep=False, resume=None):
    if codex_agent.is_codex(model):
        raw, seconds = codex_agent.run(
            folder, model, codex_agent.prompt_for(model, prompt), write=True, with_map=bool(binary),
            siecode=binary, keep=keep, resume=resume, timeout=coding.TIMEOUT)
        log.write_text(raw, encoding="utf8")
        events = codex_agent.events(raw)
        completed = [e for e in events if e.get("type") == "turn.completed"]
        if not completed:
            raise RuntimeError("Codex did not complete, see " + log.name)
        row = codex_agent.usage(raw, seconds)
        row["cached"] = sum(e["usage"].get("cached_input_tokens", 0) for e in completed)
        row["failed_tools"] = sum(e["item"].get("status") == "failed" for e in events
                                  if e.get("type") == "item.completed")
        session = codex_agent.session(raw)
    else:
        raw, seconds = coding.run_claude(folder, model, prompt, siecode=binary, resume=resume)
        log.write_text(raw, encoding="utf8")
        events = json.loads(raw)
        final = next(e for e in events if e.get("type") == "result")
        if final.get("is_error") or final.get("subtype") != "success":
            raise RuntimeError("Claude did not complete, see " + log.name)
        row = coding.claude_usage(events, seconds)
        row["cached"] = final["usage"].get("cache_read_input_tokens", 0)
        row["failed_tools"] = sum(bool(c.get("is_error")) for e in events if e.get("type") == "user"
                                  for c in e["message"]["content"] if isinstance(c, dict))
        session = final["session_id"]
    if not row["input"] or not row["output"] or (not binary and row["map_calls"]):
        raise RuntimeError("Missing usage or contaminated control, see " + log.name)
    return row, session


def trial(out, base, model, arm, task, repeat, binary):
    if not re.fullmatch(r"[a-zA-Z0-9._-]+", model):
        raise ValueError("Use a model ID without path separators")
    name = f"{model}-{repeat}-{task}-{arm}"
    path = out / (name + ".json")
    if path.exists():
        return json.loads(path.read_text(encoding="utf8"))
    folder = base / name
    if folder.exists():
        # A failed or interrupted CLI can leave partial edits and a session.
        # Keep the evidence and use a distinct project path for a fresh attempt.
        previous = Path(tempfile.mkdtemp(prefix="interrupted-", dir=out))
        for log in out.glob(name + ".*.log"):
            log.rename(previous / log.name)
        folder = Path(tempfile.mkdtemp(prefix=name + "-", dir=base)) / "trial"
    shutil.copytree(base / "snapshot", folder)
    inject(folder, task)
    spec = TASKS[task]
    parts = []
    session = None
    if "first" in spec:
        scope = (" Stay inside this workspace. Do not inspect other directories or CLI transcripts."
                 if codex_agent.is_codex(model) else "")
        first, session = ask(folder, model, spec["first"] + sessions.NO_COMMANDS + scope, binary,
                             out / (name + ".first.log"), keep=True)
        if not session:
            raise RuntimeError(f"No session ID for {name}")
        parts.append(first)
        prompt = spec["second"] + sessions.NO_COMMANDS + scope
    else:
        prompt = spec["prompt"] + coding.SUFFIX
    last, _ = ask(folder, model, prompt, binary, out / (name + ".last.log"),
                  resume=session if arm == "resume" else None)
    parts.append(last)
    row = {k: sum(p[k] for p in parts) for k in last}
    row.update(task=task, model=model, arm=arm, repeat=repeat, parts=parts,
               workspace=folder.relative_to(base).as_posix())
    row.update(token_usage(row))
    path.write_text(json.dumps(row, indent=2), encoding="utf8")
    print(name, row["total"], "tokens", row["map_calls"], "map calls", flush=True)
    return row


def run(args, base):
    binaries = {"plain": None, "before": args.before.resolve(), "after": args.after.resolve(),
                "resume": None}
    for path in (binaries["before"], binaries["after"]):
        print(path.name, subprocess.check_output([path, "--version"], text=True).strip(), flush=True)
    for repeat in range(1, args.repeats + 1):
        for task in args.tasks:
            arms = list(ARMS)
            if task == "walk_rules":
                arms.append("resume")
            start = (repeat - 1 + list(TASKS).index(task)) % len(arms)
            jobs = [(model, arm) for arm in arms[start:] + arms[:start] for model in args.models]
            with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
                futures = [pool.submit(trial, args.out, base, model, arm, task, repeat, binaries[arm])
                           for model, arm in jobs]
                for future in concurrent.futures.as_completed(futures):
                    future.result()


# Additional checks go into a separate verification copy only after both sessions.
CHECKS = {
    "edit_bug": r'''
#[test]
fn cascading_edits_and_rollback() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("f.txt");
    std::fs::write(&file, "apple\npear\n").unwrap();
    let edit = |edits: &[(&str, &str)]| crate::file_review::edit(root.path(), "f.txt", edits);
    edit(&[("apple","fruit"), ("fruit","fig"), ("pear","plum")]).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "fig\nplum\n");
    assert!(edit(&[("fig","plum"), ("plum","berry")]).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "fig\nplum\n");
}
''',
    "callers": r'''
#[test]
fn direct_callers_include_source_locations() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("lib.rs"),
        "pub fn save() {}\npub fn red() { save(); }\npub fn blue() { save(); }\npub fn other() { red(); }\n").unwrap();
    let answer = crate::code_map::query(root.path(), "callers", "save", "", &AtomicBool::new(false)).unwrap();
    for (name, at) in [("red", "lib.rs:2"), ("blue", "lib.rs:3")] {
        assert_eq!(answer.lines().filter(|l| l.contains(name) && l.contains(at)).count(), 1, "{answer}");
    }
    assert!(!answer.contains("other"), "{answer}");
}

#[test]
fn callers_exclude_uncertain_interface_calls() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("Store.cs"), concat!(
        "namespace Shop.Data;\npublic interface IStore { void Save(); }\n",
        "public class Store : IStore {\n  public void Save() {}\n}\n")).unwrap();
    std::fs::write(root.path().join("Service.cs"), concat!(
        "using Shop.Data;\nnamespace Shop.Orders;\npublic class Service {\n",
        "  private readonly IStore _store;\n  private Store Own { get; } = new();\n",
        "  public void Place() { _store.Save(); }\n  public void Direct() { Own.Save(); }\n}\n")).unwrap();
    let ask = |op: &str| crate::code_map::query(root.path(), op, "Store.Save", "",
                                              &AtomicBool::new(false)).unwrap();
    let reference = ask("explain");
    assert!(reference.contains("Used by (1):\n  Shop::Orders::Service::Direct"), "{reference}");
    assert!(reference.contains("Possibly used by (1):\n  Shop::Orders::Service::Place"), "{reference}");
    let answer = ask("callers");
    assert!(answer.contains("Direct") && !answer.contains("Place"), "{answer}");
}
''',
    "walk_size": r'''
#[test]
fn size_in_bytes_and_no_more_visits_after_stop() {
    let root = tempfile::tempdir().unwrap();
    for name in ["one.rs","two.rs"] {
        std::fs::write(root.path().join(name), "\u{00e4}").unwrap();
    }
    let mut sizes = Vec::new();
    crate::project_search::walk(root.path(), &AtomicBool::new(false), &mut |_, _, size| {
        sizes.push(size);
        Ok(false)
    }).unwrap();
    assert_eq!(sizes, [2]);
}
''',
    "walk_rules": r'''
#[test]
fn rules_do_not_match_substrings() {
    let root = tempfile::tempdir().unwrap();
    for folder in ["nested/VENDOR", "nested/Third_Party", "nested/vendor_tools"] {
        std::fs::create_dir_all(root.path().join(folder)).unwrap();
        std::fs::write(root.path().join(folder).join("ok.rs"), "fn ok() {}").unwrap();
    }
    let mut seen = Vec::new();
    crate::project_search::walk(root.path(), &AtomicBool::new(false), &mut |path, _| {
        seen.push(path);
        Ok(true)
    }).unwrap();
    assert_eq!(seen, ["nested/vendor_tools/ok.rs"]);
}
''',
}


def files(folder):
    return {p.relative_to(folder).as_posix(): p.read_bytes() for p in folder.rglob("*")
            if ".siecode" not in p.relative_to(folder).parts and p.is_file()}


def verify(args, base, work):
    cache = args.out / "scores"
    cache.mkdir(exist_ok=True)
    sample = subprocess.check_output(
        ["git", "show", SNAPSHOT + ":tests/claude_coding_benchmark.py"], cwd=coding.ROOT)
    checked = {}
    for path in sorted(args.out.glob("*.json")):
        row = json.loads(path.read_text(encoding="utf8"))
        task = row["task"]
        if task not in args.tasks:
            continue
        score = cache / path.name
        end = files(base / row.get("workspace", path.stem))
        spec = dict(TASKS[task], test=TASKS[task]["test"] + CHECKS[task])
        digest = hashlib.sha256(spec["test"].encode())
        for key in sorted(end):
            digest.update(key.encode() + b"\0" + hashlib.sha256(end[key]).digest())
        fingerprint = digest.hexdigest()
        if score.exists():
            saved = json.loads(score.read_text(encoding="utf8"))
            if saved.get("fingerprint") == fingerprint:
                checked[fingerprint] = saved
                continue
        # A stable package path lets Cargo reuse dependencies. Each trial starts clean.
        with tempfile.TemporaryDirectory(dir=work) as staging:
            folder = Path(work) / "copy"
            shutil.copytree(base / "snapshot", folder)
            inject(folder, task)
            start = files(folder)
            changed = sorted(k for k in start.keys() | end.keys() if start.get(k) != end.get(k))
            patch = []
            for name in changed:
                old, new = (v.get(name, b"").decode("utf8", "replace").splitlines() for v in (start, end))
                patch.extend(difflib.unified_diff(old, new, name, name, lineterm=""))
            (cache / (path.stem + ".diff")).write_text("\n".join(patch), encoding="utf8")
            additions = sum(line.startswith("+") and not line.startswith("+++") for line in patch)
            deletions = sum(line.startswith("-") and not line.startswith("---") for line in patch)
            # Refuse to run agent-supplied build scripts, dependency changes or test harnesses.
            unexpected = [n for n in changed if not (n.startswith("docs/") or n.endswith(".md")
                          or (n.startswith("src/") and n.endswith(".rs") and n in start and n in end))]
            if fingerprint in checked:
                ok, why = checked[fingerprint]["passed"], checked[fingerprint]["why"]
            elif unexpected:
                ok, why = False, "review files before building: " + str(unexpected)
            elif not changed:
                ok, why = False, "no edits"
            else:
                for name in changed:
                    if name.startswith("src/"):
                        (folder / name).write_bytes(end[name])
                # This old parser test includes the Python benchmark as sample text.
                (folder / "tests").mkdir()
                (folder / "tests/claude_coding_benchmark.py").write_bytes(sample)
                ok, why = coding.verify_one(folder, spec, args.cargo_target.resolve())
            folder.rename(Path(staging) / "done")
            data = dict(passed=ok, why=why, changed=changed, added=additions, deleted=deletions,
                        fingerprint=fingerprint)
            checked[fingerprint] = data
            score.write_text(json.dumps(data, indent=2), encoding="utf8")
            print(path.stem, ok, why, flush=True)


def token_usage(row):
    """Codex 0.177.4 reports cumulative usage on resume. Claude reports per invocation."""
    first, last = row["parts"][0], row["parts"][-1]
    fields = ("input", "output", "cached")
    if row["arm"] == "resume" and codex_agent.is_codex(row["model"]):
        if any(last[k] < first[k] for k in fields):
            raise ValueError("Check whether this Codex version still reports cumulative usage")
        totals = {k: last[k] for k in fields}
    else:
        totals = {k: sum(p[k] for p in row["parts"]) for k in fields}
    total = totals["input"] + totals["output"]
    return dict(**totals, total=total, uncached=total - totals["cached"],
                followup=total - first["input"] - first["output"] if len(row["parts"]) == 2 else "")


def audit(out, name, row):
    """Check tool events for cross-trial reads, including the plain CLI's shell."""
    repeats = 0
    for log in out.glob(name + ".*.log"):
        text = log.read_text(encoding="utf8")
        if codex_agent.is_codex(row["model"]):
            items = [e["item"] for e in codex_agent.events(text) if e.get("type") == "item.completed"]
            requests = [(i["type"], i.get("command", i.get("arguments"))) for i in items
                        if i["type"] in ("command_execution", "mcp_tool_call")]
        else:
            events = json.loads(text)
            requests = [(c["name"], c.get("input")) for e in events if e.get("type") == "assistant"
                        for c in e["message"]["content"] if c.get("type") == "tool_use"]
            if row["arm"] in ("before", "after") and not any(
                    m.get("name") == "siecode" and m.get("status") == "connected"
                    for e in events if e.get("subtype") == "init" for m in e.get("mcp_servers", [])):
                return "map disconnected", repeats
        keys = [json.dumps(req, sort_keys=True) for req in requests]
        repeats += len(keys) - len(set(keys))
        for tool, args in requests:
            if tool not in ("command_execution", "Read", "Glob", "Grep"):
                continue
            command = str(args).replace("\\", "/").lower()
            if ".codex/sessions" in command or re.search(r"\.\./(?:sonnet|gpt-[^/]+)-\d+-", command):
                return "external history or sibling trial", repeats
    return "", repeats


def match_trials(rows):
    groups = {}
    for row in rows:
        key = row["model"], row["task"], row["repeat"]
        if not row["exclusion"]:
            groups.setdefault(key, set()).add(row["arm"])
    for row in rows:
        key = row["model"], row["task"], row["repeat"]
        needed = set(ARMS)
        if row["task"] == "walk_rules":
            needed.add("resume")
        row["matched"] = not row["exclusion"] and groups.get(key) == needed


def report(args):
    """Only compare complete groups. Include both sessions and all failed attempts."""
    rows = []
    missing = []
    for model in args.models:
        for task in args.tasks:
            arms = (*ARMS, "resume") if task == "walk_rules" else ARMS
            for arm in arms:
                for repeat in range(1, args.repeats + 1):
                    name = f"{model}-{repeat}-{task}-{arm}.json"
                    data, score = args.out / name, args.out / "scores" / name
                    if not (data.exists() and score.exists()):
                        missing.append(name)
                        continue
                    row = json.loads(data.read_text(encoding="utf8"))
                    verdict = json.loads(score.read_text(encoding="utf8"))
                    row.update(verdict)
                    row.update(token_usage(row))
                    row["exclusion"], row["repeated_calls"] = audit(args.out, data.stem, row)
                    row["changed"] = " ".join(row["changed"])
                    rows.append(row)
    if missing and not args.partial:
        raise SystemExit(f"{len(missing)} trials incomplete, starting with {missing[0]}")
    match_trials(rows)
    if not rows:
        raise SystemExit("No verified trials")
    print(f"{len(rows)} scored, {len(missing)} missing, "
          f"{sum(bool(r['exclusion']) for r in rows)} excluded")
    columns = ("model task arm repeat matched exclusion passed input cached output total uncached followup "
               "seconds calls map_calls failed_tools repeated_calls tool_chars edits added deleted changed").split()
    with (args.out / "baseline.csv").open("w", encoding="utf8", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=columns, extrasaction="ignore", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    print("model          tasks      arm       passed    total tokens    noncached    seconds   map")
    for model in args.models:
        for cross in (False, True):
            for arm in (*ARMS, "resume"):
                group = [r for r in rows if r["matched"] and r["model"] == model and r["arm"] == arm
                         and (r["task"] == "walk_rules") == cross]
                if not group:
                    continue
                sums = {k: sum(row[k] for row in group)
                        for k in ("passed", "total", "uncached", "seconds", "map_calls")}
                label = "handoff" if cross else "single"
                print(f"{model:14} {label:10} {arm:9} {sums['passed']:3}/{len(group):<3}"
                      f" {sums['total']:14,} {sums['uncached']:12,} {sums['seconds']:10} {sums['map_calls']:5}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["run", "verify", "report"])
    parser.add_argument("out", type=Path)
    parser.add_argument("--before", type=Path)
    parser.add_argument("--cargo-target", type=Path)
    parser.add_argument("--after", type=Path, default=coding.SIECODE)
    parser.add_argument("--models", nargs="+", default=["gpt-6.2-sol", "sonnet"])
    parser.add_argument("--tasks", nargs="+", choices=list(TASKS), default=list(TASKS))
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--workers", type=int, default=2)
    parser.add_argument("--partial", action="store_true", help="report only fully matched comparisons")
    args = parser.parse_args()
    args.out = args.out.resolve()
    if args.repeats < 1:
        parser.error("--repeats must be positive")
    if args.action == "report":
        return report(args)
    args.out.mkdir(parents=True, exist_ok=True)
    marker = args.out / "base.txt"
    if not marker.exists():
        if args.action != "run":
            parser.error("run the benchmark first")
        base = Path(tempfile.mkdtemp(prefix="siecmp-"))
        prepare(base / "snapshot")
        marker.write_text(str(base), encoding="utf8")
    else:
        base = Path(marker.read_text(encoding="utf8"))
        restore_snapshot(base / "snapshot")
    if args.action == "run":
        if not args.before:
            parser.error("--before is required to run live agents")
        run(args, base)
    elif args.action == "verify":
        args.cargo_target = args.cargo_target or args.out / "cargo-target"
        with tempfile.TemporaryDirectory() as work:
            verify(args, base, work)


if __name__ == "__main__":
    main()
