"""Known-answer retrieval, reminder and copy checks. No external agent or model required."""
from pathlib import Path
import subprocess
import tempfile

from map_client import client

EXE = Path(__file__).resolve().parents[1] / "target/release/siecode.exe"


def check(root):
    invoice = root / "invoice.rs"
    invoice.write_text(
        "fn total(n:i32,r:i32)->i32 { let cost=n*r; cost+fee(4) }\n", encoding="utf-8")
    (root / "cart.rs").write_text(
        "fn price(count:i32,rate:i32)->i32 { let subtotal=count*rate; subtotal+fee(4) }\n",
        encoding="utf-8")
    (root / "unrelated.rs").write_text(
        "fn discount(n:i32,r:i32)->i32 { let cost=n*r; cost-fee(4) }\n"
        "fn tax(n:i32,r:i32)->i32 { let cost=n*r; cost+fee(5) }\n"
        "fn gross(n:i32,r:i32)->i32 { let cost=n*r; cost+levy(4) }\n", encoding="utf-8")
    with client(EXE, root) as call:
        call("learn", "invoice latency", "Inferred: slowdown unrelated to extraction. invoice.rs:1")
        reply = call("learn", "invoice latency",
                     "Measured: p95 slower than the parent commit. invoice.rs:1 Recheck: cargo bench")
        assert "#1" in reply and "verify which" in reply, reply
        answer = call("notes", "#1")
        assert 0 <= answer.find("Measured:") < answer.find("Inferred:"), answer
        assert "hypothesis" in answer and "Recheck: cargo bench" in answer
        call("learn", "vendor export", "Tested: CSV quotes are significant. cart.rs:1")
        assert "Measured:" in call("find", "invoice latency")
        assert "Measured:" not in call("find", "invoice email layout")
        prompts = [
            ("Check invoice latency", "#2"),
            ("Investigate vendor export", "#3"),
            ("Review CSV quoting", "#3"),
            ("Change the invoice header", ""),
            ("Check the vendor address", ""),
            ("Build and test the project", ""),
            ("/compact invoice latency", ""),
        ]
        for prompt, expected in prompts:
            result = subprocess.check_output(
                [EXE, "map", "--project", root, "--", "reminder " + prompt],
                text=True, encoding="utf-8").strip()
            assert (expected in result if expected else not result), (prompt, result)
            assert "cargo bench" not in result and "unrelated" not in result
        copies = call("duplicates", "price")
        assert "cart.rs:1" in copies and "invoice.rs:1" in copies, copies
        assert "unrelated.rs" not in copies, copies
        invoice.write_text("fn total() {}\n", encoding="utf-8")
        assert "CHECK:" in call("notes", "#2")
        assert "No matching" in call("duplicates", "price")
        call("forget", "1", "superseded")
        assert "Inferred:" not in call("notes", "invoice latency")
    print("Evidence ordering, scoped retrieval, stale citations and retirement passed.")
    print("7 reminder cases passed. One renamed copy found, 3 near misses excluded, edit rechecked.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        check(Path(folder))
