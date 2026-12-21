"""Compare sequential impact lookups and one batch over the same warm MCP connection.

Run python tests/impact_benchmark.py after cargo build --release --locked.
Checks target attribution and exact result rows before reporting latency or text size.
"""
import argparse
import json
from pathlib import Path
import re
import shutil
import statistics
from map_client import client
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
RENDER = ["DrawPhysicalBlood", "TryResolveItem", "EnsureObliqueRenderer",
          "DrawMarks", "UpdatePose", "SelectLayer"]


def fixture(root, parts):
    # A synthetic partial class with both shared and distinct uses. Every method
    # has its own source line, so a shared caller can have different evidence.
    body = ["partial class View {"]
    body.extend(f"    void {name}() {{}}" for name in RENDER)
    body.append("    void Draw() {")
    body.extend(f"        {name}();" for name in RENDER)
    body.extend(["    }", "    public void Frame() { Draw(); }",
                 "    void FirstOnly() { DrawPhysicalBlood(); }", "}"])
    (root / "View.cs").write_text("\n".join(body), encoding="utf-8")
    (root / "tests").mkdir()
    (root / "tests/ViewChecks.cs").write_text(
        'class ViewChecks {\n void Check(View v) { v.Frame(); }\n'
        ' void Mirror() { typeof(View).GetMethod("DrawMarks"); }\n}\n',
        encoding="utf-8")
    # Keep the cost of checking the project tree visible.
    for i in range(1,929):
        name = "View" if i < parts else f"Other{i}"
        (root / f"Part{i}.cs").write_text(
            f"partial class {name} {{ int Value{i}() => {i}; }}\n", encoding="utf-8")


def rows(answer, count):
    """Expand numbered evidence by target, including its certainty and distance."""
    if "[Shortened" in answer or "[Incomplete" in answer:
        raise AssertionError("Truncated result cannot be counted as a saving")
    result = [set() for _ in range(count)]
    section = None
    for line in answer.splitlines():
        title = re.fullmatch(r"(.+) \(\d+\):", line)
        if title:
            section = title[1]
        elif section and section != "Learned" and line.startswith("  "):
            label = line.strip()
            numbers = [1]
            if count > 1:
                prefix, label = label.split("] ", 1)
                numbers = json.loads(prefix + "]")
            for number in numbers:
                result[number - 1].add((section, label))
    if not all(result):
        raise AssertionError(answer)
    return result


def compare(call, title, names, repeats):
    target = "[" + ", ".join(names) + "]"
    def separate():
        return [call("impact", name) for name in names]

    def together():
        return [call("impact", target)]

    reference, batch = separate(), together()
    expected = [rows(answer, 1)[0] for answer in reference]
    actual = rows(batch[0], len(names))
    for name, old, new in zip(names, expected, actual):
        if old != new:
            raise AssertionError((name, old - new, new - old))
    if names == RENDER:
        assert all(answer.count("Fixture note") == 1 for answer in reference)
        assert batch[0].count("Fixture note") == 1
        assert "#1 applies to [1, 2, 3, 4, 5, 6]" in batch[0]
        for i, evidence in enumerate(actual):
            labels = "\n".join(label for _, label in evidence)
            assert "View::Draw  View.cs:" + str(9 + i) in labels, labels
            assert "ViewChecks::Check" in labels, labels
            assert ("FirstOnly" in labels) == (i == 0)
            assert ("ViewChecks.cs:3" in labels) == (i == 3)
    print(f"\n{title}, {sum(map(len, actual))} target-specific rows checked")
    timings = {"single": [], "batch": []}
    modes = [("single", separate, reference), ("batch", together, batch)]
    for i in range(repeats):
        for key, run, wanted in modes[::1 if i % 2 == 0 else -1]:
            start = time.perf_counter()
            got = run()
            timings[key].append((time.perf_counter() - start) * 1000)
            if got != wanted:
                raise AssertionError(f"Unstable {key} output")
    for key, _, output in modes:
        times = timings[key]
        unit = "call" if len(output) == 1 else "calls"
        print(f"{key}: {len(output)} {unit}, {sum(map(len, output))} characters, "
              f"{statistics.median(times):.1f} ms ({min(times):.1f}-{max(times):.1f})")


def run(exe, repeats, case):
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        if case != "rust":
            parts = 929 if case == "stress" else 30
            fixture(root, parts)
        else:
            shutil.copytree(ROOT / "src", root / "src")
            shutil.copy(ROOT / "Cargo.toml", root)
        with client(exe, root) as call:
            call("overview", "")
            if case != "rust":
                call("learn", "Rendering", "Tested: Fixture note about the lifetime of the "
                     "renderer shared by the six methods. Recheck the frame order before "
                     "changing its initialization or resource cleanup. View.cs:2-7")
                compare(call, f"C# shared note and callers ({parts} parts)", RENDER, repeats)
            else:
                compare(call, "Rust knowledge operations",
                        ["knowledge::learn", "knowledge::recall", "knowledge::forget"], repeats)
                compare(call, "Rust mixed areas",
                        ["Agent::prepare", "Map::resolve", "knowledge::learn"], repeats)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, default=ROOT / "target/release/siecode.exe")
    parser.add_argument("--repeats", type=int, default=10)
    parser.add_argument("--case", choices=["render", "stress", "rust"])
    options = parser.parse_args()
    if options.repeats < 1:
        parser.error("--repeats must be positive")
    for case in ([options.case] if options.case else ["render", "stress", "rust"]):
        run(options.exe, options.repeats, case)
