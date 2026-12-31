# Porting from Python to Rust

Use the Python prototype as the reference for behaviour. It is kept in `SIECodePythonProto/` on the developer's machine and is not in the repository, so the reference column names its files without links. Update a row only when the Rust feature is available from its normal entry point and the row's use case has been checked.

The local agent has been checked with a scripted model server and run with a real GGUF model (Qwen3.6-35B-A3B, see the [performance notes](performance.md)).

| Feature | Reference | Current state in Rust and acceptance evidence |
| --- | --- | --- |
| Native user interface | `index.html` | The [window](../src/desktop.rs) follows the prototype's layout, colours and functions: conversations, a streamed answer, tool steps, permission requests, image attachments, changes and diffs, events, command output and settings pages. The views have been compared with screenshots of the prototype. |
| Local agent | `native_agent.py`, `native_loop.py` | The [Rust agent](../src/local_agent.rs) lists, reads, searches, edits, runs commands, works in the terminals, looks at images, uses memory and the [tools of other programs](architecture.md#tools-of-other-programs). A new instruction can be sent while it runs, and an interrupted task can be continued. Tests cover these paths, and benchmarks with a real model cover questions, code changes and continuing work in a new session. |
| SIE memory | `memory_engine.py` | The [working memory](../src/journal.rs) adds messages without changing earlier ones, compacts only at the token limit and keeps the original material searchable. An old SIEForge conversation can be continued, and its database is opened read-only. |
| Symbol relation graph | `project_index.py` | The [map](../src/code_map.rs) gives the project's structure, a definition's connections, a change's impact and call chains, through the local agent's `map` tool and the `map` command. It covers Rust, C#, JavaScript, TypeScript, Python and PHP, with WordPress hooks. Rust connections have been compared with the compiler's output. The other languages are checked with tests, and C# and TypeScript answers have also been reviewed on public projects. |
| Reviewing and reverting changes | `live_workspace.py` | [Edits](../src/file_review.rs) take effect immediately and are backed up. Approval and revert check for outside changes. Changes made by host commands are not backed up, as in the prototype. |
| Long-running processes | `process_runtime.py` | Agents start them in the [terminals](../src/terminal/agents.rs), where the user sees them. They belong to the project and end with the window, or when another project is opened. Starting one and typing to it need permission. |
| Model server | `model_runtime.py` | The window detects a running server and can start and stop its own, or connect to one elsewhere with an address and an API key. `siecode model` and `siecode ask` start it too. Starting a real llama-server, and stopping it with SIECode, have been checked on Windows. |
| Codex and Claude Code | Codex's app-server and Claude Code's stream-json | The [adapter](../src/agent_bridge.rs) passes answers, permission requests and session continuation to the window. Tests use test processes; ignored tests (`live_claude_continues_when_a_background_command_ends`, `live_codex_keeps_background_commands_between_messages`) run the installed clients. |

## Not ported

- `diagnostics`: static syntax checking. The agent can run the project's own compiler or checker with the `run` tool.
- `browser` and `desktop`: controlling a browser and the desktop. A program that does it can be added as a [tool server](architecture.md#tools-of-other-programs).
- `semantic_link`: connections and purposes recorded by the agent itself.
- Exporting diagnostics, generation traces and full command log files.

The old JSON protocol, alternative engine modes and embedding vectors were left out on purpose.

## Deliberate differences

- The window has no Git diff button, path field or Codex and Claude Code proposal button, because the prototype has none. The commands `changes`, `preview`, `propose-codex` and `propose-claude` work on the command line.
- Button fills, icons, the conversation list and the warm tones follow the original [design](SIECode.pdf) instead of the prototype. Dim text is lighter than in the design, so that it is readable.
- A window narrower than 750 points shows one side panel at a time.
- The side panels can be resized by dragging the edge between panels. A double click restores the default width. Widths are not saved.
- A permission decision leaves one line in the conversation. There is no output area: a command's output is in its step, and programs that keep running are seen in terminals.
- The window has its own title bar instead of the Windows one. The window is moved by the empty area at the top and resized from its edges.
- Changes and events start collapsed. The counter in the heading gives the number of rows.
- Besides a one-line command, `run` accepts a script of several lines, for PowerShell on Windows and the shell on Linux, which is shown in full in the permission request. A one-line command can be allowed for the rest of the conversation or by a saved rule, also in a terminal. Scripts ask every time, unless everything in the conversation is allowed.
- A Codex or Claude Code request is cut off only when the agent has been silent for 15 minutes, or for an hour when the project has tool servers, as an agent says nothing while such a tool works. Time spent waiting for permission does not count.
- One Codex or Claude Code process runs for each open conversation (`agent_bridge::Running`) and ends when the conversation changes, the process ends by itself, or SIECode closes. A failed or stopped request keeps it. Ending it after every message killed the commands Claude Code had started in the background, and when resumed, Claude Code first answered their end, which was taken for the answer to the message. Claude Code echoes each message (`--replay-user-messages`), so a result before the echo belongs to a turn of its own and is shown as a message. When a background command ends, Claude Code starts a turn by itself; `Workspace::watch_agent` notices it and shows it like any other. Codex never starts a turn by itself. Instructions sent while Codex works go to the running turn (`turn/steer`); one that arrives as the turn ends starts the next turn. Codex marks the texts it writes along the way as `commentary`, which are shown as messages, and its answer as `final_answer`.
- A new file keeps the line endings the model gave.

The original project data is kept during the port. Use a copy to check a migration. If the prototype's behaviour changes for a good reason, record the change and its effect here.
