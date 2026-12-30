# SIECode handoff: 0.15.3

## Current state

0.15.3 is released. The [architecture](../architecture.md) names the owners and
explains each rule.

What 0.15.3 brought:

- **Fewer libraries.** The program holds 161 packages of others instead of 198
  (`cargo tree -e normal,no-proc-macro`). SIECode now draws its logo and icon
  (`artwork`), computes SHA-256 (`sha256`), replaces files (`safe_save`) and
  opens Windows' file dialog (`desktop::file_dialog`) itself. SQLite went from
  3.46 to 3.55, which closes a known security problem, and `serde_json` to 1.0.157.
- **No library without the user's yes.** [Libraries](../libraries.md) lists what is
  allowed and why. A test compares the list with `Cargo.lock`, and
  `tests/third_party.py` asks osv.dev for known problems before a release.
- **The license file.** `THIRD_PARTY_LICENSES.txt` lacked the font's license and
  repeated the others 146 times. It now has each license once: 89 KB, not 2 MB.
- A read-only file that is put back stays read-only.

Since 0.15.3, not released yet: **a real terminal**, written in SIECode itself
without a new library.

- The terminal section now runs PowerShell in a Windows pseudo console, so
  colours, single keys, full-screen programs, the mouse and Ctrl+C work, and
  Claude Code and Codex run in it. The four corners in its heading show it over
  the whole window.
- The owners are `pty`, `terminal` with its parser, screen, lines and log, and
  `desktop::terminal_view` (see the [architecture](../architecture.md#terminals)).
  The old terminal behind pipes is gone.
- Characters that the window's font lacks now come from the fonts of Windows, in
  the whole window.
- **Agents work in the terminals**, with the user's permission: they run commands, answer
  programs, stop them and open new terminals (see the
  [architecture](../architecture.md#agents-in-the-terminals)). The tool `terminal` replaces the
  map's operation of that name.
- The text follows the panel's width, also after a command has run (see the
  [architecture](../architecture.md#the-width)).
- SETTINGS > TERMINALS renames the terminals and changes their order.
- The panel has its input field back, at the bottom. It shows PowerShell's own line, so Tab
  and earlier commands work in it (see the
  [architecture](../architecture.md#the-field-in-the-panel)). Over the whole window the
  terminal is like any other.

- **Programs that keep running are seen in terminals only.** The section OUTPUT, its setting and
  the local agent's hidden processes (`processes`, the tool `process`) are gone. The local agent
  starts servers in the terminals. SIECode's own model server has the section MODEL SERVER, a
  terminal that takes no keys (see the [architecture](../architecture.md#the-model-servers-terminal)).

And also not released yet: **the window draws itself**, which ends the memory leak.

- Up to 0.15.3 the window's memory grew by about 210 bytes with every redraw.
  `wgpu` made two new buffers each time, and Intel's graphics driver keeps 87 bytes
  for each, even after it was given back.
- `desktop::window` now runs the window and `desktop::direct3d` draws it with
  Direct3D 11, with two buffers that are used again
  (see the [architecture](../architecture.md#the-window)). `eframe`, `wgpu` and
  OpenGL are gone, and with them 54 of 161 libraries. `egui` still lays out the
  interface and `winit` still opens the window.
- `SIECODE_RENDERER=software` draws on the processor, as does a computer without a
  working graphics card. The value `glow` is gone.

And also not released yet: **tools of other programs, for every agent**.

- SETTINGS > TOOL SERVERS lists programs such as Blender once, with the projects that use
  them. Claude Code, Codex and the local agent all get their tools, and single tools can be
  switched off. The local agent has an MCP client of SIECode's own, without a new library
  (see the [architecture](../architecture.md#tools-of-other-programs)).
- Codex asked before it used such a tool, and SIECode refused without a word. Now the user is
  asked, with the server, the tool and readable code. What SIECode still refuses, it tells.
- Pictures that a tool returns stand in the conversation, and the local model gets them.
- **Links in answers** also work with a slash before the drive, with percent escapes, spaces
  and line numbers, and from the project's folder
  (see the [architecture](../architecture.md#links-in-an-answer)).
- `wire` now carries the messages for Codex, Claude Code and the tool servers. It was part of
  `agent_bridge`.

What 0.15.2 brought:

- **The check of a commit.** After a command that commits, the agent is told
  which long functions grew, which new functions do the same as another and
  which code the commit spreads to several places (`edit_check::commit`).
- **`find` ranking.** Common words are left out, word endings do not matter, and
  a file's own rank and name count. `tests/find_commit_benchmark.py` measures it.
- **PHP.** A letter such as "é" right after a short tag no longer stops the index.
- **The local model's words.** SIECode no longer sets `--top-p`, `--top-k` and
  `--min-p`. The user chooses them beside the temperature, or the model's own
  values apply. A field for llama-server's command line takes every other option.
- **llama-server since September 2026.** It refuses `--no-mmap`, so SIECode could
  not start it. SIECode now passes `--load-mode none` where the server has it.
- **Programs without a window.** `agent_process::hidden` alone keeps Windows from
  opening a console window for a program that SIECode starts.

Results of the first two are in
[performance](../performance.md#search-ranking-and-the-check-of-a-commit-29-december-2026).

The local model was checked with llama.cpp b13805 for the processor and a small
model. The server used the values in the model file when nothing was chosen, the
user's values when all four were, and the options from the command line field. It
also started and answered with every limit left empty.

In live sessions the notice after a commit reached Claude Code once and Codex
three times of three, and both quoted it. In the first Codex session it was
missing: Codex on Windows runs a command through `cmd`, Git Bash or one shell
inside another, and SIECode only looked inside PowerShell. `friction::script`
now looks inside all of them.

What 0.15.1 brought: a window opened again from the taskbar no longer shows its
three buttons stretched over the whole window for a moment. A minimized window
now has no size, so it keeps its last frame.

What 0.15.0 brought:

- **Index scope.** The project's code, its data and scratch have limits of their
  own, so data and temporary copies no longer push code out of the map.
  SETTINGS > MEMORY shows how full each part is and what was left out.
- **SETTINGS > PROJECT.** The user can label folders and patterns as tests,
  archive, ignored or project code. The page shows what SIECode decides by
  itself and what it only suggests.
- **Map answers.** A large project's `overview` shows folders in two levels.
  `impact` groups many users by file, names the nearest tests first and says
  which files hold the others. A right name under a wrong type is answered and
  said. `notes` without words lists the latest, and the end of a background task
  is no longer recorded as the user's message.
- **C#.** The map follows generic calls, `out` arguments, tuples, extension
  methods, `with` and initializers, inherited members and collections of the
  project's own. `tests/csharp_accuracy.py` compares it with the C# compiler.
- **Edit check.** It also covers what a command changed, for Claude Code, Codex
  and the local agent, and after a command that failed. Its rules give fewer
  false names. With debug learning on it writes `.siecode/debug/edit-check.log`.
- **After a compaction** Claude Code and Codex are told which files are changed
  and not committed, which warnings still hold and which command failed last.
- **Code layout.** The map, the project index, the edit check and the settings
  window are split by job into files of their own. Git is asked in one place
  (`review::ask`), and one function tells whether a project has an index
  (`memory::exists`). Every agent reports a change by `edit_check::after_edit` or
  `after_command`.

`code_parser::VERSION` is 6, so each project is indexed again on its first
question.

## Verification

On 29 December 2026, with the released code: formatting and Clippy are clean and
235 Rust tests passed, with eight ignored. The packaged program passed both smoke
checks, the knowledge, search and impact checks and the self-test of
`left_behind_benchmark.py`. `tests/third_party.py` found the list right and no
known problem.

The program before the libraries were replaced and the one after it built the
same index of SIECode and answered 98 questions alike. They also gave the same
answers from an existing 42 MB database, which 0.15.2 can still read afterwards.
The dialogs for a folder, for several images and for a model file were opened
and answered in the running window. The mascot is the same to the pixel, the icon
looks the same, and the logo is sharper than before.

The accuracy of C# links and the replay of the edit check are in
[performance](../performance.md#accuracy-of-connections).

Splitting the files in 0.15.0 changed no answer: the program from before it and
the one after it built the same index of SIECode and of Serilog and answered 196
questions alike.

The problems reported from a long real session were repeated one by one with
0.13.4 and 0.15.0. The same edits by the edit tool, `sed`, a Python
script, `git apply` and PowerShell now give the same notice. 100 MB of scratch
no longer takes any project code out of the map.

In live Claude Code sessions with a small model, the notice arrived after a
failing `sed` command and after a PowerShell command, and the brief after a real
`/compact`. The PROJECT and MEMORY pages were checked by screenshot in a small
and a large project.

[Live agents](../performance.md#agent-trials-of-0150-29-december-2026) solved
all four benchmark tasks with both 0.13.4 and 0.15.0. One round shows no
clear difference in cost. In a large private C# project 0.15.0 answered a
question about callers with less than half the tokens where 0.13.4's list was
incomplete, and cost the same where it was complete.

The terminal was checked in the running window: PowerShell, Python, `git log`,
Claude Code and Codex with a new line by Shift+Enter, selecting and copying,
the wheel and clicks in a program that follows the mouse, changes of width,
stopping, closing with and without a running command, and all three themes. Its
speed and cost are in [performance](../performance.md#the-terminal-30-december-2026).

The field in the panel was checked in the running window: typing, Tab completion, earlier
commands, a long command, moving the cursor and selecting with the mouse, a running
program, Ctrl+C, an unfinished command, `cls`, `exit`, a half-typed command in both views,
two window sizes and two themes. A test does most of this with the real PowerShell. It
costs no processor time that could be measured.

The agents' work in the terminals was checked in the running window with a program that
speaks Claude Code's protocol in its place: allowing, denying, a new terminal, a long command,
a program that asks, stopping, and a minimized window. A test does the same with the real
PowerShell and no window. The real Claude Code and Codex were asked once each to start a web
server, without a word about terminals. Both opened a new terminal for it by themselves, and
checked it with a command of their own. Renaming, moving, adding and removing terminals and a new
width of the panel were checked in the window too.

The model server's terminal and the local agent's use of the terminals were checked in the running
window with llama.cpp b13815 for the processor and Qwen3 1.7B: starting, stopping and starting
again, the whole window, Escape, a server that fails, and a web server that the agent started.
The small model first chose `run` for the web server. With the prompt as it is now it chose the
terminal five times of five, against three times of eight with two earlier wordings. With the
server idle the window takes 0.5% of a core instead of 0.8%, as it no longer redraws four times a
second, and each request to the model is 245 tokens shorter.

The tools of other programs were checked in the running window with the real Claude Code and
Codex and with the local agent. The model and the program behind the tools were stand-ins, so
nothing was sent anywhere. Checked: the question before a tool runs, allowing all, a picture, a
tool that fails or is switched off, a server that does not start or asks for a form, a server
switched off between two messages, one that starts with a script as `npx` does, and the settings
page in the smallest window. Links were clicked in the window and opened the right folder or file.
With this code formatting and Clippy are clean and 280 Rust tests passed, with eight ignored.

The new drawing was compared with the old in the running window: no colour differs
by more than one step of 255. Two tests read back what the card drew, one of them
after the card was lost. Checked in the running window: full screen, maximizing, several sizes,
24 openings from the taskbar, sizing in Windows' own loop, the question before
closing, the file dialog, a pasted image, settings, the large terminal and drawing
on the processor. Its memory, speed and start time are in
[performance](../performance.md#the-windows-own-drawing-30-december-2026). With this
code formatting and Clippy are clean and 266 Rust tests passed, with eight ignored.
osv.dev could not be reached, so `tests/third_party.py` has to run again before a
release. No library was added or changed version.

Not verified:

- Blender itself, which is not on the development computer, and a real model that works in it.
  How well a small local model uses such tools is unmeasured.
- Answering a program and stopping one by the real Claude Code and Codex.
- The new drawing on graphics cards other than Intel UHD 620, on Windows 10, and
  through a real update of the graphics driver.
- Pasting text into the terminal with the right mouse button, since the window
  became SIECode's own.
- The terminal with a PowerShell profile of the user's own, and with an input
  method for Chinese, Japanese or Korean. A prompt changed in the shell, as a
  Python environment does, is tested in code.
- The Codex brief after a compaction, and the notice of what a command left
  behind, in a live Codex session. The bridge is tested with a simulated server.
- A click through SETTINGS > PROJECT by a person. Adding, removing and
  correcting labels is tested in code, and the page was checked by screenshot.
- A gain from the notice after an edit or a command. In every trial so far the
  agent had already searched for the same places.
- The effect of the brief after a compaction on the work that follows it.
- Whether an agent does better work with the notice after a commit.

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
  PowerShell 5.1.
- On SETTINGS > PROJECT a long row at a large text size cuts off the file count.

## Next

1. **macOS and Linux.** The [window](../architecture.md#the-window) needs a painter
   for each, and the terminal its pseudo console and a hook for the shell.

## Postponed by the user's agreement

Reminders of the user's earlier decisions, hints about repeated errors,
comparing images, build and test commands in the project settings, and a switch
for the edit check.

## Unresolved from 0.14.0

- HTTPS servers are refused. The HTTP client is built without TLS.
- Keys are saved only on Windows. Elsewhere only `SIECODE_LLAMA_API_KEY` works.
  Commands the agent runs inherit that variable.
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

Nothing is half done. The terminal, the window's own drawing and the tools of other
programs wait for a release. Blender is to be tried by the user on another computer.
The largest known gap is that `impact` is slow in large C# projects. A release raises
only the last number; the user decides when the others change.
