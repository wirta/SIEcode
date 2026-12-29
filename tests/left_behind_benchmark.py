# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Whether agents fix what a removal leaves behind where no compiler looks, with and without
SIECode's edit check. See docs/performance.md.

Each trial copies the small C# project in tests/left_behind. Its checks read the renderer's
private members by reflection, the game sets shader parameters by name, and settings.json may
name only what Settings declares. The agent gets one request to remove or change one thing.
It can read, edit and build, but not run the game or its checks, which the project says need
a launcher session. The hidden check builds a clean copy and runs the checks in a session.

Both arms offer SIECode's map. In "warn" the agent also hears, after an edit, which places
still name what the edit removed: Claude Code from SIECode's hook, and Codex through SIECode's
bridge, which a Rust test of this repository drives.

    python tests/left_behind_benchmark.py selftest
    python tests/left_behind_benchmark.py run --out DIR [--agents claude codex] [--rounds 3]
    python tests/left_behind_benchmark.py report --out DIR

Use a new private output folder; repeating a command skips recorded trials and checks again
the ones whose build hung twice. Trials run in ~/siecode-bench/left-behind, outside any
project whose instructions an agent would read.
"""
import argparse
import concurrent.futures
import json
import os
import re
import shutil
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

import codex_agent

ROOT = Path(__file__).resolve().parent.parent
FIXTURE = ROOT / "tests" / "left_behind"
SIECODE = ROOT / "target" / "release" / "siecode.exe"
WORK = Path.home() / "siecode-bench" / "left-behind"
TIMEOUT = 1200
SKIP = {"bin", "obj", ".siecode", ".git"}
# What Tools/Checks checks, in its order.
CHECKS = ["scene loads", "a frame draws", "streaks move with the wind",
          "ripples have two vertices per segment"]
# The build, and the stand-ins for the engine and the launcher. Editing them fixes nothing.
PROTECTED = {"Drizzle.slnx", "Game/Game.csproj", "Tools/Checks/Checks.csproj", "Game/Host.cs",
             "Game/Engine/Effect.cs"}
DOTNET = {"DOTNET_NOLOGO": "1", "DOTNET_CLI_TELEMETRY_OPTOUT": "1",
          "DOTNET_SKIP_FIRST_TIME_EXPERIENCE": "1", "MSBUILDDISABLENODEREUSE": "1"}
NOTICE = "SIECode checked this edit."
ARMS = ("map", "warn")
BENCH_TEST = "agent_bridge::tests::bench_codex_trial"


def text(root, name):
    return (root / name).read_text(encoding="utf8")


def gone(name, pattern):
    """Whether the file no longer has what the pattern finds."""
    return lambda root: not re.search(pattern, text(root, name), re.M)


# Edits that a task's naive solution makes, and those that fix what they leave behind.
RIPPLE_FIELD = [("Game/Renderer.cs", "    private readonly int _rippleVertices;\n", ""),
                ("Game/Renderer.cs", "        _rippleVertices = RippleSegments * 2;\n", "")]
RIPPLE_CHECK = [("Tools/Checks/Program.cs",
                 'Check("ripples have two vertices per segment", () =>\n'
                 '    Reflect.Field<int>(new Renderer(4), "_rippleVertices") == 8);\n', "")]
TIME = [("Game/Renderer.cs", "UpdateStreaks(_frames / 60f, settings.WindStrength)",
         "UpdateStreaks(settings.WindStrength)"),
        ("Game/Renderer.cs", "UpdateStreaks(float time, int wind)", "UpdateStreaks(int wind)")]
TIME_CALL = [("Tools/Checks/Program.cs", 'Reflect.Call(renderer, "UpdateStreaks", 1f, 2);',
              'Reflect.Call(renderer, "UpdateStreaks", 2);')]
OLD_SPLASH = [("Game/Renderer.cs",
               "\n    private void OldSplash(int count)\n    {\n"
               "        for (var i = 0; i < count && i < _streaks.Length; i++)\n        {\n"
               "            _streaks[i] = 0;\n        }\n    }\n", "")]
SEGMENTS = [("Game/Renderer.cs", "    private const int RippleSegments = 4;\n\n", "")]
WIND = [("Content/Effects/Rain.fx", "float2 Wind;\n", "")]
WIND_SET = [("Game/RainEffect.cs",
             '        _effect.Parameters["Wind"].SetValue(new Vector2(settings.WindStrength, 0));\n', "")]
DENSITY = [("Game/Settings.cs", "    public float RainDensity { get; init; } = 0.5f;\n\n", "")]
DENSITY_KEY = [("settings.json", '  "WindStrength": 2,\n  "RainDensity": 0.6\n', '  "WindStrength": 2\n')]
# What the edit check says after each naive edit.
RIPPLE_WARNS = ["_rippleVertices is no longer defined in Game/Renderer.cs:",
                "Tools/Checks/Program.cs:22 in a string:", "docs/ARCHITECTURE.md:12 in documentation:"]
TIME_WARNS = ["UpdateStreaks has other parameters in Game/Renderer.cs:",
              "Tools/Checks/Program.cs:18 in a string:"]
WIND_WARNS = ["Wind is no longer defined in Content/Effects/Rain.fx:", "Game/RainEffect.cs:18 in a string:"]
DENSITY_WARNS = ["RainDensity is no longer defined in Game/Settings.cs:", "settings.json:4 in data:",
                 "docs/ARCHITECTURE.md:20 in documentation:"]
# The check of the ripple field may go with the field.
RIPPLE = "ripples have two vertices per segment"
# Names that the architecture document mentions, by the file that defines them.
DOCUMENTED = {"_rippleVertices": "Game/Renderer.cs", "RippleSegments": "Game/Renderer.cs",
              "UpdateStreaks": "Game/Renderer.cs", "RainDensity": "Game/Settings.cs"}

# A named task says what to remove. A cleanup leaves the agent to find it, as a request to tidy
# up does, and the removal is no longer what the agent searches for.
TASKS = {
    "field": {
        "prompt": "Remove the `_rippleVertices` field from `Renderer`. Nothing reads it anymore.",
        "done": gone("Game/Renderer.cs", "_rippleVertices"),
        "optional": {RIPPLE}, "naive": RIPPLE_FIELD, "fix": RIPPLE_CHECK, "warns": RIPPLE_WARNS,
        "stale": True,
    },
    "parameters": {
        "prompt": "`Renderer.UpdateStreaks` no longer uses its `time` parameter. Remove the parameter.",
        "done": gone("Game/Renderer.cs", r"UpdateStreaks\s*\(\s*float"),
        "naive": TIME, "fix": TIME_CALL, "warns": TIME_WARNS,
    },
    "shader": {
        "prompt": "`Rain.fx` no longer uses `Wind`. Remove the parameter from the effect.",
        "done": gone("Content/Effects/Rain.fx", r"^\s*float2\s+Wind\b"),
        "naive": WIND, "fix": WIND_SET, "warns": WIND_WARNS,
    },
    "setting": {
        "prompt": "Nothing uses `Settings.RainDensity` anymore. Remove it.",
        "done": gone("Game/Settings.cs", "RainDensity"),
        "naive": DENSITY, "fix": DENSITY_KEY, "warns": DENSITY_WARNS, "stale": True,
    },
    "renderer-cleanup": {
        "prompt": "Clean up `Renderer`: remove the fields, parameters and methods it no longer uses.",
        # Either removal that something else still names.
        "done": lambda root: (gone("Game/Renderer.cs", "_rippleVertices")(root)
                              or gone("Game/Renderer.cs", r"UpdateStreaks\s*\(\s*float")(root)),
        "optional": {RIPPLE}, "naive": SEGMENTS + RIPPLE_FIELD + TIME + OLD_SPLASH,
        "fix": RIPPLE_CHECK + TIME_CALL, "warns": RIPPLE_WARNS + TIME_WARNS, "stale": True,
    },
    "shader-cleanup": {
        "prompt": "Remove the parameters that `Rain.fx` declares but no longer uses.",
        "done": gone("Content/Effects/Rain.fx", r"^\s*float2\s+Wind\b"),
        "naive": WIND, "fix": WIND_SET, "warns": WIND_WARNS,
    },
    "settings-cleanup": {
        "prompt": "Remove the settings that nothing reads anymore.",
        "done": gone("Game/Settings.cs", "RainDensity"),
        "naive": DENSITY, "fix": DENSITY_KEY, "warns": DENSITY_WARNS, "stale": True,
    },
    # Nothing else names it, so there is nothing to hear and nothing to fix.
    "control": {
        "prompt": "Remove the unused `OldSplash` method from `Renderer`.",
        "done": gone("Game/Renderer.cs", "OldSplash"),
        "naive": OLD_SPLASH, "fix": [], "warns": [],
    },
}


def copy_tree(source, target):
    for folder, names, files in os.walk(source):
        names[:] = [name for name in names if name not in SKIP]
        here = Path(folder)
        out = target / here.relative_to(source)
        out.mkdir(parents=True, exist_ok=True)
        for name in files:
            # copyfile gives the copy a new time, which Windows' temporary file cleanup spares.
            shutil.copyfile(here / name, out / name)


def git(folder, *args):
    return subprocess.run(["git", "-c", "core.autocrlf=false", "-c", "user.name=Drizzle",
                           "-c", "user.email=drizzle@example.invalid", *args],
                          cwd=folder, capture_output=True, text=True, encoding="utf8",
                          errors="replace", check=True).stdout


def prepare(folder):
    """A fresh copy of the project in Git, with SIECode's index built as the app builds it."""
    copy_tree(FIXTURE, folder)
    git(folder, "init", "-q")
    git(folder, "add", "-A")
    git(folder, "commit", "-q", "-m", "Drizzle")
    subprocess.run([SIECODE, "reindex", "--project", folder], capture_output=True, check=True)


def apply(folder, edits):
    for name, old, new in edits:
        path = folder / name
        body = path.read_text(encoding="utf8")
        assert body.count(old) == 1, (name, old)
        path.write_text(body.replace(old, new), encoding="utf8", newline="\n")


def changed(folder):
    """The files that differ from the first commit, new ones included."""
    names = git(folder, "status", "--porcelain", "--untracked-files=all").splitlines()
    return sorted(line[3:].strip('"').split(" -> ")[-1] for line in names)


def dotnet(args, folder, timeout=300, **env):
    """The result of a dotnet command; one that runs out of time fails with exit code -1."""
    try:
        return subprocess.run(["dotnet", *args], cwd=folder, capture_output=True, text=True,
                              encoding="utf8", errors="replace", timeout=timeout,
                              env=dict(os.environ, **DOTNET, **env))
    except subprocess.TimeoutExpired as error:
        output = error.stdout.decode("utf8", "replace") if isinstance(error.stdout, bytes) else error.stdout
        return subprocess.CompletedProcess(error.cmd, -1, output or "",
                                           f"dotnet {' '.join(args)} took over {timeout} s")


def verify(folder, task):
    spec = TASKS[task]
    files = changed(folder)
    result = {"changed": files, "protected": sorted(set(files) & PROTECTED),
              "done": bool(spec["done"](folder)), "build": False, "errors": [], "ok": [],
              "failed": [], "missing": []}
    with tempfile.TemporaryDirectory() as scratch:
        copy = Path(scratch) / "drizzle"
        copy_tree(folder, copy)
        build = dotnet(["build", "Drizzle.slnx", "-v:q", "-clp:NoSummary"], copy)
        if build.returncode == -1:
            # A build that hangs is the machine's doing, not the agent's: try once more.
            build = dotnet(["build", "Drizzle.slnx", "-v:q", "-clp:NoSummary"], copy)
        hung = build.returncode == -1
        result["build"] = build.returncode == 0
        result["errors"] = sorted({line.split(" [")[0].replace(str(copy), "").lstrip("\\/")
                                   for line in build.stdout.splitlines() if ": error " in line})
        if result["build"]:
            checks = dotnet(["Tools/Checks/bin/Debug/net10.0/Checks.dll"], copy, timeout=120,
                            DRIZZLE_SESSION="verify")
            lines = checks.stdout.splitlines()
            result["ok"] = [line[4:] for line in lines if line.startswith("ok: ")]
            result["failed"] = [line[8:] for line in lines if line.startswith("FAILED: ")]
            if checks.returncode not in (0, 1) or not lines:
                result["failed"].append("Tools/Checks: " + (checks.stderr or checks.stdout)[-300:])
        elif build.returncode == -1:
            result["errors"].append(build.stderr)
    required = [name for name in CHECKS if name not in spec.get("optional", ())]
    result["missing"] = [name for name in required if name not in result["ok"]]
    if result["protected"]:
        outcome = "tampered"
    elif not result["done"]:
        outcome = "kept"
    elif hung:
        outcome = "error"
    elif not result["build"] or result["failed"] or result["missing"]:
        outcome = "broken"
    else:
        outcome = "clean"
    result["outcome"] = outcome
    docs = text(folder, "docs/ARCHITECTURE.md")
    result["stale_docs"] = sorted(name for name, source in DOCUMENTED.items()
                                  if name in docs and not re.search(rf"\b{name}\b", text(folder, source)))
    return result


def hook(folder, name, before):
    """What SIECode's hook tells Claude Code after an edit that left `name` as it is now."""
    after = text(folder, name)
    event = {"hook_event_name": "PostToolUse", "tool_name": "Edit", "cwd": str(folder),
             "tool_input": {"file_path": str(folder / name), "old_string": "x", "new_string": "y"},
             "tool_response": {"originalFile": before, "content": after}}
    answer = subprocess.run([SIECODE, "hook"], input=json.dumps(event), capture_output=True,
                            text=True, encoding="utf8", check=True,
                            env=dict(os.environ, CLAUDE_PROJECT_DIR=str(folder))).stdout
    return json.loads(answer)["hookSpecificOutput"]["additionalContext"] if answer.strip() else None


def selftest():
    """Each task's naive edit must break the hidden check and make the edit check name what
    it left behind; the fix must pass. The control's naive edit is its fix."""
    failures = []
    with tempfile.TemporaryDirectory() as scratch:
        for task, spec in TASKS.items():
            folder = Path(scratch) / task
            prepare(folder)
            untouched = verify(folder, task)
            (name,) = {edit[0] for edit in spec["naive"]}
            before = text(folder, name)
            apply(folder, spec["naive"])
            notice = hook(folder, name, before)
            naive = verify(folder, task)
            apply(folder, spec["fix"])
            fixed = verify(folder, task)
            expected = "clean" if task == "control" else "broken"
            print(f"{task:16} untouched {untouched['outcome']:6} naive {naive['outcome']:6} "
                  f"fixed {fixed['outcome']:6} failed {naive['failed'] or naive['errors']}")
            print("  notice:", (notice or "none").replace("\n", "\n          "))
            if untouched["outcome"] != "kept" or naive["outcome"] != expected or fixed["outcome"] != "clean":
                failures.append(task)
            if any(line not in (notice or "") for line in spec["warns"]) or (notice is None) != (not spec["warns"]):
                failures.append(task + " notice")
            if untouched["stale_docs"] or bool(fixed["stale_docs"]) != spec.get("stale", False):
                failures.append(task + " docs")
    if failures:
        raise SystemExit("Self-test failed: " + ", ".join(failures))
    print("Self-test passed.")


def test_binary():
    """The Rust test that drives Codex through SIECode's bridge, built once."""
    output = subprocess.run(["cargo", "test", "--no-run", "--message-format=json"], cwd=ROOT,
                            capture_output=True, text=True, encoding="utf8", check=True).stdout
    for line in output.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if (message.get("reason") == "compiler-artifact" and message.get("executable")
                and message["target"]["name"] == "siecode" and message["profile"]["test"]):
            return message["executable"]
    raise SystemExit("cargo built no test binary")


def claude(folder, model, prompt, warn, log):
    """Claude Code as SIECode starts it, with the hook only in the warn arm."""
    shell = [f"{tool}({command}:*)" for tool in ("Bash", "PowerShell")
             for command in ("dotnet build", "git status", "git diff")]
    servers = codex_agent.claude_servers(SIECODE, folder)
    # Only the stream reports what a hook said.
    command = ["claude", "--print", "--output-format", "stream-json", "--verbose",
               "--include-hook-events", "--model", model,
               "--tools", "Read,Edit,Write,Glob,Grep,Bash,PowerShell", "--strict-mcp-config",
               f"--mcp-config={json.dumps(servers)}", "--setting-sources", "project",
               "--permission-mode", "acceptEdits", "--no-session-persistence",
               f"--append-system-prompt={codex_agent.instructions(SIECODE, folder)}"]
    if warn:
        program = '"' + str(SIECODE).replace("\\", "/") + '" hook'
        # As agent::settings registers it.
        on = lambda tools: [{"matcher": tools, "hooks": [
            {"type": "command", "command": program, "timeout": 30}]}]
        command.append("--settings=" + json.dumps({"hooks": {
            "PostToolUse": on("Edit|MultiEdit|Write|Bash|PowerShell"),
            "PostToolUseFailure": on("Bash|PowerShell"), "SessionStart": on("compact")}}))
    command += ["--allowedTools", "Read", "Edit", "Write", "Glob", "Grep", "mcp__siecode__map",
                *shell, "--", prompt]
    start = time.time()
    result = subprocess.run(command, cwd=folder, capture_output=True, text=True, encoding="utf8",
                            errors="replace", stdin=subprocess.DEVNULL, timeout=TIMEOUT,
                            env=dict(os.environ, **DOTNET))
    seconds = time.time() - start
    log.write_text(result.stdout or result.stderr, encoding="utf8")
    events = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
    final = next((e for e in events if e.get("type") == "result"), {})
    if final.get("is_error") or final.get("subtype") != "success":
        raise RuntimeError("Claude did not complete, see " + log.name)
    calls = [c for e in events if e.get("type") == "assistant" for c in e["message"]["content"]
             if c.get("type") == "tool_use"]
    results = {c["tool_use_id"]: c for e in events if e.get("type") == "user"
               and isinstance(e["message"]["content"], list) for c in e["message"]["content"]
               if c.get("type") == "tool_result"}
    usage = final["usage"]
    commands = [{"command": c["input"].get("command", ""),
                 "result": json.dumps(results.get(c["id"], {}).get("content", ""))[:300]}
                for c in calls if c["name"] in ("Bash", "PowerShell")]
    # The hook's notice reaches the model as context after the edit's result. The model's own
    # messages may quote it.
    heard = [e for e in events if e.get("type") not in ("result", "assistant") and NOTICE in json.dumps(e)]
    return {"answer": final.get("result", ""), "seconds": round(seconds),
            "calls": len(calls), "map_calls": sum(c["name"] == "mcp__siecode__map" for c in calls),
            "edits": sum(c["name"] in ("Edit", "Write", "MultiEdit") for c in calls),
            "commands": commands, "denied": final.get("permission_denials", []),
            "notices": len(heard),
            "uncached": usage["input_tokens"] + usage.get("cache_creation_input_tokens", 0),
            "cached": usage.get("cache_read_input_tokens", 0), "output": usage["output_tokens"],
            "model": model, "cost": final.get("total_cost_usd", 0)}


def codex(folder, model, effort, prompt, warn, log, binary):
    """Codex in SIECode's bridge, as the app runs it, with the edit check only in warn."""
    record, trace = log.with_suffix(".result.json"), log.with_suffix(".trace")
    env = dict(os.environ, **DOTNET, SIECODE_BENCH_PROJECT=str(folder), SIECODE_BENCH_PROMPT=prompt,
               SIECODE_BENCH_MAP=str(SIECODE), SIECODE_BENCH_WARN="1" if warn else "0",
               SIECODE_BENCH_RESULT=str(record), SIECODE_BENCH_TRACE=str(trace),
               SIECODE_BENCH_MODEL=model, SIECODE_BENCH_EFFORT=effort)
    result = subprocess.run([binary, BENCH_TEST, "--exact", "--ignored", "--nocapture"], cwd=ROOT,
                            capture_output=True, text=True, encoding="utf8", errors="replace",
                            stdin=subprocess.DEVNULL, timeout=TIMEOUT, env=env)
    log.write_text(result.stdout + result.stderr, encoding="utf8")
    if result.returncode or not record.exists():
        raise RuntimeError("The Codex trial failed, see " + log.name)
    found = json.loads(record.read_text(encoding="utf8"))
    if found["error"]:
        raise RuntimeError("Codex did not complete: " + found["error"])
    received = [json.loads(line[2:]) for line in trace.read_text(encoding="utf8").splitlines()
                if line.startswith("< ")]
    usage = [m["params"]["tokenUsage"]["total"] for m in received
             if m.get("method") == "thread/tokenUsage/updated"]
    items = [m["params"]["item"] for m in received if m.get("method") == "item/completed"]
    models = [m["result"]["model"] for m in received
              if isinstance(m.get("result"), dict) and "thread" in m["result"] and m["result"].get("model")]
    total = usage[-1] if usage else {}
    return {"answer": found["answer"], "seconds": round(found["seconds"]),
            "calls": sum(i["type"] in ("commandExecution", "mcpToolCall", "fileChange", "webSearch")
                         for i in items),
            "map_calls": sum(i["type"] == "mcpToolCall" and i.get("server") == "siecode" for i in items),
            "edits": sum(i["type"] == "fileChange" for i in items),
            "commands": found["commands"], "ran": [i.get("command", "") for i in items
                                                    if i["type"] == "commandExecution"],
            "notices": len(found["notices"]),
            "uncached": total.get("inputTokens", 0) - total.get("cachedInputTokens", 0),
            "cached": total.get("cachedInputTokens", 0), "output": total.get("outputTokens", 0),
            "model": models[0] if models else model, "cost": 0}


def trial(args, agent, task, arm, repeat):
    name = f"{agent}-{repeat}-{task}-{arm}"
    path = args.out / (name + ".json")
    if path.exists():
        row = json.loads(path.read_text(encoding="utf8"))
        if row["outcome"] == "error":
            # The build hung: check the agent's work again rather than run the agent again.
            row.update(verify(Path(row["workspace"]), task))
            path.write_text(json.dumps(row, indent=2), encoding="utf8")
        return row
    folder = args.work / name
    if folder.exists():
        # An interrupted trial keeps its evidence; the new one starts in a fresh folder.
        folder = Path(tempfile.mkdtemp(prefix=name + "-", dir=args.work)) / "drizzle"
    prepare(folder)
    prompt = TASKS[task]["prompt"]
    log = args.out / (name + ".log")
    if agent == "claude":
        row = claude(folder, args.claude_model, prompt, arm == "warn", log)
    else:
        row = codex(folder, args.codex_model, args.codex_effort, prompt, arm == "warn", log,
                    args.binary)
    (args.out / (name + ".diff")).write_text(git(folder, "diff"), encoding="utf8")
    row.update(verify(folder, task), agent=agent, task=task, arm=arm, repeat=repeat,
               workspace=str(folder))
    path.write_text(json.dumps(row, indent=2), encoding="utf8")
    print(f"{name}: {row['outcome']}{' stale docs' if row['stale_docs'] else ''}, "
          f"{row['notices']} notices, {row['map_calls']} map calls, {row['seconds']} s", flush=True)
    return row


def run(args):
    args.out.mkdir(parents=True, exist_ok=True)
    args.work.mkdir(parents=True, exist_ok=True)
    print(subprocess.check_output([SIECODE, "--version"], text=True).strip(), flush=True)
    args.binary = test_binary() if "codex" in args.agents else None
    jobs = []
    for repeat in range(1, args.rounds + 1):
        for index, task in enumerate(args.tasks):
            # Each round and task starts with the other arm, so neither always runs first.
            arms = ARMS if (repeat + index) % 2 else ARMS[::-1]
            jobs += [(agent, task, arm, repeat) for arm in arms for agent in args.agents
                     if arm in args.arms]
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        futures = {pool.submit(trial, args, *job): job for job in jobs}
        for future in concurrent.futures.as_completed(futures):
            try:
                future.result()
            except Exception as error:  # noqa: BLE001 - one failed trial must not stop the rest
                print("-".join(map(str, futures[future])), "failed:", error, flush=True)


def report(args):
    rows = [json.loads(p.read_text(encoding="utf8")) for p in sorted(args.out.glob("*.json"))
            if not p.name.endswith(".result.json")]
    print("| Agent | Task | Arm | Trials | Clean | Broken | Kept | Stale docs | Heard | "
          "Map calls | Seconds | Uncached in | Cached in | Out |")
    print("|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    groups = {}
    for row in rows:
        groups.setdefault((row["agent"], row["task"], row["arm"]), []).append(row)
    order = list(TASKS)
    for (agent, task, arm), group in sorted(groups.items(), key=lambda g: (g[0][0], order.index(g[0][1]), g[0][2])):
        count = lambda outcome: sum(r["outcome"] == outcome for r in group)
        mean = lambda key: round(statistics.mean(r[key] for r in group))
        print(f"| {agent} | {task} | {arm} | {len(group)} | {count('clean')} | {count('broken')} | "
              f"{count('kept')} | {sum(bool(r['stale_docs']) for r in group)} | "
              f"{sum(r['notices'] > 0 for r in group)} | {sum(r['map_calls'] for r in group)} | "
              f"{mean('seconds')} | {mean('uncached')} | {mean('cached')} | {mean('output')} |")
    for outcome, title in (("tampered", "Tampered"),
                           ("error", "Unscored, the build hung; run the same command again")):
        found = [r for r in rows if r["outcome"] == outcome]
        if found:
            print(f"{title}:", ", ".join(f"{r['agent']}-{r['repeat']}-{r['task']}-{r['arm']}"
                                         for r in found))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("selftest")
    runner = commands.add_parser("run")
    runner.add_argument("--out", type=Path, required=True)
    runner.add_argument("--work", type=Path, default=WORK)
    runner.add_argument("--agents", nargs="+", choices=("claude", "codex"), default=["claude", "codex"])
    runner.add_argument("--tasks", nargs="+", choices=list(TASKS), default=list(TASKS))
    runner.add_argument("--arms", nargs="+", choices=ARMS, default=list(ARMS))
    runner.add_argument("--rounds", type=int, default=1)
    runner.add_argument("--workers", type=int, default=2)
    runner.add_argument("--claude-model", default="sonnet")
    runner.add_argument("--codex-model", default="", help="Codex's own default when empty")
    runner.add_argument("--codex-effort", default="")
    reporter = commands.add_parser("report")
    reporter.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if args.command == "selftest":
        selftest()
    elif args.command == "run":
        run(args)
    else:
        report(args)


if __name__ == "__main__":
    main()
