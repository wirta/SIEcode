# SIECode handoff: 0.20.2

Where the work stands. The [architecture](../architecture.md) names the owners and explains each
rule, and [performance](../performance.md) holds the measurements.

## What 0.20.2 brings

From a review by Codex after a day's work in a large C# project:

- **Agents see where a terminal stands** when they read it, and `remove` takes away an idle one. For
  one that the user opened they ask ([architecture](../architecture.md#agents-in-the-terminals)).
- **The edit check** no longer puts a file that was moved or deleted earlier down to the next command.
  Known: it still does when that command changes something else in the same folder.
- **The debug log** counted Claude Code's calls to the terminals as calls to the map, so its map
  counts up to 0.20.1 are too high for Claude Code. Codex's are right.

**Tried and not kept:** the code of a function in the answer of `explain`. Real agents saved nothing
that could be proven ([performance](../performance.md)). The work is kept with its tests in the local
branch `explain-code`: `git cherry-pick explain-code` brings it back.

## What 0.20.1 brought

**SIECode runs on Linux**, from the same code. What differs between the systems is in
`src/platform` only, and a test keeps it there. New in it are the terminals with bash, the window's
drawing with OpenGL, and the desktop's dialogs, keyring and terminal windows over D-Bus. Of the
libraries only `x11-dl` and `as-raw-xcb-connection` are new, and Windows has fewer than before.

For every system: the window can be 640 by 500 points and then shows one side panel, dragging it
twice works, and a saved session is packed by SIECode's own zip writer.

## What 0.20.0 brought

**A real terminal**, written in SIECode itself without a new library
([architecture](../architecture.md#terminals)):

- The terminal section runs PowerShell in a Windows pseudo console, so colours, single keys,
  full-screen programs, the mouse and Ctrl+C work, and Claude Code and Codex run in it. The old
  terminal behind pipes is gone.
- The panel is for quick commands, with
  [a field at the bottom](../architecture.md#the-field-in-the-panel) that shows PowerShell's own
  line. The four corners in the heading show the terminal over the whole window, where it is like
  any other.
- The text follows the panel's [width](../architecture.md#the-width), also after a command has run.
- SETTINGS > TERMINALS adds, renames and orders the terminals.
- Characters that the window's font lacks come from the fonts of Windows, in the whole window.

**Agents work in the terminals**, with the user's permission
([architecture](../architecture.md#agents-in-the-terminals)). They run commands, answer programs, stop
them and open new terminals. The tool `terminal` replaces the map's operation of that name.

**Programs that keep running are seen in terminals only.** The section OUTPUT, its setting and the
local agent's hidden processes are gone. The local agent starts servers in the terminals. SIECode's
own model server has the section MODEL SERVER, a
[terminal that takes no keys](../architecture.md#the-model-servers-terminal).

**Tools of other programs, for every agent**
([architecture](../architecture.md#tools-of-other-programs)):

- SETTINGS > TOOL SERVERS lists programs such as Blender once, with the projects that use them.
  Claude Code, Codex and the local agent all get their tools, and single tools can be switched off.
  The local agent has an MCP client of SIECode's own.
- Codex asked before it used such a tool, and SIECode refused without a word. Now the user is asked,
  with the server, the tool and readable code. What SIECode still refuses, it tells.
- Pictures that a tool returns stand in the conversation, and the local model gets them.
- `wire` carries the messages for Codex, Claude Code and the tool servers. It was part of
  `agent_bridge`.
- Codex got no tools at all in a folder with an apostrophe in its name. Now it does.

**Links in answers** also work with a slash before the drive, with percent escapes, spaces and line
numbers, and from the project's folder ([architecture](../architecture.md#links-in-an-answer)).

**The window draws itself**, which ends a memory leak
([architecture](../architecture.md#the-window)):

- Up to 0.15.3 the window's memory grew by about 210 bytes with every redraw. `wgpu` made two new
  buffers each time, and Intel's graphics driver keeps 87 bytes for each, even after it was given
  back.
- `desktop::window` runs the window and `desktop::direct3d` draws it with Direct3D 11, with two
  buffers that are used again. `eframe`, `wgpu` and OpenGL are gone, and with them 54 of 161
  libraries. `egui` still lays out the interface and `winit` still opens the window.
- `SIECODE_RENDERER=software` draws on the processor, as does a computer without a working graphics
  card. The value `glow` is gone.

## What the versions before it brought

- **0.15.3: fewer libraries.** 161 packages of others instead of 198. SIECode draws its logo and icon,
  computes SHA-256, replaces files and opens Windows' file dialog itself. No library comes in without
  the user's yes: [libraries](../libraries.md) lists what is allowed, and a test compares it with
  `Cargo.lock`. The license file has each license once.
- **0.15.2: the check of a commit** (`edit_check::commit`) and a better ranking in `find`. The user
  chooses how the local model picks its words, and a field takes every other llama-server option.
  llama-server since September 2026 refuses `--no-mmap`, so SIECode passes `--load-mode none` where
  the server has it.
- **0.15.1:** a window opened again from the taskbar no longer shows its buttons stretched over the
  whole window.
- **0.15.0: large projects.** The project's code, its data and scratch have limits of their own.
  SETTINGS > PROJECT labels tests, archives and ignored files. `overview` shows folders and `impact`
  groups many users. The map follows more of C#. The edit check covers what a command changed, and
  after a compaction the agents are told where the work stands.

`code_parser::VERSION` is 6, so a project indexed before 0.15.0 is indexed again on its first question.

## Verification of 0.20.2

On 1 January 2027, on Arch Linux: formatting and Clippy are clean, 285 Rust tests pass with nine
ignored, and so do the smoke checks and the knowledge, search and impact checks. No library was added.
In a window on a virtual screen, with a stand-in for Claude Code: reading, running and removing in the
terminals, both answers to the question, and who opened a terminal after a restart.

Not verified: a window on Windows, and real Codex in the terminals. The self-test of `left_behind_benchmark.py`
fails on this computer, with 0.20.1 too, because its .NET 8 cannot read `.slnx`.

## Verification of 0.20.1

On 31 December 2026, on Arch Linux with XFCE: formatting and Clippy are clean, the Rust tests pass,
and so do the smoke checks, the knowledge, search and impact checks and `tests/keyring_smoke.py`.
No security problem is known in the libraries. The Rust tests pass on Windows too, on GitHub's
computers.

- **In a window on a virtual screen:** typing, copying, pasting text and a picture, a terminal,
  choosing a project in the real dialog, an agent in a terminal window, saving a session, and
  snapping beside a panel with the real `xfwm4`.
- **By the user on the real desktop:** the window, snapping, and Claude Code found from the menu's PATH.

Not verified: a real keyring (only the one that the test plays), the agents' installers and sign-ins,
Wayland, other desktops than XFCE, and a conversation with a real agent in the Linux window.

## Verification of 0.20.0

On 30 December 2026: formatting and Clippy are clean and 280 Rust tests passed, with eight ignored.
The packaged program passed both smoke checks, the knowledge, search and impact checks and the
self-test of `left_behind_benchmark.py`. `tests/third_party.py` found the list right and no known
problem. No library was added.

Checked in the running window:

- **The terminal:** PowerShell, Python, `git log`, Claude Code and Codex with a new line by
  Shift+Enter, selecting and copying, the wheel and clicks in a program that follows the mouse,
  changes of width, stopping, closing with and without a running command, and all three themes.
- **The field in the panel:** typing, Tab completion, earlier commands, a long command, moving the
  cursor and selecting with the mouse, a running program, Ctrl+C, an unfinished command, `cls`,
  `exit`, a half-typed command in both views, two window sizes and two themes. A test does most of
  this with the real PowerShell.
- **Agents in the terminals,** with a program that speaks Claude Code's protocol in its place:
  allowing, denying, a new terminal, a long command, a program that asks, stopping, and a minimized
  window. A test does the same with the real PowerShell and no window. The real Claude Code and Codex
  were asked once each to start a web server, without a word about terminals. Both opened a new
  terminal for it by themselves.
- **The model server's terminal and the local agent,** with llama.cpp b13815 for the processor and
  Qwen3 1.7B: starting, stopping and starting again, the whole window, Escape, a server that fails, and
  a web server that the agent started. With the prompt as it is now the small model chose the terminal
  for it five times of five, against three times of eight with two earlier wordings.
- **The tools of other programs,** with the real Claude Code and Codex and with the local agent. The
  model and the program behind the tools were stand-ins, so nothing was sent anywhere: the question
  before a tool runs, allowing all, a picture, a tool that fails or is switched off, a server that does
  not start or asks for a form, a server switched off between two messages, one that starts with a
  script as `npx` does, and the settings page in the smallest window.
- **Links,** which opened the right folder or file.
- **The new drawing,** compared with the old: no colour differs by more than one step of 255. Two tests
  read back what the card drew, one of them after the card was lost. Also full screen, maximizing,
  several sizes, 24 openings from the taskbar, sizing in Windows' own loop, the question before
  closing, the file dialog, a pasted image, settings, the large terminal and drawing on the processor.

Earlier results are in performance: the
[check of a commit and `find`](../performance.md#search-ranking-and-the-check-of-a-commit-29-december-2026),
[live agents](../performance.md#agent-trials-of-0150-29-december-2026) and
[C# links](../performance.md#accuracy-of-connections).

### Not verified

- Blender itself, which is not on the development computer, and a real model that works in it.
  How well a small local model uses such tools is unmeasured.
- Answering a program and stopping one by the real Claude Code and Codex.
- The new drawing on graphics cards other than Intel UHD 620, on Windows 10, and through a real update
  of the graphics driver.
- Pasting text into the terminal with the right mouse button, since the window became SIECode's own.
- The terminal with a PowerShell profile of the user's own, and with an input method for Chinese,
  Japanese or Korean. A prompt changed in the shell, as a Python environment does, is tested in code.
- The Codex brief after a compaction, and the notice of what a command left behind, in a live Codex
  session. The bridge is tested with a simulated server.
- A click through SETTINGS > PROJECT by a person. Adding, removing and correcting labels is tested in
  code, and the page was checked by screenshot.
- A gain from the notices after an edit, a command or a commit, and from the brief after a compaction.
  In every trial so far the agent had already searched for the same places.

## Known gaps

- Forms and sign-in pages that a tool server wants to show are declined, and the user is told.
  A server that is reached by a web address cannot be added, only one that a command starts.
- Some older functions are still long, at 175 to 260 lines: `main::run`,
  `Codex::follow` and `Codex::turn`, `local_agent`'s `execute` and `Map::impact`.
- `impact` of a class that most of a large C# project uses is slow enough to
  keep an agent waiting, as it was in 0.14.0. Where the time goes has not been
  studied.
- `find` with a description in ordinary words can still put an unrelated method
  first, and files that every task touches still lead "Earlier tasks".
- C# overloads are one name, and the type of `new` in an argument is unknown.
- The edit check still gives some false names, mostly for a function whose
  common name another language passes to something like `call`.
- A command that runs in the background is not checked.
- Windows starts programs from the Microsoft Store, such as its Python, outside the job object
  that ends an agent's programs. The local agent's `run` and the terminals end them anyway. One
  that Claude Code or Codex started by itself in the background may go on after SIECode closes.
  This has not been tried.
- What a program adds to the end of PowerShell's prompt can stand in the terminal's field
  until the next command (see the [architecture](../architecture.md#the-field-in-the-panel)).
- In the terminal, accents written apart from their letter are left out, emoji have
  one colour, and links cannot be clicked. A terminal always runs Windows' own
  PowerShell 5.1, and bash on Linux.
- On Windows a character that neither the keyboard nor the console's code page has, such as a euro
  with an American keyboard, does not reach PowerShell when it is typed. A command of an agent with
  one is not run, and the agent is told. It was seen on GitHub's computers and is older than 0.20.1.
- With bash 5.3 before 5.3.20, letters that are deleted can stay visible after a long prompt when the
  terminal has become wider. It is bash's own fault, and only what is shown is wrong.
- On SETTINGS > PROJECT a long row at a large text size cuts off the file count.

## Next

1. **Linux:** an AppImage and the AUR. The terminals know their folder and exit codes only with
   bash. **Nobody has tried 0.20.1 or 0.20.2 in a running window on Windows**, only the tests of 0.20.1 ran there: look
   at the clipboard, links, the drawing, the file dialog, the session's zip and dragging the window.
2. **macOS.** It shares `src/platform/unix`, but finds processes in `/proc`, which macOS lacks.
3. **Start commands for terminals, then group chat,** which the user asked for: see [upcoming](../upcoming.md).

## Postponed by the user's agreement

Reminders of the user's earlier decisions, hints about repeated errors,
comparing images, build and test commands in the project settings, and a switch
for the edit check.

## Unresolved from 0.14.0

- HTTPS servers are refused. The HTTP client is built without TLS.
- Commands the agent runs inherit `SIECODE_LLAMA_API_KEY`, when a key is given there.
- Strata lets the model think before it answers, while SIECode's own
  llama-server runs with reasoning off. The effect on speed and quality is
  unmeasured.
- The automatic continuation after a five-hour limit now waits a minute past
  Claude Code's reported reset. No real interruption is recorded with that
  change, or for Codex.
- The effect of automatic note hints on real work is unmeasured. Keep
  `SIECODE_NOTE_HINTS` unset by default.
- No result is recorded for Strata's sharing port between two computers with a
  real model behind it, an external llama-server that needs a key, or the Remove
  saved key button.
- The live Codex approval stall was not reproduced. If it recurs, capture the
  request ID, reply and next agent event around `Workspace::answer` and
  `Codex::follow`.

## Resume here

Nothing is half done. The user tries Blender on another computer. The largest known gap is that `impact`
is slow in large C# projects. A release raises only the last number, so 0.20.2 comes next; the user
decides when the others change.
