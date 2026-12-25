# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Offline checks for scoring. No model calls or account access."""
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import agent_regression as bench


class Accounting(unittest.TestCase):
    def test_resume_restores_missing_fixture_and_rejects_modified_source(self):
        def fixture(folder):
            (folder / "src").mkdir()
            (folder / "src/lib.rs").write_text("original", encoding="utf8")

        with tempfile.TemporaryDirectory() as tmp, patch.object(bench, "prepare", fixture):
            snapshot = Path(tmp) / "snapshot"
            (snapshot / ".siecode").mkdir(parents=True)
            bench.restore_snapshot(snapshot)
            source = snapshot / "src/lib.rs"
            self.assertEqual(source.read_text(encoding="utf8"), "original")
            source.write_text("changed", encoding="utf8")
            with self.assertRaises(RuntimeError):
                bench.restore_snapshot(snapshot)
            self.assertEqual(source.read_text(encoding="utf8"), "changed")

    def test_map_guidance_comes_from_the_selected_build_and_project(self):
        def initialize(command, **kwargs):
            exe, action, flag, folder = command
            self.assertEqual((action, flag), ("mcp", "--project"))
            self.assertEqual(json.loads(kwargs["input"])["method"], "initialize")
            return json.dumps({"result": {"instructions": f"{exe}/{folder}"}})

        with patch.object(bench.subprocess, "check_output", side_effect=initialize):
            for exe in ("old", "new"):
                self.assertEqual(bench.codex_agent.instructions(exe, "project"), f"{exe}/project")

    def test_resume_is_cumulative_only_for_codex(self):
        parts = [dict(input=100, output=7, cached=80), dict(input=240, output=10, cached=180)]
        row = dict(model="gpt-example", arm="resume", parts=parts)
        self.assertEqual(bench.token_usage(row), dict(
            input=240, output=10, cached=180, total=250, uncached=70, followup=143))
        for model, arm in [("sonnet", "resume"), ("gpt-example", "after"), ("sonnet", "plain")]:
            result = bench.token_usage(dict(row, model=model, arm=arm))
            self.assertEqual((result["total"], result["uncached"], result["followup"]), (357, 97, 250))

    def test_claude_counts_all_input_categories_once(self):
        usage = dict(input_tokens=2, cache_creation_input_tokens=6, cache_read_input_tokens=80,
                     output_tokens=5)
        part = bench.coding.claude_usage([dict(type="result", usage=usage)], 3)
        part["cached"] = usage["cache_read_input_tokens"]
        result = bench.token_usage(dict(model="sonnet", arm="plain", parts=[part]))
        self.assertEqual((result["total"], result["uncached"]), (93, 13))

    def test_incomplete_or_excluded_trials_do_not_bias_comparison(self):
        rows = [dict(model="sonnet", task="walk_size", arm=arm, repeat=i, exclusion="")
                for i in [1, 2, 3] for arm in bench.ARMS]
        rows[0]["exclusion"] = "external history"
        rows.pop()
        bench.match_trials(rows)
        self.assertEqual([r["repeat"] for r in rows if r["matched"]], [2, 2, 2])
        for r in rows:
            r["task"] = "walk_rules"
        bench.match_trials(rows)
        self.assertFalse(any(r["matched"] for r in rows))

    def test_plain_shell_history_search_is_detected(self):
        with tempfile.TemporaryDirectory() as tmp:
            event = dict(type="item.completed", item=dict(
                type="command_execution", command=r"rg search C:\Users\user\.codex\sessions"))
            (Path(tmp) / "trial.last.log").write_text(json.dumps(event), encoding="utf8")
            issue, _ = bench.audit(Path(tmp), "trial", dict(model="gpt-example", arm="plain"))
            self.assertTrue(issue)


if __name__ == "__main__":
    unittest.main()
