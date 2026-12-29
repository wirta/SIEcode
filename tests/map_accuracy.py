# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Compare the code map's links between this project's own functions with the Rust compiler's.

    cargo rustc --locked --bin siecode -- --emit=mir
    python tests/map_accuracy.py PATH_TO/siecode.mir

MIR names every call the compiler resolved. Functions are compared by name, and methods by type
and name, because MIR shortens paths. Test code is not in this MIR and is left out.
"""
import os
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MODULES = {file.stem for file in (ROOT / "src").rglob("*.rs")} | {"crate"}
EXTERNAL = {"std", "core", "alloc"} | {
    line.split("=")[0].strip().replace("-", "_")
    for line in (ROOT / "Cargo.toml").read_text(encoding="utf8").splitlines() if "=" in line and line[:1].islower()}


def without_arguments(text):
    """Drop `<...>` groups, but keep `<impl at ...>` and the type of `<Type as Trait>`."""
    text = re.sub(r"<impl at ([^>]*)>", r"impl@\1@", text)
    text = re.sub(r"->|=>", " ", text)
    # Methods implemented in another module than their type.
    text = re.sub(r"(?:\w+::)*<impl ([\w:]+)(?:<[^<>]*>)?>", r"\1", text)
    while True:
        shorter = re.sub(r"(?:::)?<([^<>]*)>(?=::\w)", lambda m: (
            m.group(1).split(" as ")[0] if " as " in m.group(1) and not m.group(0).startswith("::") else ""), text)
        shorter = re.sub(r"(?:::)?<[^<>]*>", "", shorter)
        if shorter == text:
            return text
        text = shorter


def owner(place):
    path, line = re.match(r"(.*?):(\d+):", place).groups()
    source = (ROOT / path.replace("\\", "/")).read_text(encoding="utf8").splitlines()
    text = without_arguments(" ".join(source[int(line) - 1:int(line) + 3]).split("{")[0])
    text = text.removeprefix("impl").strip().split(" where ")[0]
    return text.split(" for ")[-1].strip().split("::")[-1]


def key(path):
    """`Type::method` or `function`."""
    implemented = re.search(r"impl@(.*?)@::(\w+)", path)
    if implemented:
        return f"{owner(implemented.group(1))}::{implemented.group(2)}"
    parts = [part for part in re.split(r"::", path) if part]
    if parts and parts[0] in EXTERNAL:
        return ""
    if len(parts) > 1 and parts[-2][:1].isupper():
        return "::".join(parts[-2:])
    if len(parts) > 1 and parts[-2] not in MODULES:
        return ""
    return parts[-1] if parts else ""


def compiled(mir):
    bodies = defaultdict(str)
    for block in re.split(r"\n(?=fn |const |static |promoted|alloc)", mir):
        if block.startswith("fn "):
            head = re.sub(r"::\{closure#\d+\}.*", "", without_arguments(block[3:].split("(_", 1)[0].split("() ->", 1)[0]))
            bodies[key(head)] += block
    calls = {}
    for name, body in bodies.items():
        called = set()
        for line in body.splitlines():
            line = re.sub(r'const "(?:[^"\\]|\\.)*"', "", line)
            plain = without_arguments(line)
            # A call, or a function passed as a value.
            paths = re.findall(r"((?:[\w:]*impl@[^@]*@)?[\w:]+)(?=\()", plain) + re.findall(r"\{([\w:]+)\}", plain)
            paths += re.findall(r"(?<![\w:])([a-z_A-Z][\w:]*)(?=[,)])", plain)
            called |= {key(path) for path in paths}
        calls[name] = called
    return calls


def mapped():
    run = subprocess.run(
        ["cargo", "test", "--locked", "--", "--ignored", "--nocapture", "--exact", "code_map::tests::write_links"],
        cwd=ROOT, env=dict(os.environ, SIECODE_MAP_PROJECT=str(ROOT)), capture_output=True, text=True, encoding="utf8")
    functions, links = {}, defaultdict(dict)
    for line in run.stdout.splitlines():
        parts = line.split("\t")
        if not parts[0].endswith(("fn", "link")) or not parts[1].startswith("crate::"):
            continue
        if parts[0].endswith("link"):
            called = key(parts[2])
            sure = parts[3] == "true"
            links[key(parts[1])][called] = (sure or links[key(parts[1])].get(called, (False,))[0], parts[4])
        else:
            functions[key(parts[1])] = parts[2]
    assert functions, run.stdout + run.stderr
    # What `key` leaves out, such as a function inside a function, has no name to compare.
    functions.pop("", None)
    return functions, links


functions, links = mapped()
calls = compiled(Path(sys.argv[1]).read_text(encoding="utf8"))
shared = functions.keys() & calls.keys()
right, wrong, guessed_right, guessed_wrong, missed = [], [], [], [], []
for name in sorted(shared):
    true = {called for called in calls[name] if called in functions and called != name}
    for called, (sure, place) in links[name].items():
        if called == name or called not in shared:
            continue
        group = (right if called in true else wrong) if sure else (guessed_right if called in true else guessed_wrong)
        group.append(f"{name} -> {called}  {place}")
    missed += [f"{name} -> {called}" for called in true if called in shared and called not in links[name]]
total = len(right) + len(guessed_right) + len(missed)
print(f"{len(shared)} functions, {total} links according to the compiler")
print(f"found as certain: {len(right)} ({len(right) / total:.1%}), as possible: {len(guessed_right)}, missed: {len(missed)}")
print(f"certain but not in the compiler's output: {len(wrong)}, possible and wrong: {len(guessed_wrong)}")
if "-v" in sys.argv:
    for title, group in (("missed", missed), ("wrong", wrong), ("guessed wrong", guessed_wrong), ("guessed right", guessed_right)):
        print(f"\n{title}:", *group[:60], sep="\n  ")
