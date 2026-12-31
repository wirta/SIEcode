# SIECode

**The semantic engine for AI coding agents.**

SIECode gives Claude Code, Codex and local models a semantic understanding of your project: what
each piece of code is, what it uses, what uses it, what a change would break and which tests reach
it. The knowledge is checked against the files on every question, so it is never out of date.
SIECode also keeps a searchable memory of every earlier session, in every agent.

Agents ask SIECode instead of rereading the code base and guessing what happened before. They
get small, exact answers with file and line, so they need fewer tokens, make fewer mistakes, and
can start a fresh session at any time without losing the thread. Less context also means a
local model needs less memory, so a larger model fits on the same GPU.

> **Status: early development.** SIECode works on Windows, where it is measured, and is new on
> Linux. macOS is planned. See [Platforms](#platforms).

[Getting started](#getting-started) | [The desktop app](#the-desktop-app) | [Commands](#commands) |
[Local models](#local-models) | [Developer documentation](docs/README.md) |
[Instructions for coding agents](AGENTS.md)

## Results at a glance

Measured on SIECode's own source, each answer checked against the code and each change by a
hidden test. Early figures, mostly one run per task: see [the details](#early-benchmark-results).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/answers-dark.svg">
  <img alt="Questions answered correctly: Claude Sonnet 81% to 100%, GPT-6.1-Sol 86% to 96%, GPT-6-Luna 62% to 96%, a local Qwen3.6 35B 63% to 96%" src="docs/images/answers-light.svg" width="820">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/sessions-dark.svg">
  <img alt="A fresh session finishes earlier work: 0 of 3 without SIECode for every model; with it 3/3 for Claude Haiku, Claude Sonnet and GPT-6.1-Sol, 2/3 for GPT-6-Luna and the local model" src="docs/images/sessions-light.svg" width="820">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/context-dark.svg">
  <img alt="Largest context the local model needed: answering a question 13k to 18k tokens, changing the code 68k to 34k, continuing earlier work 105k to 37k" src="docs/images/context-light.svg" width="820">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/calls-dark.svg">
  <img alt="Tool calls Claude needed for 8 questions: Haiku 53 to 27, Sonnet 28 to 15" src="docs/images/calls-light.svg" width="820">
</picture>

<details>
<summary>The same results as a table</summary>

| | Without SIECode | With SIECode |
| --- | --- | --- |
| A fresh Claude session continues earlier work (Haiku and Sonnet) | 0/3 | **3/3**, cheaper than resuming the old session |
| A fresh Codex session continues earlier work (GPT-6.1-Sol) | 0/3 | **3/3**, as good as resuming the old session |
| Claude answers questions about the code | 53 tool calls (Haiku), 81% correct (Sonnet) | **half the calls and cost**, 100% correct |
| Codex answers questions about the code (GPT-6-Luna, GPT-6.1-Sol) | 62% and 86% correct | **96%** and **96%** |
| A local model on one RTX 3080 Ti, questions | 63% correct, 87 calls (Claude Code) | **96%** correct, 33 calls (SIECode's agent) |
| The same local model, code changes | 3/6 (Claude Code) | **5/6** (SIECode's agent) |
| The same local model continues earlier work | 0/3 (Claude Code) | **2/3** |
| Largest context the local model needed for a task | 105,000 tokens | **37,000 tokens** |

</details>

## Why it is different

- **It understands code, not just text.** Search tools find where a word appears. SIECode knows
  what the code means: each definition, what it calls and uses, what calls and uses it, which
  tests reach it, and how one piece of code leads to another. An agent asks "what does a change
  to `walk` affect?" and gets every caller, the tests and the files, in one answer.
- **Knowledge that cannot go stale.** SIECode rereads every changed file before it answers, so
  there is no index to rebuild and no outdated answer, whoever changed the code. Its own parser
  needs no compiler or language server, and it found 97.5% of the calls the Rust compiler sees.
- **Evidence, not guesses.** The engine itself uses no AI model. Every answer points to file and
  line, and **certain** connections (the name or type leads to the definition) are kept apart from
  **possible** ones. The same question gets the same answer every time.
- **Start fresh instead of fighting a full context.** Long sessions degrade and compaction loses
  details. With SIECode a brand-new session picks up where the last one stopped: Claude went from
  0/3 to 3/3 and paid less than resuming the old session, Codex from 0/3 to 3/3.
- **One memory for every agent.** Claude Code, Codex and SIECode's own agent share one searchable
  history of every session in the project, including the parts compaction removed. Work started
  in one agent can be continued in another.
- **Larger local models on the same GPU.** The memory a model needs grows with its context. With
  SIECode the local model's largest task needed 37,000 tokens of context instead of 105,000, so
  the context can be set three times smaller. On a 12 GB RTX 3080 Ti that freed 1.2 GB for the
  model's own weights and made it 7% faster; for a typical dense model it frees about 9 GB, room
  for a model one size larger. [How this was measured](#bigger-local-models-on-the-same-gpu).
- **Small models do real work.** The answers are short and exact, so a small model does not need
  to read whole files: a local model on one consumer GPU answered 96% of the questions with
  SIECode's agent, against 63% in Claude Code, and GPT-6-Luna in Codex went from 62% to 96%.
- **Native and light.** One Rust binary with SQLite built in. On a laptop processor from 2017 it
  mapped its own 59,000 lines in 4.7 s, once, with at most 35 MiB of memory. After that an answer
  takes about 0.1 s. Nothing leaves your machine except what your agent sends to its own provider.

## What it does

### A project map that is never stale

Agents normally learn a project by searching and reading files, again in every session. SIECode
answers the questions they actually have:

| Ask | You get |
| --- | --- |
| `find stop button` | Ranked locations, matching files, relevant notes and earlier work |
| `find --more stop button` | A larger set of locations and broader note matches |
| `explain Journal::compact` | What a definition is, what it uses and what uses it, with file:line for each, and the strings, data and documents that name it |
| `impact project_search::walk` | Known and possible callers, tests found within four steps, and what names it where no compiler checks |
| `impact [Store.Save, Store.Load]` | Shared results once, with numbers showing which targets they apply to |
| `explain [Store, Journal]` | Each answer in turn, numbered, up to eight |
| `notes invoice latency` or `notes #1 #2` | Active claims, evidence and other claims on the same subject |
| `duplicates invoice` | Possible copies of functions, including simple local renames |
| `history invoice agent=codex since=2026-12-01` | Matching earlier messages. Also accepts `role=assistant` and `session=ID_PREFIX` |
| `path Workspace::send local_model::complete` | How one piece of code leads to another |
| `overview src` | The files, what each is for and which files they use. A large project is shown as its folders first |

`find` takes ordinary words. Common ones are left out and word endings do not matter.

Before every answer SIECode rereads the files whose size or modification time changed, no matter
which program changed them. There is no index to rebuild and no stale answer. It covers Rust, C#,
JavaScript, TypeScript, Python and PHP, with its own parser: no compiler, language server or
third-party parsing library. WordPress hooks are followed from where they run to their callbacks.

Every other file is listed too: text of any kind is searched, large data files are kept as an
outline, and images and sounds are found by name. Files that `.gitignore` leaves out are left out,
and so are files that hold keys and passwords. Agents are told which files the map does not read
whole, so they know when to search instead.

### Memory that survives compaction and new sessions

Long sessions degrade, and compaction summaries drop the details that matter later: the exact
error, the decision and its reason, what was already tried. SIECode keeps them findable:

| Ask | You get |
| --- | --- |
| `history` | The latest sessions and where each one stopped |
| `history vendor folder rule` | The earlier messages that match, most relevant first |
| `message 120` | One message exactly as it was, with its neighbours |

SIECode reads Claude Code's and Codex's own session files without changing them, and its local
agent's archive, into one search index. That covers sessions started inside or outside SIECode, and
the asking session's own beginning after it was compacted. A session started in one agent can be
continued in another, and a new session can pick up unfinished work instead of starting over, so you
can start one before quality drops. When a long
job was stopped halfway, as a usage limit stops it, a fresh session with SIECode finished all of
it with Claude Code and with Codex, while one without SIECode lost most of it
([measurements](docs/performance.md#a-long-job-stopped-by-a-usage-limit)).

### Knowledge that grows with use

What an agent establishes with effort, and the code does not say by itself, can be kept with
`learn`: where data lives, how a feature flows, a convention, a pitfall. Each fact cites its file
and lines, and is marked for checking when those lines change. For example, use
`learn invoice latency | Measured: p95 was 80 ms at abc123. billing.rs:42 Recheck: cargo bench`.
Use `Tested:` for a test result and `Inferred:` for a hypothesis. These labels record the author's
claim. SIECode checks cited lines and never runs a saved command. `explain` and `impact` show
notes about their targets. `find` shows locations first and also
lists the files that earlier tasks about the same words edited and read, learned from the agents'
sessions without anyone writing anything. **SETTINGS → MEMORY → Open memory map** shows it all as a
network: the files and how they use each other, and the learned facts with the files they cite.
Search it, and click a file or fact to see what it is linked to.

### Tell it what is what

**SETTINGS → PROJECT** shows which files SIECode takes for tests and archives, and lets you correct
it. Give a folder such as `Tools/Checks/`, or a pattern such as `*Checks.cs`, one of four labels:

| Label | What it does |
| --- | --- |
| Tests | `impact` lists its functions as tests that reach what you change |
| Archive | Searchable, but left out of `duplicates`, `impact` and the warnings |
| Ignored | Left out of the index |
| Project code | Ordinary code, although its name says otherwise |

SIECode suggests folders whose names look like tests or temporary work. Temporary folders that
Git does not track are only searched as text, so a copy of a file in them never passes for the real
one. **SETTINGS → MEMORY** shows how full the index is and which files were left out.

### A warning when a change leaves something behind

A compiler catches code that still calls a removed function. It misses a field named in a string
for reflection, a shader parameter that code sets by name, a key in a data file and a mention in
a document. After each edit an agent makes, and after each command that changed code, such as a
script or `sed`, SIECode compares the definitions before and after. When a definition was removed,
or a function's parameters changed, and other places still name it, the agent is told where
without asking:

```text
SIECode checked this edit. Other places still name what it removed or changed:
_rippleVertices is no longer defined in Renderer.cs:
  Checks.cs:5 in a string: var count = Field<int>(renderer, "_rippleVertices");
  and 1 code reference in 1 file, which the compiler checks
A name in a string is often reflection or a binding by name, which no compiler checks.
```

For a definition in Rust, C# or TypeScript, code in the same language is only counted, since the
next build names each place. Code in Python, JavaScript, PHP or another language is listed. When
only counted code still names it, nothing is said. An archive folder holds history and is left out.

Claude Code hears it through a hook that SIECode sets up for the sessions it starts, Codex while
its turn runs and the local agent in the result of the edit or command. Most changes remove
nothing, and then nothing is said. Commands left running in the background are not checked.

### A look at each commit

When an agent commits, SIECode compares the code with what it was before and tells the agent what
the commit made harder to maintain, while it still knows the code:

```text
SIECode compared the committed code with the code before it. If one of these is not intended, fix it in a new commit:
Long functions that grew:
  shop::checkout  src/shop.rs:40: 171 lines, 32 more
Functions that do the same:
  desk::short  src/desk.rs:170, shop::clean  src/shop.rs:520
The same code in several places:
  project.join(".shop/orders.db").is_file()
    5 places: src/brief.rs:22, :77, :96, src/desk.rs:64, :555
```

It never stops a commit. Code that was only moved does not count, nor do tests, archives or code
that the project already repeated in many places. Most commits have nothing of this, and then
nothing is said.

### Where the work stands after compaction

When Claude Code or Codex compacts a conversation, SIECode looks up and tells the agent what the
summary may have lost: which files are changed and not committed, which warnings from its edits
still hold, and the last command that failed and has not succeeded since.

### Evidence, not guesses

Every answer points to file and line. Connections are marked **certain** or **possible**, and
"nothing found" never claims that nothing exists. The engine itself uses no AI model: answers
are computed from the code, so they are the same every time.

### One tool for every agent

SIECode offers all of this as a single read-only tool over the
[Model Context Protocol](https://modelcontextprotocol.io) (`siecode mcp`). It starts Claude Code
and Codex with the tool attached and adds a short instruction to use it. Its own local agent
runs models through llama-server or another OpenAI-compatible server and uses the same map and
history. A second tool lets the agents work in the terminals you see in the window, after asking
you.

### Tools of other programs, for every agent

Many programs, Blender among them, have a server that lets an agent work in them (an MCP server).
Add it once in **SETTINGS → TOOL SERVERS**, with a name and the command that starts it, such as
`Blender` and `uvx blender-mcp`. Claude Code, Codex and the local model then all get its tools, in
the projects you choose. Blender itself also needs that server's add-on.

- **Check** starts the server and lists its tools, with about how much of the context they take.
  Switch off those you do not need, and the model has more room for the work.
- You are asked before a tool is used, and see what it is given, such as the code that will run in
  Blender. You can allow a tool for the whole project. That counts for all three agents.
- A picture that a tool returns, such as a view of the scene, appears in the conversation. A local
  model with a multimodal projector sees it too.
- If a server does not start, SIECode says why.

A change counts from your next message. A server runs with your own rights, so add only those you
trust. Forms and sign-in pages that a server wants to show are not supported. SIECode tells you when
one asked for that.

### Native and light

One Rust binary with SQLite built in. Project data stays in the project's `.siecode` folder.
Nothing leaves your machine except what your chosen agent sends to its own provider.

## Early benchmark results

Real runs on SIECode's own source: Claude through Claude Code (version 2.1.334), OpenAI's models
through Codex (codex-cli 0.167.1), and a local model through Claude Code and SIECode's own agent.
These are early results, mostly from one run per task. The scripts are in [tests](tests) so anyone
can repeat them, and details are in the [performance notes](docs/performance.md).

**Continuing work in a new session.** In session 1 the user gives requirements or a bug report
and asks for part of the work. Session 2 is told only to continue ("Make the fix we discussed
last time"). Each result is judged by a hidden test and the whole test suite.

| Session 2 | Haiku | Sonnet |
| --- | --- | --- |
| Fresh session | 0/3 solved | 0/3 solved |
| Fresh session with SIECode | **3/3** solved, $0.020 | **3/3** solved, $0.189 |
| The first session resumed, everything still in its context | 3/3 solved, $0.027 | 3/3 solved, $0.274 |

Without history, the agents asked what was meant or did only part of the work. With SIECode,
every session started by looking up the earlier conversation, and the new session cost less
than resuming the old one.

**Answering questions about the code.** Eight questions such as "what calls X, and which tests
cover it?", each checked against the source.

| | Correct | Tool calls | Cost |
| --- | --- | --- | --- |
| Haiku | 100% → 100% | 53 → **27** | $0.027 → **$0.013** |
| Sonnet | 81% → **100%** | 28 → **15** | $0.273 → **$0.141** |

**Making code changes.** Six real tasks: a rename, a signature change through every caller, a
new feature, a parameter carried through to a server, and two bugs described only by their
symptoms. With the map, Haiku solved 6/6 instead of 5/6 and read 42% less tool output. Sonnet
solved 6/6 either way at the same cost. When a task already names the code to change, plain
text search is about as good, and the benefit is mainly fewer mistakes.

**Codex.** The same three benchmarks with GPT-6-Luna and GPT-6.1-Sol in Codex, which SIECode
starts with the map and its instruction attached. Without the instruction Codex never used the map.

| | GPT-6-Luna | GPT-6.1-Sol |
| --- | --- | --- |
| Questions correct | 62% → **96%** | 86% → **96%** |
| Code changes solved | 5/6 → 5/6 | 5/6 → **6/6** |
| Continuing in a new session | 0/3 → **2/3** (resuming: 1/3) | 0/3 → **3/3** (resuming: 3/3) |

Codex uses the map alongside its own shell searches rather than instead of them, so with the map
it made more tool calls, not fewer: the gain is in correct answers and finished work. SIECode
reads Codex's sessions too, so a fresh session found what an earlier one was told.

**A local model.** The same tasks with Qwen3.6-35B-A3B (4-bit) on one RTX 3080 Ti, through
Claude Code and through SIECode's own agent. Same model, same machine, so the difference is the
harness. Each coding figure for SIECode's agent is one run of the six tasks.

| | Questions correct, tool calls | Code changes solved | Continuing in a new session |
| --- | --- | --- | --- |
| Claude Code | 63%, 87 calls | 3/6 | 0/3 |
| Claude Code with SIECode | **89%**, 42 calls | 3/6 | **2/3** |
| Claude Code, first session resumed | | | 2/3 |
| SIECode's own agent | **96%**, 33 calls | **5/6, 5/6, 4/6** | **2/3** |

The map and history help a local model as much as they help Claude. The model itself was less of
a limit than it first seemed: the first runs exposed faults in SIECode's agent, and fixing them
took it from 3/6 to 5/6. Small models miscount indentation and repeat failing calls, so the agent
now applies an edit that is off only in indentation and stops a call that keeps failing. They
also search text before they ask the map, so a search for a code name now includes the map's list
of everything that uses it; that took the questions from 86% with 55 calls to 96% with 33.

### Bigger local models on the same GPU

A local model keeps its whole context in memory, next to its weights, and that memory is reserved
for the largest context the server allows. Without SIECode the agent read files to learn the
code, and the largest task filled 105,000 tokens. With SIECode no task in any run went past
37,000 tokens: the map's answers replace most of the reading.

So the context can be set to 48,000 tokens instead of the 178,000 used in these runs. Measured
with the same model (Qwen3.6-35B-A3B, 4-bit) on the 12 GB RTX 3080 Ti, llama-server then reserved
0.9 GB less for the context and 0.3 GB less for its work buffers. It used the 1.2 GB for three
more layers of the model's weights on the GPU, and answered 7% faster (35 instead of 33 tokens
per second) and read the prompt 10 to 19% faster.

This model uses an efficient attention design that keeps its context small, so the gain is
modest here. A dense model with ordinary attention, such as a 32B model with 64 layers and 8
key-value heads, needs about 136 KB per token with an 8-bit cache: 13.6 GiB for 105,000 tokens
and 4.9 GiB for 37,000 (calculated, not measured). The difference, about 9 GB, holds the weights
of a model one size larger, or lets the whole model fit on the GPU instead of spilling to slower
system memory.

**Map accuracy.** Compared with the Rust compiler's own call graph of SIECode, the map found
97.5% of 1,671 calls as certain connections; 5 of its connections were wrong.

**History speed.** The first read of a 48 MB session file took 0.7 s; each question after that
took 0.2 s.

## Platforms

| Part | Windows | Linux, macOS |
| --- | --- | --- |
| Map, history and MCP server | Tested | Linux: works on the command line and passes the tests. macOS: not built yet. |
| Local agent (`siecode ask`) | Tested | Linux: works, with a llama-server that SIECode starts or one that already runs. |
| Desktop app and terminals | Tested | Linux: the window works on X11, with bash in the terminals. Dialogs for files need `xdg-desktop-portal`, and saved API keys a keyring such as GNOME Keyring, KWallet or KeePassXC. macOS: planned. |

## Getting started

**Download (Windows, 64-bit):** get `siecode-VERSION-windows-x64.zip` from the
[Releases page](https://github.com/wirta/SIEcode/releases), unzip it anywhere and run
`siecode.exe`. It is a single program with nothing to install. The zip also holds the license
and the licenses of the font and the libraries built into it.

**Install (Linux, 64-bit, X11 or XWayland):** run this in a terminal. The same command updates SIECode
later.

```sh
curl -fsSL https://raw.githubusercontent.com/wirta/SIEcode/main/assets/linux/install.sh | sh
```

It gets the newest release, checks that the download is whole, and puts SIECode in your menu and in
`~/.local/bin`, for your user only. With `| sh -s -- --remove` at the end instead of `| sh` it takes
SIECode away again and leaves your settings. SIECode needs glibc 2.35 or newer, as in Ubuntu 22.04.

You can also get `siecode-VERSION-linux-x64.tar.gz` from the Releases page and unpack it. Run
`./install.sh` in it to install, or `./siecode gui` to use SIECode from that folder without installing.

Git is used to show changes. Install and sign in to Codex or Claude Code with their own
command-line tools; **SETTINGS → CLAUDE CODE** and **SETTINGS → CODEX** show whether each is
installed and signed in, and open their official installer or sign-in when it is not. A sign-in can
expire while the agent still reports itself signed in; when an agent then fails to authenticate,
choose **Sign in again** there. SIECode finds them on PATH, on Linux on the one your terminals have; you can instead set an
absolute path in `SIECODE_CODEX` or `SIECODE_CLAUDE`. In the commands below, `siecode` means the
downloaded `siecode.exe` on Windows and the installed `siecode` on Linux, or the one in
`target/release` when you build it yourself.

**Build it yourself:** you need the Rust toolchain and a C compiler for the bundled SQLite (see
[development notes](docs/development.md)).

```powershell
cargo build --release --locked
```

### Use the map and history in your own Claude Code sessions

In your project folder:

```powershell
claude mcp add siecode -- C:\path\to\siecode.exe mcp
```

On Linux the path is the one that `command -v siecode` tells, here and in the hook below.

For the warnings, the look at each commit and the brief after compaction too, add the hook to the
project's `.claude/settings.json`, with forward slashes in the path:

```json
{"hooks": {
  "PostToolUse": [{"matcher": "Edit|MultiEdit|Write|Bash|PowerShell",
    "hooks": [{"type": "command", "command": "\"C:/path/to/siecode.exe\" hook"}]}],
  "PostToolUseFailure": [{"matcher": "Bash|PowerShell",
    "hooks": [{"type": "command", "command": "\"C:/path/to/siecode.exe\" hook"}]}],
  "SessionStart": [{"matcher": "compact",
    "hooks": [{"type": "command", "command": "\"C:/path/to/siecode.exe\" hook"}]}]}}
```

Or ask from the command line:

```powershell
siecode map --project C:\Projects\MyApp -- "explain Store.Save"
siecode map --project C:\Projects\MyApp -- "history"
```

## The desktop app

`siecode gui`, or starting `siecode` with no arguments, opens the window. Conversations are on the
left, the open one is in the middle, and what the agent changes and does is on the right.

1. Choose a project with **CHANGE** at the top.
2. Pick an agent or model at the bottom. With Claude Code or Codex a second button beside the agent
   shows the model it uses and lets you choose another. The list comes from the agent itself, and the
   open conversation switches with your next message.
3. Send with Enter or the arrow. Shift+Enter starts a new line.

F11 toggles full screen. Closing SIECode while an agent works or something runs asks first.

### Conversations

- **While an agent works** you can send new instructions. A task that was stopped can be continued.
- **Several conversations can work at once.** Start a new one with **+**, or open another from the
  list: the one you left keeps running, marked `*` in the list, or `?` when it waits for your
  permission, and a notice tells you when it finishes.
- **Commands in the background,** such as long test runs, finish, because Codex and Claude Code keep
  running between your messages. For Claude Code the status line counts them, and when one ends
  Claude Code continues by itself and its answer appears in the conversation.
- **The context.** The status line shows how much of the model's context is in use. **COMPACT** beside
  it, or the message `/compact`, shrinks a long conversation between turns: Claude Code and Codex
  summarise it themselves, and the local agent keeps its pinned constraints, recent actions and
  changed files. For a new task, a new conversation is usually better; the map still finds what the
  earlier ones did.
- **The archive.** The box at the end of a conversation's row moves it to **ARCHIVE** below the list,
  and brings it back the same way.

Claude Code's own multiple-choice questions are not shown yet: Claude hears that, asks in its answer
instead and you reply in your next message. Claude Code never credits itself in commits or pull
requests that it writes in SIECode.

### Answers, images and links

- Every tool call appears in the conversation, and opening it shows what it sent and got back. A
  command's output goes into its step, live while it runs for Codex and the local agent. You can
  select and copy any text.
- Answers support Markdown, with tables whose columns are aligned. Wide tables scroll sideways.
- Attach images with **IMAGE**, or paste one with Ctrl+V: a copied picture, or image files copied in
  the file manager. They go to any of the agents and appear in your message. Click one to see it over the
  whole window.
- Web addresses, file links and paths in an answer can be clicked, also those that start at the
  project, such as `src/main.rs:42`. A web page opens in your browser, a document or folder with its
  own program, and any other file is shown in its folder rather than run. Point at a link to see where
  it leads. Images an answer links to on this computer appear under its line.

### What the agent is doing

**ACTIVITY** on the right has two parts:

- **Now:** what the agent is doing and for how long, a permission request waiting for your answer,
  calls that have not returned with their latest output line, and commands in the background.
- **This conversation:** context in use, turns, calls, file reads, map questions against the agent's
  own searches, and the latest result of each test command.

Errors, retries and refused edits are told in the conversation as one-line notes. The mascot at its
end acts out what the agent does: it munches files it reads, digs when it searches, fidgets through
test runs and ponders while it thinks. It dozes while only background commands run, and shows for how
long and what the agent did last.

### Terminals

**TERMINAL** at the bottom of the right panel is a real terminal in the project folder, with
PowerShell on Windows and bash on Linux. Programs that use colours, single keys or the whole screen work in it, Claude Code and Codex
among them.

- **In the panel** you type a quick command in the field below the output. Tab completes, and the
  arrow keys bring back earlier commands. While a program runs, what you type goes to it.
- **The four corners** in the heading show the same terminal over the whole window, where you type in
  it directly. The number beside them is 1 while a command runs.
- **Copy and paste.** Drag to select, then Ctrl+C or a right click copies. Ctrl+V, or a right click
  with nothing selected, pastes.
- **Stopping.** Ctrl+C with nothing selected interrupts the running command. The stop button ends the
  shell with everything it started and opens a new one in the same folder.
- **More terminals.** **SETTINGS → TERMINALS** adds, renames and orders them. They belong to the
  project and stay when you switch conversations.

**The agents can use the terminals too.** They read what the terminals show, so you can ask about an
error you see there, and are told what runs in each and for how long. They can also run commands in
them, answer a program and open new terminals, for example to start a development server. You are
asked first, and see everything they do.

**MODEL SERVER** above the terminals appears when SIECode starts the model server, and shows what the
server writes. If the server ends by itself, its section stays so that you can see why.

### Permissions

When an agent asks for permission, you can allow the request once, **always** in this project (for
example every `cargo test …` command, or all file edits), or **allow all in conversation**. A request
waits until you answer it.

Saved rules apply to the local agent, Codex and Claude Code alike. **SETTINGS → PERMISSIONS** lists
them, and you can remove them there. Some things have rules of their own:

- A command that chains, pipes or redirects is never covered by a saved rule.
- SIECode's own map never asks, because it only reads.
- In your terminals the same rules apply to an agent's commands. Text that it types to a running
  program is asked about every time. It may stop what an agent started there, and remove an idle
  terminal that an agent opened. For your own program or terminal it asks.

### Changes

Every edit an agent makes is backed up and waits in **CHANGES** for you to approve or revert it. Click
a file to see its difference over the whole window.

For long sessions, **SETTINGS → PERMISSIONS → Auto approve changes** approves them as each turn ends.
That includes an edited file that changed again afterwards, for example when the agent ran a formatter,
because approving keeps the file as it is. Only a proposal whose file changed since it was made still
waits, as applying it would undo that change. When SIECode cannot back an edit up, the agent is told
why instead of being told that you declined it, and the reason appears in the conversation.

### Usage limits

**SETTINGS → CLAUDE CODE** and **CODEX** show how much of the account's five-hour and weekly limits is
used and when each resets.

**Continue automatically when possible** is a separate setting for each agent, off by default. When
the provider confirms a five-hour cutoff and gives the reset time, SIECode shows the time and sends
one continuation in the same conversation after the reset. For Claude Code it waits a minute past the
reset, since a message sent right at that time can still meet the limit. Keep that conversation open:
a new instruction, leaving the conversation, closing the window or turning the setting off cancels it.
The usual permissions apply.

### When something goes wrong

Turn on **SETTINGS → DEBUG → Record agent traffic**, repeat the problem, and choose **Save session for
analysis**. A zip on the Desktop then holds the conversation, the events, the recorded traffic and the
agent's own session log. It contains your source code and command output. The same page shows the
SIECode version.

To improve SIECode itself, turn on **Debug learning** on that page, or set `SIECODE_DEBUG_LEARNING=1`
for `siecode ask`. Agents then report what in SIECode slowed them down in a turn and what would have
helped, and SIECode measures the turn itself: how many calls asked the map, repeated or failed calls,
and searching again after the map answered. Both go to `.siecode/debug/siecode-feedback.md` in the
project, and `edit-check.log` beside it records each check after an edit or a command. They hold the
SIECode version, the session, short `find` queries and project paths, so review them before you share
them. The [architecture](docs/architecture.md#debug-learning) tells how the figures are counted.

## Commands

```powershell
siecode gui [--project DIR]
siecode codex  [--project DIR] [--last | --resume ID] [-- PROMPT]
siecode claude [--project DIR] [--last | --resume ID] [-- PROMPT]
siecode local  [--project DIR]
siecode ask    [--project DIR] [--resume NAME] -- PROMPT
siecode map    [--project DIR] -- QUESTION
siecode mcp    [--project DIR]
siecode model
siecode history [--project DIR] [-- SEARCH]
siecode changes | pending [--project DIR]
siecode preview | approve | revert [--project DIR] -- FILE
siecode inspect-codex | inspect-claude [--project DIR] -- PROMPT
siecode propose-codex | propose-claude [--project DIR] --file FILE -- PROMPT
```

`--project` defaults to the current folder. Without a prompt, `codex` and `claude` open the
agent's normal interactive view. `--last` continues the agent's latest session in the project;
`--resume` takes a session name or id. `propose-codex` and `propose-claude` save the agent's
changes as proposals that take effect only when approved. `changes` shows Git status and diffs.
`siecode --help` lists every option.

## Local models

SIECode's own agent works with a model on your computer, or on a server that someone else runs.

### On this computer

Open **SETTINGS → LOCAL MODEL** and give the path to llama-server and a GGUF file or Hugging Face
model name. Everything else can stay empty: llama-server then chooses its context size, and SIECode
fits the prompt and reply to it. Images need a multimodal projector.

SIECode starts the server when needed, and it always ends with SIECode, even if SIECode does not exit
cleanly. If a server is already running on the chosen port, SIECode uses it and shows **EXTERNAL**, and
stopping affects only servers SIECode started.

- **Temperature**, **Top-p**, **Top-k** and **Min-p** decide how the model picks its words. A field left
  empty uses the value in the model file, or llama-server's own if the file has none.
- **More llama-server options** takes any other options as you would write them on llama-server's
  command line, such as `--threads 8 --cache-ram 8192`. The page lists the options SIECode uses by
  itself, and the same option in the field replaces SIECode's. Only the port has its own field, and the
  server always listens on this computer alone.

### On another server

SIECode can also use a server that someone else runs, on this computer or another one, such as Strata
with local network sharing on. Turn on **Connect to a model server** on the same page, enter its
address (for example `http://192.168.0.10:8792/v1`) and its API key if it has one, and choose **Test
connection**. SIECode reads the model's context size from the server and fits the prompt and reply to
it. It uses the model the server has loaded; if there are several, choose one beside **SETTINGS**. The
four fields for picking words are here too, and the server decides those left empty.

The key is kept in Windows Credential Manager or the Linux desktop's keyring, not in the settings file. The connection is unencrypted
HTTP, so SIECode accepts only addresses on your local network or a VPN such as Tailscale.

### On the command line

- `siecode ask` starts the model from the saved settings when nothing answers and stops it with the
  answer. It continues the project's default conversation; `--resume NAME` continues a named one, and a
  new name starts a new conversation. It cannot ask for permission, so it runs only the commands, and
  uses only the tools of other programs, that a rule saved for the project allows.
- `siecode model` starts the model and keeps it running until you stop it, so that several questions
  share one loaded model.
- `siecode local` instead runs Codex in its `--oss` mode with the local model configured in Codex.

These environment variables override the saved settings on the command line. Without saved settings
they are the defaults: `SIECODE_LLAMA_PORT`, `SIECODE_LLAMA_MODEL`, `SIECODE_LLAMA_SERVER`,
`SIECODE_LLAMA_GGUF` and `SIECODE_LLAMA_OPTIONS`. `SIECODE_LLAMA_URL` and `SIECODE_LLAMA_API_KEY` give
the address and key of another server.

### What it may do

The local agent edits files directly and backs up every edit. Review each difference from the changes
on the right and approve or revert the file, or use `pending`, `preview`, `approve` and `revert`. Each
command asks for permission unless a saved rule covers it; **PERMISSIONS** can block the local agent's
commands entirely. Commands are not sandboxed and their changes are not backed up.

## Project

SIECode is a native Rust port of an earlier Python prototype, which is not published. Its
ideas about evidence come from the Semantic Intelligence Engine (SIE): every claim carries its
source, certain and possible are kept apart, and nothing original is thrown away.

## License

Copyright (C) 2026 Pursi Media Oy. Developed by Riku Wirta.

SIECode is free software under the [GNU Affero General Public License, version 3 only](LICENSE)
(AGPL-3.0-only). You may use, study, change and share it. If you distribute it, or offer a
changed version to others over a network, you must make the complete source of that version
available under the same license. That keeps SIECode and every version built on it open.
