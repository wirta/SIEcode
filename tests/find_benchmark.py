"""Replay find through MCP on private copies. Optional --project is the Waris case study.
Run with --before path/to/old.exe --after path/to/new.exe to compare warm requests.
"""
import argparse
import re
from contextlib import closing
from pathlib import Path
import shutil
import sqlite3
import statistics
import subprocess
import tempfile
import time

from map_client import client

ROOT = Path(__file__).resolve().parents[1]
CASES = [
    ("fall damage ragdoll landing", ["GameWorld.Falling.cs", "TerrainFall.cs"]),
    ("actor movement step height interpolation walk animation", ["ActorMovement", "MovementSpeeds", "WalkingStep"]),
    ("actor height during step render elevation interpolate between cells", ["TERRAIN.md"]),
    ("character animation pose walk cycle interpolation", ["GameRoot.Characters.cs", "CharacterRig.Mesh.cs"]),
    ("combat attack target selection body part strength menu", ["COMBAT.md"]),
    ("equipment slot cape back worn item rendering body part slot list",
     ["OrderedEquipmentSlots", "OrderedStatusEquipmentSlots", "DescribeEquipmentSlots"]),
    ("snow accumulation tiles snowy melt weather", ["AdvanceSeasonCoverage"]),
]
# Smoke checks for one rule: a function whose code uses several of the words ranks even
# when its name has none of them. Unrelated labels repeat the words in data. These were
# written for the rule, so they show that it works, not that it finds the right code in a
# real project; tests/find_history_benchmark.py replays real queries for that.
DISCOVERY = [
    ("inventory.py", "warehouse stock reserve shipping", "allocate",
     "def allocate(warehouse, shipping):\n    stock = warehouse.available\n    return shipping.reserve(stock)\n"),
    ("stream.rs", "network packet retry delay", "tick",
     "fn tick(network: &mut Network) {\n    let packet = network.next();\n    let delay = packet.timeout();\n    network.retry(packet, delay);\n}\n"),
]


def implementing(row, name):
    # Neither a file match nor a caller mentioning the symbol is a definition.
    label = row.split("  ", 1)[0].split()
    return (len(label) == 2 and label[0] in ("fn", "method")
            and label[1].split("::")[-1] == name and re.search(r":\d+", row))


def discovery(exe, base, label, repeats):
    for path, query, name, source in DISCOVERY:
        project = base / (label + "-" + path)
        project.mkdir()
        (project / path).write_text(source, encoding="utf8")
        (project / "labels.json").write_text('["' + query + '"]', encoding="utf8")
        replay(exe, project, [(query, [name])], repeats, label + "-" + path, None, strict=True)
SHOP = [
    ("invoice overdue payment schedule", ["schedule_overdue_payment"]),
    ("refund_receipt", ["refund_receipt"]),
    ("chargeback dispute policy", ["disputes.md"]),
]


def snapshot(source, dest):
    paths = subprocess.check_output(
        ["git", "-C", source, "ls-files", "-z", "--cached", "--others", "--exclude-standard"]
    ).decode().split("\0")
    count = size = 0
    for name in paths:
        src = source / name
        if (not name or not src.is_file() or src.is_symlink() or ".siecode" in src.parts
                or not src.resolve().is_relative_to(source)):
            continue
        target = dest / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, target)
        count += 1
        size += target.stat().st_size
    print(count, "files,", size, "bytes")
    db = source / ".siecode/local.sqlite"
    if db.exists():
        (dest / ".siecode").mkdir(exist_ok=True)
        with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as old, \
                closing(sqlite3.connect(dest / ".siecode/local.sqlite")) as new:
            old.backup(new)


def shop(root):
    (root / "billing.py").write_text(
        "def schedule_overdue_payment(invoice):\n    return invoice.date\n\n"
        "def refund_receipt(order):\n    return order.receipt\n", encoding="utf-8")
    (root / "disputes.md").write_text("# Chargeback dispute policy\n", encoding="utf-8")
    (root / "noise.py").write_text("".join(
        f"def invoice_number_{i}():\n    return {i}\n" for i in range(60)), encoding="utf-8")


def replay(exe, root, cases, repeats, name, output, impact=False, strict=False):
    with client(exe, root) as call:
        if cases is SHOP:
            for i in range(8):
                call("learn", f"Invoice colors {i}", f"Invoice theme {i} uses blue. noise.py:1")
        for index, (query, keys) in enumerate(cases):
            start = time.perf_counter()
            call("find", query)
            if index == 0:
                print(name, "first query (includes index sync)", round(1000 * (time.perf_counter() - start)), "ms")
            times = []
            for _ in range(repeats):
                start = time.perf_counter()
                answer = call("find", query)
                times.append(1000 * (time.perf_counter() - start))
            # Count displayed rows, including notices and learned facts ahead of code.
            # A mention inside a note or snippet is not a match for the expected location.
            rows = [s.strip() for s in answer.splitlines() if s.startswith("  ") and s.strip()]
            matches = []
            seen = set()
            for rank, row in enumerate(rows, 1):
                if row.startswith("#"):
                    continue
                label = row.split("  ", 1)[0]
                if ":" not in label or "::" in label:
                    label = row.split("  //", 1)[0]
                if strict:
                    hits = {key for key in keys if implementing(row, key)}
                else:
                    hits = {key for key in keys if key.lower() in label.lower()}
                if hits:
                    seen.update(hits)
                    matches.append(rank)
            if (cases is SHOP or strict) and name.startswith("after"):
                assert matches and matches[0] <= 3, answer
            if output:
                (output / f"{name}-{index}.txt").write_text(answer, encoding="utf8")
            print(name, index, "rank", matches[0] if matches else "-", "top3",
                  sum(i <= 3 for i in matches), "keys_found", sorted(seen), "chars", len(answer),
                  "est_tokens", (len(answer)+3)//4, "ms median/min/max",
                  "/".join(f"{f(times):.1f}" for f in (statistics.median, min, max)), flush=True)
        if impact:
            for target in ["IsCombatantDown", "NpcPathQuery.NpcPathQuery", "CreatePlayerCorpse"]:
                answer = call("impact", target)
                if output:
                    (output / f"{name}-{target}.txt").write_text(answer, encoding="utf8")
                print(name, target, answer.splitlines()[0][:130], "characters", len(answer))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", type=Path)
    parser.add_argument("--impact", action="store_true", help="Also replay the C# impact examples")
    parser.add_argument("--reindex", action="store_true", help="Force both copies to rebuild the index")
    parser.add_argument("--before", type=Path)
    parser.add_argument("--after", type=Path, default=ROOT / "target/release/siecode.exe")
    parser.add_argument("--output", type=Path, help="Local only. Answers contain project data.")
    parser.add_argument("--repeats", type=int, default=5)
    opts = parser.parse_args()
    if opts.repeats < 1:
        parser.error("--repeats must be positive")
    if opts.output:
        opts.output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as folder:
        base = Path(folder)
        if opts.project:
            snapshot(opts.project.resolve(), base / "source")
        for label, binary in [("before", opts.before), ("after", opts.after)]:
            if not binary:
                continue
            if opts.project:
                project = base / label
                shutil.copytree(base / "source", project)
                database = project / ".siecode/local.sqlite"
                if opts.reindex and database.exists():
                    # Invalidate derived data only on this private copy.
                    with closing(sqlite3.connect(database)) as db:
                        db.execute("DROP TABLE IF EXISTS source_version")
                        db.commit()
                replay(binary.resolve(), project, CASES, opts.repeats, label, opts.output, opts.impact)
            sample = base / (label + "-shop")
            sample.mkdir()
            shop(sample)
            replay(binary.resolve(), sample, SHOP, opts.repeats, sample.name, opts.output)
            discovery(binary.resolve(), base, label, opts.repeats)
