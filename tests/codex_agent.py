# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only

"""Codex runs for the benchmarks: the same tasks and checks as Claude Code's, through `codex exec`.

A model whose name starts with gpt- runs in Codex with your Codex login. Codex memories are off for
these runs, and sessions are kept only when a later run resumes them or reads them as history.
"""
import json
import subprocess
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SIECODE = ROOT / "target" / "release" / "siecode.exe"
# Codex reads files with shell commands, so it cannot be told it has none; it is kept from building
# and testing instead, as Claude Code is.
NO_RUNNING = "Do not build, run or test the project; read and edit files only."
CLAUDE_NO_COMMANDS = "You cannot run commands."


def is_codex(model):
    return model.startswith("gpt-")


def prompt_for(model, prompt):
    """A benchmark prompt as this agent can follow it."""
    return prompt.replace(CLAUDE_NO_COMMANDS, NO_RUNNING) if is_codex(model) else prompt


def claude_servers(siecode, folder, attached=True):
    server = {"type": "stdio", "command": str(siecode), "args": ["mcp", "--project", str(folder)]}
    if attached:
        server["env"] = {"SIECODE_PROMPT_ATTACHED": "1"}
    return {"mcpServers": {"siecode": server}}


def instructions(siecode, folder):
    """Ask the selected build for the same project instructions it gives agents."""
    request = dict(jsonrpc="2.0", id=1, method="initialize",
                   params=dict(protocolVersion="2025-06-18", capabilities={},
                               clientInfo=dict(name="benchmark", version="1")))
    reply = subprocess.check_output([siecode, "mcp", "--project", folder],
                                    input=json.dumps(request) + "\n", text=True,
                                    encoding="utf8", timeout=60)
    return json.loads(reply)["result"]["instructions"]


def run(folder, model, prompt, *, with_map, write, instruct=True, keep=False, resume=None, timeout=1800,
        stop_after=None, siecode=SIECODE):
    """Codex's JSON events for one request, and the seconds it took. With stop_after, Codex is
    stopped after that many tool steps, as a usage limit stops it in the middle of work."""
    command = ["codex", "exec"] + (["resume", resume] if resume else [])
    command += ["--json", "--skip-git-repo-check", "-m", model,
                "-c", f'sandbox_mode="{"workspace-write" if write else "read-only"}"',
                "-c", "memories.generate_memories=false", "-c", "memories.use_memories=false"]
    if not keep:
        command.append("--ephemeral")
    if with_map:
        # As SIECode attaches the map when it starts Codex (Agent::attach_map).
        command += ["-c", f"mcp_servers.siecode.command='{siecode}'",
                    "-c", f"mcp_servers.siecode.args=['mcp', '--project', '{folder}']"]
        if instruct:
            command += ["-c", "mcp_servers.siecode.env.SIECODE_PROMPT_ATTACHED='1'",
                        "-c", f"developer_instructions={json.dumps(instructions(siecode, folder))}"]
    command.append(prompt)
    start = time.time()
    if stop_after:
        return stopped(command, folder, stop_after, timeout), time.time() - start
    result = subprocess.run(command, cwd=folder, capture_output=True, text=True, encoding="utf8",
                            stdin=subprocess.DEVNULL, timeout=timeout)
    return result.stdout or result.stderr, time.time() - start


TOOL_ITEMS = ("command_execution", "mcp_tool_call", "file_change", "web_search")


def stopped(command, folder, steps, timeout):
    """Codex's events until it has taken this many tool steps, then Codex is ended at once."""
    process = subprocess.Popen(command, cwd=folder, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                               stdin=subprocess.DEVNULL, text=True, encoding="utf8")
    lines, taken, start = [], 0, time.time()
    for line in process.stdout:
        lines.append(line)
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if event.get("type") == "item.completed" and event["item"].get("type") in TOOL_ITEMS:
            taken += 1
        if taken >= steps or time.time() - start > timeout:
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(process.pid)], capture_output=True)
            break
    process.wait()
    return "".join(lines)


def events(text):
    found = []
    for line in text.splitlines():
        try:
            found.append(json.loads(line))
        except ValueError:
            continue
    return found


def usage(text, seconds):
    """The same figures as the Claude Code reports, from Codex's events."""
    items = [e["item"] for e in events(text) if e.get("type") == "item.completed"]
    tools = [i for i in items if i["type"] in TOOL_ITEMS]
    tokens = [e["usage"] for e in events(text) if e.get("type") == "turn.completed"]
    output = [json.dumps(i.get("result")) if i["type"] == "mcp_tool_call" else i.get("aggregated_output", "")
              for i in tools]
    return {
        "calls": len(tools),
        "map_calls": sum(i["type"] == "mcp_tool_call" and i.get("server") == "siecode" for i in tools),
        "edits": sum(i["type"] == "file_change" for i in tools),
        "tool_chars": sum(len(text or "") for text in output),
        "input": sum(t.get("input_tokens", 0) for t in tokens),
        "output": sum(t.get("output_tokens", 0) for t in tokens),
        # Codex runs on the ChatGPT plan's allowance, not a per-request price.
        "cost": 0,
        "seconds": round(seconds),
    }


def answer(text):
    messages = [e["item"]["text"] for e in events(text)
                if e.get("type") == "item.completed" and e["item"]["type"] == "agent_message"]
    return messages[-1] if messages else ""


def session(text):
    return next((e["thread_id"] for e in events(text) if e.get("type") == "thread.started"), None)
