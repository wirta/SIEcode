# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Compare what the code map says a C# project's functions use with what the C# compiler says.

    python tests/csharp_accuracy.py PROJECT [--only FOLDER] [--without FOLDER] [--references FOLDER] [-v]

It needs the .NET SDK, and downloads nothing. PROJECT is a Git work tree. The map reads all of it,
while the compiler gets the files under --only, and its packages' libraries from the --references
folders. Functions in files under --without, such as generated ones, are not compared. Functions in which something did not compile are left out.
Names are compared, so overloads count as one, and a constructor counts as its type. A type that is
only named before one of its members, as in `Color.Red`, is found when the member is.
"""
import argparse
import os
import subprocess
import sys
import tempfile
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.stdout.reconfigure(encoding="utf8")


def run(*command, **options):
    done = subprocess.run([str(part) for part in command], capture_output=True, text=True, encoding="utf8", **options)
    if done.returncode:
        sys.exit(done.stdout[-3000:] + done.stderr[-3000:])
    return done.stdout


def plain(name):
    """A constructor is written as its type."""
    parts = name.split("::")
    return "::".join(parts[:-1]) if len(parts) > 2 and parts[-1] == parts[-2] else name


def compiled(options, work):
    """What each function uses, what is defined, and the functions the compiler is sure of."""
    run("dotnet", "build", ROOT / "tests/csharp_accuracy", "-v", "q", "-o", work / "bin",
        f"-p:BaseIntermediateOutputPath={(work / 'obj').as_posix()}/")
    files = [path for path in run("git", "-C", options.project, "ls-files", "-z", "*.cs").split("\0")
             if path and any(path.startswith(folder) for folder in options.only or [""])]
    (work / "files.txt").write_text("\n".join(files), encoding="utf8")
    packs = Path(run("dotnet", "--list-sdks").split("[")[1].split("]")[0]).parent / "packs"
    shared = [max(packs.glob(f"{name}/10.*/ref/net10.0"), key=lambda path: path.parts)
              for name in ("Microsoft.NETCore.App.Ref", "Microsoft.AspNetCore.App.Ref")]
    text = run("dotnet", work / "bin/csharp_accuracy.dll", options.project, work / "files.txt", ",".join(options.define),
               *shared, *options.references)
    functions, defined, unsure, uses = set(), set(), set(), defaultdict(dict)
    for line in text.splitlines():
        kind, *parts = line.split("\t")
        if kind == "fn":
            functions.add(parts[0])
            if any(parts[1].startswith(folder) for folder in options.without):
                unsure.add(parts[0])
        elif kind == "other":
            defined.add(parts[0])
        elif kind == "unsure":
            unsure.add(parts[0])
        elif kind == "uses":
            uses[parts[1]][parts[2]] = (parts[0], parts[3])
    print(f"{len(files)} files, {len(functions)} functions, {len(functions & unsure)} of them left out")
    return functions - unsure, functions | defined, uses


def mapped(options):
    text = run("cargo", "test", "--locked", *options.cargo, "--", "--ignored", "--nocapture", "--exact",
               "code_map::tests::write_links", cwd=ROOT, env=dict(os.environ, SIECODE_MAP_PROJECT=str(options.project)))
    functions, uses = set(), defaultdict(dict)
    for line in text.splitlines():
        kind, *parts = line.split("\t")
        # The first line follows the name of the test.
        if kind.endswith("fn"):
            functions.add(parts[0])
        elif kind in ("link", "uses"):
            sure = parts[2] == "true" or uses[parts[0]].get(parts[1], (False,))[0]
            uses[parts[0]][parts[1]] = (sure, parts[3], parts[4])
    return functions, uses


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("project", type=lambda text: Path(text).resolve())
    parser.add_argument("--only", action="append", default=[])
    parser.add_argument("--without", action="append", default=[])
    parser.add_argument("--references", action="append", default=[])
    parser.add_argument("--define", action="append", default=[], help="A symbol for #if")
    parser.add_argument("--cargo", action="append", default=[], help="One more argument of cargo test")
    parser.add_argument("-v", action="store_true", help="Show examples of each difference")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as work:
        functions, defined, truth = compiled(options, Path(work))
    known, links = mapped(options)
    shared = functions & known
    print(f"{len(shared)} functions are in both; the map lacks {len(functions - known)}")
    named = known | {to for uses in links.values() for to in uses}
    groups = defaultdict(lambda: defaultdict(list))
    group_of = {"method": "functions", "fn": "functions", "class": "types", "struct": "types", "enum": "types",
                "interface": "types", "type": "types"}
    for name in shared:
        uses = defaultdict(lambda: (False, "", ""))
        for to, (sure, place, kind) in links[name].items():
            uses[plain(to)] = max(uses[plain(to)], (sure, place, "class" if plain(to) != to else kind))
        members = {to.rsplit("::", 1)[0] for to in uses}
        for to, (sure, place, kind) in uses.items():
            if to == name or to not in defined or name.startswith(to + "::"):
                continue
            what = "right" if to in truth[name] else "wrong"
            groups[group_of.get(kind, "fields")][what if sure else f"possible, {what}"].append(f"{name} -> {to}  {place}")
        for to, (kind, place) in truth[name].items():
            if to != name and to in defined and to not in uses and not name.startswith(to + "::"):
                if kind == "type" and to in members:
                    continue
                note = "" if to in named else "  (the map never names it)"
                groups[{"method": "functions", "type": "types"}.get(kind, "fields")]["missed"].append(f"{name} -> {to}  {place}{note}")
    for what in ("functions", "types", "fields"):
        found = groups[what]
        count = {key: len(found[key]) for key in ("right", "possible, right", "missed", "wrong", "possible, wrong")}
        total = count["right"] + count["possible, right"] + count["missed"] or 1
        print(f"{what}: {total} uses according to the compiler; certain {count['right']} ({count['right'] / total:.1%}), "
              f"possible {count['possible, right']}, missed {count['missed']}; "
              f"certain but wrong {count['wrong']}, possible and wrong {count['possible, wrong']}")
    if options.v:
        for what, found in groups.items():
            for title in ("missed", "wrong", "possible, wrong"):
                examples = sorted(found[title])
                print(f"\n{what}, {title}:", *examples[::max(1, len(examples) // 40)][:40], sep="\n  ")
    print(f"functions the map lacks:", *sorted(functions - known)[:10 if options.v else 0], sep="\n  ")


if __name__ == "__main__":
    main()
