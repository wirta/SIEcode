# Architecture

This document says which module owns what, how the parts work together and why. The tables come
first. The rest explains the rules that the code alone does not show, in this order:
[the window](#the-window), [conversations and agents](#conversations-and-agents),
[the local agent](#the-local-agent), [tools of other programs](#tools-of-other-programs),
[terminals](#terminals), [the project map](#the-project-map),
[checks after a change](#checks-after-a-change), [memory](#memory) and
[debug learning](#debug-learning).

## Owners

Each function has one owner. Update these tables when a responsibility moves or a new one comes.

### The program and what its parts share

| Responsibility | Owner |
| --- | --- |
| Command-line parsing, the project path and finding programs | [src/main.rs](../src/main.rs) |
| What differs between the operating systems: programs and what they start, paths, permissions and SIECode's own folder. Each system has the same functions, chosen when SIECode is built | [src/platform.rs](../src/platform.rs), [windows](../src/platform/windows.rs), [unix](../src/platform/unix.rs) (Linux and macOS) |
| What several owners need to call Windows: text, the words of a command line, the user's clock, error codes, COM objects and a file mapped into memory | [win32](../src/platform/windows/win32.rs) |
| Replacing a file as a whole, so that no reader sees half of it | [src/safe_save.rs](../src/safe_save.rs) |
| SHA-256, the fingerprint of files, cited passages and function bodies | [src/sha256.rs](../src/sha256.rs) |
| Running a command, collecting output and time limits. `platform` starts it without a console window (`hidden`) and holds what it starts (`Job`) | [src/agent_process.rs](../src/agent_process.rs) |
| Talking to a program that writes one JSON message per line: starting it, its messages, their record and its end | [src/wire.rs](../src/wire.rs) |
| Reading the [logo](../assets/siecode-logo.svg) and the [mascot](../assets/siecode-mascot.svg) from their SVG files and turning them into pixels, for the window and for the icon | [src/artwork.rs](../src/artwork.rs) |
| The window icon and the Windows executable's multi-size icon, and compiling the shaders | [build.rs](../build.rs), with `src/artwork.rs` |
| The libraries SIECode may use, their licenses and known problems | [docs/libraries.md](libraries.md), [tests/third_party.py](../tests/third_party.py) |

### The window's modules

| Responsibility | Owner |
| --- | --- |
| Window state, background thread events, passing on permission requests and starting the model server | [src/desktop.rs](../src/desktop.rs) |
| The window: its messages, when a frame is drawn, and closing it | [src/desktop/window.rs](../src/desktop/window.rs) |
| The pictures of a frame and their colours, and drawing it again when the graphics card was lost | [src/desktop/painter.rs](../src/desktop/painter.rs) |
| Drawing on the graphics card | `platform::card`: [direct3d](../src/platform/windows/direct3d.rs) with [declared](../src/platform/windows/direct3d/declared.rs) (what SIECode uses of Direct3D) and its [shaders](../src/platform/windows/direct3d.hlsl), and on Linux [opengl](../src/platform/unix/opengl.rs) |
| The window's icon and handle | `platform::window` for [Windows](../src/platform/windows/window.rs) and [Linux](../src/platform/unix/window.rs) |
| Opening pages, files and folders outside SIECode, and what a path in a link means | `platform::opener` for [Windows](../src/platform/windows/opener.rs) and [Linux](../src/platform/unix/opener.rs) |
| The dialog for choosing files or a folder | `platform::file_dialog` for [Windows](../src/platform/windows/file_dialog.rs) and [Linux](../src/platform/unix/file_dialog.rs) |
| The PATH of a window started from the menu | `platform::complete_path`, on Linux in [path](../src/platform/unix/path.rs) |
| The services of a Linux desktop, over D-Bus | [dbus](../src/platform/unix/dbus.rs) |
| A terminal window for installing an agent, signing in to it or talking to it there | `platform::in_own_console`, on Linux in [console](../src/platform/unix/console.rs) |
| The frame around a conversation: project, conversations, permission requests and footer. The title bar with full screen | [shell](../src/desktop/shell.rs), [titlebar](../src/desktop/titlebar.rs) |
| The conversation: messages, tool steps and answers, with their links | [chat](../src/desktop/chat.rs), [link](../src/desktop/chat/link.rs) |
| The message field, its attachments and the buttons beside it | [composer](../src/desktop/composer.rs) |
| The right panel: changes, activity, the model server and the terminals | [inspector](../src/desktop/inspector.rs) |
| What the agent does now and what the conversation has done | [overview](../src/desktop/overview.rs) |
| A terminal | [terminal_view](../src/desktop/terminal_view.rs), [rows](../src/desktop/terminal_view/rows.rs) (which rows its lines take), [field](../src/desktop/terminal_view/field.rs), [glyphs](../src/desktop/terminal_view/glyphs.rs), [keys](../src/desktop/terminal_view/keys.rs) |
| Settings | [settings](../src/desktop/settings.rs) with its [project](../src/desktop/settings/project.rs) and [tool servers](../src/desktop/settings/servers.rs) pages |
| The memory map: the map and the learned facts drawn as a network for the user (the graph itself comes from `code_map::graph`) | [src/desktop/memory_map.rs](../src/desktop/memory_map.rs) |
| Saving a conversation for analysis | [debug](../src/desktop/debug.rs), [zip](../src/desktop/zip.rs) |
| The mascot and its animations | [mascot](../src/desktop/mascot.rs) |
| Shared colours, buttons, headings and scroll bars | [theme](../src/desktop/theme.rs) |

### Agents

| Responsibility | Owner |
| --- | --- |
| Starting Codex and Claude Code in a terminal, their session arguments, and finding, installing and signing in to their clients | [src/agent.rs](../src/agent.rs) |
| The Codex and Claude Code protocols in the window | [src/agent_bridge.rs](../src/agent_bridge.rs) |
| What the agents may do without asking: request kinds, the rules saved for a project, the user's answers, and how a tool's arguments are written for them | [src/permissions.rs](../src/permissions.rs) |
| Other programs whose tools the agents get: the user's list, the tools' names, and the text and pictures they return | [src/tool_servers.rs](../src/tool_servers.rs), [client](../src/tool_servers/client.rs) (the connection for the local agent and the settings) |
| Offering the map and the terminals to other agents as an MCP server | [src/mcp.rs](../src/mcp.rs) |
| What `siecode hook` answers Claude Code after an edit, a command and a compaction | [src/hook.rs](../src/hook.rs) |
| Claude Code's and Codex's five-hour and weekly usage limits | [src/usage_limits.rs](../src/usage_limits.rs) |

### The local agent's modules

| Responsibility | Owner |
| --- | --- |
| The local agent's tools and model loop | [src/local_agent.rs](../src/local_agent.rs) |
| The local agent's persistent working memory, archive and context compaction | [src/journal.rs](../src/journal.rs) |
| The model server connection, streaming and assembling tool calls, and running llama-server | [src/local_model.rs](../src/local_model.rs) |
| Model settings, importing the prototype's settings, and SIECode's own folder in the user's data (`app_folder`: `%LOCALAPPDATA%\SIECode` on Windows, `$XDG_DATA_HOME/siecode` or `~/.local/share/siecode` on Linux) | [src/model_settings.rs](../src/model_settings.rs) |
| The API keys of external model servers | `platform::credentials`: Windows Credential Manager on [Windows](../src/platform/windows/credentials.rs), the desktop's keyring on [Linux](../src/platform/unix/credentials.rs) |
| Listing source code, paged reading, structure and text search for the agent | [src/source_tools.rs](../src/source_tools.rs) |

### Files, the index and the map

| Responsibility | Owner |
| --- | --- |
| Confining paths to the project, keeping secrets out, telling text from other files, immediate edits with backups, approval and revert | [src/file_review.rs](../src/file_review.rs) |
| The project index: which files belong to the project, how much of each is kept, detecting changed files and text search | [src/project_search.rs](../src/project_search.rs), [scope](../src/project_search/scope.rs) (own files, scratch and labels), [ignore](../src/project_search/ignore.rs) (`.gitignore` patterns) |
| What the user calls parts of the project (tests, archive, ignored, project code), and what SIECode suggests | [src/labels.rs](../src/labels.rs) |
| The outline of a data file too large to index whole | [src/data_outline.rs](../src/data_outline.rs) |
| Parsing source code into definitions and references | [src/code_parser.rs](../src/code_parser.rs), [tokens](../src/code_parser/tokens.rs), [rust](../src/code_parser/rust.rs), [typed](../src/code_parser/typed.rs) (C#), [script](../src/code_parser/script.rs) (JS and TS), [python](../src/code_parser/python.rs), [php](../src/code_parser/php.rs) |
| The project map: definitions, their connections and answering questions | [src/code_map.rs](../src/code_map.rs) (storing, `explain`, `path`, `duplicates`), [find](../src/code_map/find.rs), [impact](../src/code_map/impact.rs), [overview](../src/code_map/overview.rs) and its folder [tree](../src/code_map/tree.rs), [resolve](../src/code_map/resolve.rs) (what a written name means), [types](../src/code_map/types.rs) (what a value is) |
| What an edit or a command leaves behind: other places that still name a definition it removed or a function whose parameters it changed | [src/edit_check.rs](../src/edit_check.rs), [definitions](../src/edit_check/definitions.rs) (what a file defines), [places](../src/edit_check/places.rs) (how a line names it), [command](../src/edit_check/command.rs) (which commands can have changed code, and which commit it) |
| What a commit makes harder to maintain: long functions that grew, functions that do the same as another, and code it spreads to several places | [src/edit_check/commit.rs](../src/edit_check/commit.rs), [repeats](../src/edit_check/repeats.rs) (code that stands in several places) |
| Git review on the command line | [src/review.rs](../src/review.rs) |

### Memory and learning

| Responsibility | Owner |
| --- | --- |
| The conversation list, the database connection, reading the old SIEForge archive and the debug learning feedback file | [src/memory.rs](../src/memory.rs) |
| Agents' earlier conversations: searching and exactly reading Claude Code's and Codex's session files and the local agent's archive | [src/agent_history.rs](../src/agent_history.rs) |
| What agents have learned about the project: facts with evidence, source and freshness | [src/knowledge.rs](../src/knowledge.rs) |
| What an agent is told after a compaction: changed files, open warnings and the last failed command | [src/brief.rs](../src/brief.rs) |
| What an agent's turn did and wasted, as SIECode measures it for debug learning | [src/friction.rs](../src/friction.rs) |

### Terminals' modules

| Responsibility | Owner |
| --- | --- |
| The user's terminals: their names and order, the shell of each, its commands and their end, and what agents read of them. Also the terminal that shows the model server | [src/terminal.rs](../src/terminal.rs), [parser](../src/terminal/parser.rs) (escape sequences), [screen](../src/terminal/screen.rs) (what the program drew), [line](../src/terminal/line.rs) (a line's text and style), [log](../src/terminal/log.rs) (the text agents read), `hook` in `platform` for [PowerShell](../src/platform/windows/hook.ps1) and [bash](../src/platform/unix/hook.bash) (what the shell tells SIECode) |
| What agents do in the user's terminals: the `terminal` tool, what the user is asked, and carrying it out | [src/terminal/agents.rs](../src/terminal/agents.rs), [link](../src/terminal/link.rs) (from the agent's tool server to the window) |
| Running a program in a terminal of its own, and which shell the terminals have | `platform::pty` for [Windows](../src/platform/windows/pty.rs) and [Linux](../src/platform/unix/pty.rs), with [streams](../src/platform/streams.rs) for what both share |

## Rules between the parts

- **The user interface** shows the state of the project and the conversation. It passes the user's actions to the application's command path and uses the same path whichever agent is chosen.
- **Project handling** owns confining paths, file operations, and checking and reverting changes. Every view of the interface uses this same owner for actions that change the project.
- **Conversation and SIE memory** own search, saved messages, observations and context compaction. Keep a reference to the original material when the active context is compacted.
- **Agent integrations** adapt the events of Codex, Claude Code and the local model to the application's use cases. Keep each service's protocol in its own adapter. Merge only events that mean the same thing. Keep each agent's session IDs and the meaning of its permission requests.
- **The operating system** is called only in `src/platform`. A test fails for any other call.

Keep the dependencies between presentation, storage and agents one-directional. Make the error and interruption path of a feature visible to its caller.

## The window

The window draws the prototype's three-panel layout with egui. A frame goes through three parts:

1. **Window.** `desktop::window` runs the event loop on `winit`. It gives what the user does to egui, and draws a frame when egui or a background thread asks for one. Without a reason to draw it sleeps. A new size is drawn before the system shows it, and the window stays hidden until its first frame is ready. It also has the clipboard, and opens links.
2. **Interface.** `Workspace::update` lays out the frame with egui, which turns it into triangles with a colour and a picture. The text is one of the pictures.
3. **Painter.** `desktop::painter` keeps the pictures and has `platform::card` draw the triangles: with Direct3D 11 on Windows, whose two short shaders `build.rs` compiles with the compiler that Windows has, and with OpenGL ES 3.0 on Linux, whose driver compiles them when the window opens. The painter's tests are the same for both.

The card keeps one buffer for the corners and one for their order, writes them anew for each frame and only makes a larger one when they are full. **Do not make buffers for each frame.** Intel's driver keeps a little memory for each one that is made, also after it was given back. That is how windows up to 0.15.3, drawn by wgpu, could grow by hundreds of megabytes in a day of constant redrawing.

Windows takes the graphics card away when its driver is updated or got stuck. Then the painter starts on a new card, in the same way as for the first frame: the text comes from egui, and the other pictures are kept for this. Without a working card, or with `SIECODE_RENDERER=software`, Windows' own renderer draws on the processor.

**On Linux** the window is one of X11's, which Wayland desktops show through XWayland. `libEGL.so.1` is looked for only when a window opens, so the command line needs no graphics. Without a graphics card, or with `LIBGL_ALWAYS_SOFTWARE=1`, Mesa draws on the processor. The painter's tests draw in memory and need no screen.

**The desktop's services** come over D-Bus, which `platform::dbus` speaks itself. The portal shows the dialog for files, over SIECode's window. The window goes on meanwhile, so what was chosen comes back through `Workspace::poll_dialog`, also on Windows, where the dialog keeps the window waiting. The Secret Service keeps the API keys. A key is remembered once it was read, because the server is asked every few seconds and a locked keyring would ask for its password each time. The keyring's questions are waited for, so the window stands still while one is open after **Save settings**. `tests/keyring_smoke.py` plays the keyring.

**The smallest window** is 640 by 500 points, because a window manager snaps a window to half of the screen only if it can be that small, and a desktop panel takes a part of the screen. Below 750 points there is room for one side panel, and `Workspace::fit_panels` picks it. What the user chose for a wide window stays.

**A window started from the menu** has a shorter PATH than a terminal, because the menu does not read the shell's start-up files. `platform::complete_path` asks the user's shell for its PATH before the window opens, for at most three seconds, and adds `~/.local/bin`, where the agents' installers put them.

A terminal window runs a script that removes itself, since each terminal program reads a command line its own way.

macOS needs a `card`, a `window`, a `file_dialog` and `credentials` of its own, and another way to list processes than `/proc`.

### Opening, minimizing and closing

`siecode.exe` stays a console program, so that its commands print in a terminal. When the window opens with a console of its own, as from Explorer, `platform::leave_own_console` lets go of it and of its input and output handles, which would otherwise keep other programs from starting. The programs that SIECode starts get no console window (`platform::hidden`).

A minimized window has no size (`keep_frame_while_minimized` in `platform::window`, only on Windows), so it keeps its last frame. winit gives a window without the system's frame a small strip instead, and what was drawn into that was shown stretched when the window opened again.

Closing the window while an agent works, a command runs in a terminal or the model server is starting asks first (`Workspace::jobs`).

### The logo, the mascot and the font

The logo and mascot are in `assets` as copies of the prototype's SVG files. The mascot is pixel art, so `mascot` reads its SVG once into an 11 by 11 grid and paints the cells itself. The start screen and the busy line at the end of the conversation use the same drawing, and the busy line moves it. Its act follows the kind of the newest unfinished call, which `overview` classifies, and it dozes while only background commands run.

The [VT323 font](../assets/VT323-Regular.ttf) is included under the [OFL license](../assets/VT323-OFL.txt).

### The side panels

- Conversations are on the left, with the archived ones below them.
- The right panel has the sections CHANGES and ACTIVITY, then [MODEL SERVER](#the-model-servers-terminal) when SIECode has started one, and last the project's [terminals](#terminals). The open ones share its height, and the terminals keep their end in view with `theme::stick_to_end`.
- All sections share `theme::collapsible_heading`, which only reports a click. The panel opens or closes the section after drawing the whole frame: egui runs one pass per frame here, and a section changed halfway would show the frame half moved.
- Both panels end at `theme::sections_bottom`, so a closed last section's rule lines up with the message field's lower border.
- ACTIVITY shows only the overview's NOW and THIS CONVERSATION. `Workspace::record` keeps the rest for the debug export, and a warning or error is also said in the conversation as a note.

### Images

`local_model::read_images` checks attached images for every agent: the local model and Claude Code get them encoded, Codex gets their paths. The composer takes them from the file dialog or the clipboard. egui passes on a paste only when the clipboard holds text, so the window notes Ctrl+V and Shift+Insert (`window::pastes`), and the composer reads a copied image or copied image files with arboard. A pasted picture is kept under its hash in `SIECode\pasted` in the local app data (`local_model::keep_image`, `model_settings::app_folder`), so the chat can show it again.

`chat::markdown` draws an answer. A markdown image on this computer is drawn under its line, with its thumbnail kept in egui's memory. The diff, an opened image and a large terminal share `theme::full_view`.

### Links in an answer

`chat::link` takes markdown links, web and file URLs, and absolute paths. A markdown link may also start at the project, such as `src/main.rs:42`. Agents write paths in many ways: `/C:/x`, `file:///C:/x`, with percent escapes, in angle brackets, or with a line after the name. `local_path` makes one path of the system's form of them all (`platform::link_path`), and leaves out the line.

A click opens a web page in the browser, and a folder or a document with the system's program for it. **Any other file is only shown**, selected in Explorer or by its folder on Linux, so a program that an answer names is never run. A file that is not there does nothing when clicked, and pointing at the link says that it was not found. Nothing looks at a path on another computer before the user clicks, since looking alone tells that computer who the user is.

## Conversations and agents

### Starting an agent

`agent::Agent::prepare` sets up every launch of Claude Code and Codex:

- **The map** as an MCP server. Its instructions are already in the agent's prompt, and `SIECODE_PROMPT_ATTACHED` keeps the server from sending them again. Codex does not pass an MCP server's instructions to its model, so it gets them as `developer_instructions`; without them it searched with `rg` and never asked the map.
- **The terminals** and the [tools of other programs](#tools-of-other-programs).
- **For Claude Code** `agent::claude_settings`, because SIECode starts it without the user's settings files. They keep its credit out of commits and pull requests, and run `siecode hook` after each edit and command and after a compaction (see [checks after a change](#checks-after-a-change)).
- **For Codex** every setting as a JSON value after `-c`, so that a folder with an apostrophe in its name works too.

### Models and effort

`agent_bridge::models` asks a short-lived Claude Code or Codex for the models it offers, from Claude Code's `initialize` answer and Codex's `model/list`. The window asks once per start of SIECode and keeps the choice in `ModelSettings`. A turn carries the chosen model and the reasoning effort, chosen from the levels that the model lists (`Model::efforts`). Both agents keep them for later turns.

| | Claude Code | Codex |
| --- | --- | --- |
| Model | `set_model` before the message | `model` on `turn/start` |
| Effort | `apply_flag_settings` with `effortLevel` | `effort` on `turn/start` |
| Default effort | Read from `get_settings` when its models are listed | Kept for the thread, so the default is sent by name when Codex gives it |

### Several conversations

Each conversation is a `desktop::Conversation`: its messages, agent process, running work, permission request and overview. The open one is `Workspace::chat`. One left while it still has a turn, a pending request or background commands goes to `Workspace::parked`. `poll` handles each parked one by swapping it in as the open one, so its events, requests and endings go through the same code.

- Claude Code and Codex name a new conversation only when its first turn ends, so it is listed under a temporary `new:` name until then.
- A turn that fails after the agent named its session, such as one stopped by a usage limit, is still recorded in `agent_turns` with what the agent said and the error. `Event::Session` names the conversation, so it survives a restart and the next message continues the same session.
- Archived conversations are kept by `memory::set_archived` in `archived_sessions`, and `memory::desktop_threads` marks them.
- While a conversation's messages are read (`Workspace::loading`), the middle shows nothing rather than the empty conversation's start screen.
- Command output belongs to its conversation (`Conversation::output`). It goes into the step of the call that `Event::Output` names, or the newest step when it names none.
- Compaction on request goes through the same turn: `agent_bridge::COMPACT` is Claude Code's `/compact`, Codex's `thread/compact/start`, and `local_agent::compact` for the local agent's journal.

### Permission requests

Every request of the local agent, Codex and Claude Code names its kind (`permissions::Kind`): a command, file edits, a tool, a path outside the project, or something no rule may cover, such as a script. `desktop::ask` decides it the same way for all three:

1. It is allowed for the conversation, or
2. a rule saved for the project covers it, or
3. the user is asked, and their answer can save the rule.

A command rule is its program and subcommand. Commands that chain, pipe or redirect, and shells, are never generalised. Rules are stored in the project database's `permission_rules` table.

Auto approve asks `file_review::approve_agent_changes` when a turn ends, so the review owner decides which changes it may take.

SIECode does not show Claude Code's own questions (`AskUserQuestion`) yet, so the bridge refuses them with `agent_bridge::UNASKED`. That tells Claude that the user has not seen the question and that it should ask in its answer. The refusal for a declined request would tell it that the user said no.

### Usage limits

SETTINGS › CLAUDE CODE and CODEX show account usage and reset times.

- `usage_limits::record_claude` stores the latest unified windows in `claude-limits.json`. The Codex bridge forwards `account/rateLimits/updated` events to `usage_limits::record_codex`, and SIECode windows share `codex-limits.json`. Both are in local app data. The latter contains only the usage percentages, reset times and report time.
- While Codex settings are open, a background worker compares the saved report with session reports across projects by report time. It checks all session dates because a resumed conversation stays in its original folder.
- A window whose reset time has passed is shown as reset. The display cache cannot authorize automatic continuation.

**Continuing after a reset.** Each agent has its own setting for it, off by default. `agent_bridge` passes the interrupted turn's limit evidence to `usage_limits`:

- Claude needs a rejected five-hour window. Codex needs a usage-limit failure and a full five-hour window reported during the turn or recently in that thread's own session file. A known exhausted weekly window prevents scheduling.
- The desktop keeps one pending reset in the open conversation and sends one ordinary continuation after it, in the same session and with the normal permission checks. An automatic attempt cannot schedule another.
- For Claude, `agent_bridge::Running::reset_after_failure` adds a minute to the reported reset (`CLAUDE_RESET_MARGIN`): a continuation sent at that time could arrive a few seconds before the limit reset and fail.
- Manual input, leaving the conversation, closing the window or disabling the setting clears the wait.

## The local agent

### Its loop

The model loop (`local_agent::work`) guards against what small models do wrong:

- **Repeated calls** (`Repeats`). When exactly the same call fails a third time, the model is told not to repeat it, and on the fifth time the task stops with an error. Repeating the same read gets a reminder, but the count resets when a file changes, because reading again is then right. Local models used to repeat a failing edit or search for up to an hour.
- **Edits off by their indentation.** If an edit's old text matches nothing but matches one place line by line apart from indentation and trailing spaces, `file_review::edit` makes the edit there, shifts the new text's indentation the same way, and says so in the result. Otherwise the error says where the text is: the lines of the matches, or the closest lines, numbered.
- **Calls written as text.** A local model sometimes writes a tool call in markup the server does not read, such as `<parameter=operation>`, and a reply without calls would end the task. `local_agent::written_call` recognizes such a reply, and the loop sends it back with a note asking for a real call, up to `MAX_BROKEN_CALLS` times in one task.
- **Searching before asking the map.** The agent's text search adds the map's answer when the query is a code name: `code_map::direct_users` lists the definitions that use it directly and counts the tests. Most calls are written without the module path, so the text alone finds only some of them. Small models listed 3 of 17 callers before this.

The working memory (`journal`) owns only the active window, writing the archive and compaction. The tools `history_search` and `history_get` read [the agents' history](#earlier-conversations).

### The model server

`local_model` owns how llama-server is started. It runs in [a terminal of its own](#the-model-servers-terminal), inside a Windows job object, so it ends with SIECode.

- `siecode model` and `siecode ask` start it with the saved settings through the same function as the desktop app (`start_server`), and `ModelSettings::can_start` tells everyone whether the model can be started.
- `server_command` puts the user's own options after SIECode's `SERVER_OPTIONS`, because llama-server uses the last of an option given twice, and the address and port after both. Options that differ between llama-server versions are chosen by what its `--help` lists.
- `Sampling` holds how the model picks its words. It goes with each request, to an external server too, and holds only what the user has chosen.
- `ModelSettings::fitted` derives every token limit the user has not chosen from the context size the server reports (`/props`), for this computer's llama-server too.

### A server that someone else runs

With `ModelSettings::external` the local agent uses a server that SIECode neither starts nor stops.

- `ModelSettings::endpoint` says where the model answers in both cases, and `server_address` is the one form an address is saved in.
- `local_model` alone adds the API key to requests, and only for an external server. `credentials` keeps a key under the address it was saved for, so changing the address never sends it elsewhere. The key is not part of the settings that the session export includes.
- The connection is plain HTTP, so `local_model::PrivateResolver` drops every address that is not on this computer, the local network or a VPN, after the name lookup.
- `local_model::check` tells a server that is unreachable from one that refuses the key or is still loading. SIECode starts its own server only when none answers.

## Tools of other programs

A program such as Blender has an MCP server that lets an agent work in it. The user lists these servers once, on SETTINGS › TOOL SERVERS: a name, the command that starts it and the projects that use it (`tool_servers::ToolServer`, kept in `ModelSettings::tool_servers`). `tool_servers::chosen` gives those of a project to every agent.

| Agent | How it gets them |
| --- | --- |
| Claude Code | `Agent::prepare` adds them to `--mcp-config`, and the tools that are switched off to `--disallowedTools` |
| Codex | `Agent::prepare` sets `mcp_servers.NAME` with `-c`, and `disabled_tools`. Servers in Codex's own settings work too. |
| Local agent | `tool_servers::client` starts them itself and offers their tools to the model beside its own |

SIECode does not stand between a server and Claude Code or Codex: each starts its own. The local agent's stay open in the conversation (`Conversation::servers`). The servers of an agent that runs already are compared with the list before each message, and the agent is started again in the same session when they differ (`Running::is`). A server may take two minutes to start (`tool_servers::START`), since it may first have to be downloaded, and a tool may work for an hour (`CALL`).

**A tool has one name for all agents**, `mcp__Server__tool` (`tool_servers::tool_name`), so a rule that the user saved for it counts whichever agent uses it. `tool_servers::shown` is how the user reads it: `Blender · execute_code`.

**The user is asked before a tool is used.** Claude Code asks as for its own tools. Codex asks with an `mcpServer/elicitation/request` that names the tool and its arguments (`Codex::asked_by_server`), and the local agent in `use_server`. `permissions::arguments` writes what the tool is given: a line for each argument, code with its own lines, and letters that do not show written out, because the user allows what they see. The buttons of the request stay whole in the smallest window, and long details scroll.

What a tool returned goes through `tool_servers::said` (its text) and `tool_servers::pictures`. Pictures are kept in `SIECode\tool-pictures` in the local app data, for two days, and stand under the call's step in the conversation. The local model gets them with the results of its calls, if it takes images.

Nothing fails without a word. The user is told when a server does not start, with the reason where it is known, and when a server or Codex asked for something that SIECode refuses. A server can also want a form filled in or a sign-in page opened (`elicitation/create`). SIECode shows neither. Claude Code and Codex pass such a wish on, and SIECode declines it and tells the user. The local agent's client offers no forms to begin with, so there the server itself says what it lacks.

`tool_servers::client` speaks the protocol itself, without a library: `initialize`, `tools/list` and `tools/call` on the server's input and output, and `notifications/cancelled` when the user stops the agent. `wire::Wire` carries the messages, as it does for Codex and Claude Code. A server that ended or broke the connection is started again with the user's next message, and what it wrote last tells why it failed.

The page's **Check** uses the same client. It starts the server, lists its tools and ends it again. The size it shows is what the tools take of the local model's context.

## Terminals

The right panel ends with the project's terminals: **TERMINAL**, and those added in SETTINGS › TERMINALS, where they also get other names and another order (`terminal::names`, kept in `.siecode/terminals/terminals.json`). A name is also the name of the log, so `terminal::checked_name` refuses two that are alike. They belong to the project, not to a conversation, and their sections open and close like the others; with every section closed they sit at the bottom. The count in a section's heading is 1 while a command runs, else 0, and stands where CHANGES and ACTIVITY have theirs; a name too long for the room left of the signs ends in an ellipsis (`theme::section_heading`). A section is for quick commands, typed in [the field](#the-field-in-the-panel) at its end. The four corners in its heading show the same terminal over the whole window, where it is like any other. The terminal is SIECode's own, without a terminal library. Its parts, from the program to the window:

1. **Pseudo console.** On Windows `pty::Pty` starts PowerShell in the project folder, attached to a pseudo console and inside a job object, so everything it started ends with it. Two threads carry the bytes. The shell starts when its section is first opened.
2. **Parser.** `terminal::parser` cuts the output into characters, control characters and escape sequences. What it does not know is skipped, never shown.
3. **Screen.** `terminal::screen` is the grid of cells the program draws on, with colours and text styles, scroll regions, the alternate screen and the modes a program sets. Lines that leave the top are kept as history, 5,000 of them, packed as text with runs of style (`terminal::line`). A new width breaks the lines again. Then Windows' console repaints the screen itself. See [the width](#the-width).
4. **View.** `desktop::terminal_view` draws the screen with the window's font and the theme's colours. Frames, blocks and braille are drawn as shapes (`glyphs`), so that they meet between lines. Characters that the window's font lacks come from the system's fonts (`platform::fonts`), which are mapped from the disk and not loaded. It also owns selecting, copying, pasting and scrolling.
5. **Keys.** `terminal_view::keys` turns keys, pastes and the mouse into what the program expects. With the focus every key goes to the program, Esc and Tab too. A click elsewhere gives the focus back. Ctrl+C copies when something is selected and otherwise reaches the program.
6. **Commands and their end.** The user's own prompt and profile are used. `hook.ps1` makes PowerShell write unseen marks (OSC 133 and 9;9) that tell which command starts, that it ended, its exit code and the folder. The panel shows them, and closing the window asks while a command runs. PowerShell remembers where its prompt stood and would draw over it after a new width, so the next key is preceded by F24, which the hook answers by drawing the prompt again.
7. **Agents.** `terminal::log` keeps what the terminal showed as plain text in `.siecode/terminals/<name>.log`, at most 512 KB. Agents read it, and with the user's permission they [work in the terminal](#agents-in-the-terminals).

Stop ends the shell and everything it started, and starts it again in the same folder. After `exit`, Enter starts it again. A terminal that nobody looks at takes in its output without making the window draw.

The parser, the screen, the log and the view call nothing of the operating system.

### On Linux

- **Terminal.** `pty` opens a pseudo-terminal, and the program gets a session of its own in it. The terminals always run bash, as they always run Windows' own PowerShell 5.1 on Windows.
- **Shell.** `hook.bash` reads the user's `~/.bashrc` first and then writes the same marks as `hook.ps1`. It puts its own functions first and last in `PROMPT_COMMAND`, so the prompt may change. The mark for a command's start (133;C) has no text, since bash's history leaves some commands out: `Screen::entered` takes what was typed. Bash draws its prompt again by itself after a new width, so `DRAW_PROMPT` is empty.
- **What a program started.** Every program that `platform::apart` starts has a session of its own, and `Job` ends all in it, with what they started outside. When SIECode itself is killed, a second SIECode does it (`siecode guard`, in `platform::process`): it hears of each session over a pipe, which the system closes when SIECode is gone. A program that makes itself a daemon is in neither, and goes on.
- **Saved rules.** Bash puts an earlier command in place of `!!`, so no rule covers a command with `!` (`platform::EXPANDS`).

### The model server's terminal

The user decided on 30 December 2026 that programs which keep running are seen in terminals only. SIECode has no other place for their output, and its own agent starts none unseen.

`Terminal::of_program` is a terminal that shows one program instead of a shell. `local_model::start_server` starts llama-server in one. It differs from the user's terminals in little:

- It takes no keys (`Terminal::only_shows`), so it has no cursor, no field and no stop button. Text can be selected and copied, and Escape closes it over the whole window. The buttons at the top start and stop the server.
- It belongs to the window, not to a project, and stays when another project is opened. Agents do not see it, it has no log, and its name, `terminal::SERVER`, cannot be given to another terminal.
- When the server ends, the terminal tells the exit code once (`Terminal::take_end`). The window reports it, and the section stays until the server is started again. A server that the user stopped leaves no section.

The local agent starts servers in the user's terminals like the other agents. Its `run` is for commands that end, and ends the command and everything it started at the timeout or when the user stops it. Windows starts programs from the Microsoft Store, such as its Python, outside the job object, so `agent_process::run_command` looks for those by their parents. `siecode ask` has no window, so it has no terminals to start one in.

### The width

PowerShell lays out its tables and errors for the console's width at the moment they are written. In a narrow panel `ls` even left out the names of the files, and no later width brings back what was never written. So the console has at least 120 columns (`terminal::COLUMNS`), however narrow the view is, and the view wraps the lines to its own width (`terminal_view::rows`). A new width of the panel only draws the same lines again.

A program that draws the screen itself needs the size at which it is seen. It gets the exact one while it uses the alternate screen, or has asked for application keys, marked pastes or the mouse (`Screen::is_drawn`). Focus messages are no sign of one, as Windows' console always asks for them.

Known: what PowerShell laid out for 120 columns stays that wide in a wider view. A character of double width at the end of a row is drawn small.

### Agents in the terminals

The user decided on 30 December 2026 that agents may run commands in the terminals, so that they can set up servers and other things that keep running where the user sees them. Claude Code, Codex and the local agent get one tool, `terminal`, with `run`, `read`, `type`, `stop` and `remove` (`terminal::agents`).

**The window owns the terminals and asks the user.** The tool server of Claude Code and Codex is another process (`siecode mcp`). It reaches the window over a connection on this computer only, with a secret that the window made for that agent (`terminal::link`, in the environment as `SIECODE_TERMINALS`). Without it, as in a client that the user started elsewhere, the tool only reads. The agents themselves are told not to ask about this tool, or the user would be asked twice.

| Operation | Asked of the user |
| --- | --- |
| `read` | Nothing. It reads the log, and the window tells where each terminal stands (`Terminal::standing`): idle with the last exit code, or what runs, for how long and who started it. That is the last line, since Codex often keeps only the end. |
| `run` | As for any other command: once, always by a rule, or everything in the conversation |
| `type` | Every time, since a rule cannot know what the text means to the program. Only "allow all in conversation" covers it. |
| `stop` | Nothing for a command that an agent started. For the user's own it is asked. |
| `remove` | Nothing for a terminal that an agent opened. For the user's own it is asked every time. |

`Request::admit` decides this for every agent, and does `read` and `remove` itself. For the others `Access::carry_out` does the work on the agent's thread:

- `run` takes one line, as the user's prompt is one. It types the line, and presses Enter only when the prompt shows exactly what was allowed. So a line that the user has begun is never run or lost: the agent is told to use another terminal.
- The answer is what the command wrote (`Screen::output`) and its exit code. After `wait` seconds the agent is told that the command still runs.
- A program that ended or changed while the user decided gets nothing, since the text would reach the shell.
- `stop` presses Ctrl+C. Called again for the same command it ends the shell with everything it started.
- A new name opens a new terminal, up to eight. The section opens by itself, so that nothing happens unseen.
- `remove` needs a name and an idle terminal (`Found::removable`). It refuses one where something runs or is typed, and the project's last one. Who opened a terminal is kept in `.siecode/terminals/opened-by-agents.json`, so an agent can also clean up after an earlier session. A terminal that is not listed there is the user's. A program left in the background of a shell (`&`) does not count as running, and ends with it.
- When the user stops the agent, what it started goes on, as it does for the user's own commands.

### The field in the panel

The user decided on 30 December 2026 that the panel is for quick commands, with the line typed at the bottom, and that the terminal over the whole window is a terminal like any other. So `terminal_view::show` takes a `Field` from the panel only.

**The field shows PowerShell's own input line. It is not a second text editor.** Every key goes to PowerShell, and SIECode only draws the line in another place. So Tab completion, earlier commands and the colours of a command are PowerShell's, there is one path for the keyboard, and a half-typed command is there in both views.

- `hook.ps1` writes the mark OSC 133;B where the typed text starts: at the end of the prompt, and again when PowerShell starts to read, as something may have added to the prompt.
- `Screen::typed` finds the line with the cursor from there, through all the rows it was wrapped to. It keeps its place when the size changes. **The prompt's own start comes from its first character, not from the mark before it:** after a new width Windows' console passes the mark on before it has moved the cursor there.
- `terminal_view::field` draws those rows one after another as one row, which moves sideways to keep the cursor in view. A click moves the cursor by sending arrow keys, and dragging selects. While nothing is typed it shows the folder.
- The output ends before the prompt, without the empty lines there. After `cls` it stays empty (`Screen::shown`).
- While a command runs, its program has the keyboard and its cursor is in the output. The field stays where it is, names the command and is not bright. The prompt and the command are then in the output, as in any terminal.
- A command of several lines shows the line with the cursor. The others can be seen over the whole window.
- A shell that does not write the mark looks as it does over the whole window, with an empty field below.

Known: when something adds to the *end* of the prompt after SIECode's hook, that addition stands in the field after Ctrl+L or a new width, until the next command. Python's and Conda's environments add to the start.

## The project map

The database holds only what each file says itself: definitions, imports and written references. Connections between files are worked out when a question is asked. So when a file changes, reading that file again is enough, and no stale connections remain. `project_search::sync` runs before every search and map question, so editors do not need to report their changes.

### Which files belong to the project

`project_search::walk` decides it, for the index and the local agent's text search. It leaves out what the project's `.gitignore` files and `.git/info/exclude` leave out of Git, with SIECode's own matcher. A file that becomes ignored leaves the index on the next question.

Every file of the project is listed, whatever its kind, except what Git ignores, tool folders and secrets (`file_review::allowed_component`). `project_search::held` decides how much of it is kept:

| File | Kept |
| --- | --- |
| Code the map reads, up to the size the file tools read (`file_review::MAX_FILE`, 3 MB), since a project's central file can be its largest | All of it |
| Other text up to 512 KB, recognised by its beginning and not by its extension (`file_review::is_text`) | All of it |
| Larger data and documents, up to 16 MB | An outline (`data_outline`): the shape of JSON with its names, the headings of a document, or how the file begins |
| What is not text, such as images and sounds | Its name |
| Text in a folder for temporary work that Git does not track | Its text for searches, without definitions |
| Anything larger, and text past the limits for one project | Its name, marked as not read |

The limits (`project_search::LIMITS`) are separate for each part of the project, so that data cannot push code out of the map:

| Part | Limit |
| --- | --- |
| The project's code | 256 MB, only as a guard against generated code |
| Its data and documents | 64 MB, and 12,000 files together with scratch |
| Scratch | 8 MB, from what the data leaves free |

`project_search::allot` gives each part room, the smallest files first, so a few large files are left out rather than many small ones. `project_search::Scope` tells the parts apart:

- A top-level folder where Git tracks nothing comes after the others but counts as new code. It is scratch only if its name also starts with a dot or says that it is temporary, such as `tmp` or `scratch`.
- The map leaves the definitions in scratch out, because a copy of a file there would pass for the project's own definition.
- A tracked file counts although a `.gitignore` names it, as a usual rule for a build's `Debug` folder also fits a folder with source.
- Git is asked with `git ls-files` only after its index has changed, and the answer is kept in the project's database. Without Git, or before it tracks anything, every folder is the project's own.

A scan stops after 50,000 files and folders, scratch last. A file that it did not reach stays in the index, and is read again if it changed, until it is gone from disk.

### The user's labels

The user's labels come before all of these rules. SETTINGS › PROJECT gives a folder or pattern, written as in `.gitignore`, one of four labels (`labels::Label`), kept in the project's memory database:

| Label | Effect |
| --- | --- |
| Tests | Its functions are tests: `impact` lists them under tests, and `duplicates` leaves them out |
| Archive | Searchable, but left out of `duplicates`, `impact` and the edit check |
| Ignored | Left out of the index |
| Project code | Ordinary code, whatever its name or another label says |

Where several cover a file, Project code comes first, then Ignored, Archive and Tests. The page also shows what SIECode takes for tests and archives by itself (`code_parser::test_pattern`, `labels::archive_pattern`), so that a wrong guess can be corrected, and what a name only suggests, such as `*Checks.cs`: in some projects those are tests, in others part of the program, so a suggestion counts only once the user adds it. A changed label has the files it covers read again before the next question.

### What was not read

Outlines rank after files held whole, because their lists of names match many words, and scratch comes last. What is not held whole is in `Index::skipped`, and agents are told: `code_map::coverage` names the project's own in their instructions, a `find` without results names it, and every answer names project code that was not read. `overview` names the data and scratch that were left out. An answer must not say that something does not exist when the map only has not read it. SETTINGS › MEMORY shows how full each part is and what was left out (`project_search::usage`).

`code_map::coverage` also tells the agents in `mcp::instructions` how many of the project's files explain, impact and path understand and which kinds they do not, so an agent does not ask the map about the structure of files it cannot read.

### Reading code

The parser is SIECode's own and uses no compiler or external library. The languages share character reading, expressions and name tracking. A new language needs a row in the `LANGUAGES` table and its own reader for definitions. When the parser's output changes, increase the constant `code_parser::VERSION` so that old indexes are read again.

A connection is certain when a name or a value's type leads to a definition. If a value's type is unknown, a rare name gives a possible connection. Common names such as `get` are then left out. C# overloads are treated as one, because argument types are not inferred.

**C#** says the type of most values somewhere, so `typed` writes down the steps that lead to it and `Map::evaluate` follows them: through properties, calls and their type arguments, `out` arguments, tuple parts, `foreach` over a project's own collection, extension methods and members of base types. `Call` is a step that calls something. A type argument given in the call stands for the method's own type parameter, and a library method asked for one type, as in `Read<Order>()`, is taken to give it. `tests/csharp_accuracy.py` compares the result with the C# compiler (see [performance](performance.md#accuracy-of-connections)).

**PHP** is read like C# where names are concerned: a namespace names the module, not the file, and a name the file does not define is looked up in the namespaces around it, so global functions connect across files. `php::code` first turns the text outside the PHP tags into spaces, so positions stay the same. WordPress connects code by name strings, which text search cannot follow. Each `add_action`, `add_filter` and `add_shortcode` with a literal hook name is a definition of kind `hook` in `php::hook`, named after the hook, that uses its callback, and `do_action` and `apply_filters` call it. The registrations of one hook are answered together, so `explain hook save_post` lists every handler and every place that runs it.

### Answers

The map's description for agents is in the constant `code_map::DESCRIPTION`, which the local agent and the MCP server share. The operations differ in what they work out:

**`find`** leads from words to code. It uses the index's text search (`project_search::best_files`) and names the definition around each hit. `code_map::Map::words` combines definitions and text locations. It leaves out words such as "the" and "with" (`project_search::common`), whose letters are in names everywhere, unless the query has no other. Of several words each is searched for without its ending, so "restoring" finds `restore`. It scores distinct query terms using their frequency among matching symbols, favors exact identifiers and adjacent words in names, adds to each place what its file is worth (`Query::file`: how well the whole text matches and which words the path names), discounts archives and long lines, and keeps strong documentation matches visible. The compact response limits repeated paths. Prefix the target with `--more` to broaden results. The global length limit and warnings about unindexed code still apply.

**`impact` and `explain`** take several targets at once. `Map::impact_targets` resolves up to eight targets against one synchronized index. Each has a separate four-step traversal. The report groups identical rows per distance and certainty and identifies the targets they concern. It lists the 20 nearest tests of a target and names the files that hold the others. C# construction includes explicit calls and target types visible at a declaration or return. String and `nameof` hits remain possible references. An unresolved identifier can yield text locations without implying test coverage. `Map::explain_targets` takes the same list (`code_map::batch`) and answers each target in turn, numbered, with a fact about several of them shown once. `path`, `overview` and `duplicates` take one target and say so for a list.

When the target gives the right name under a wrong type or module and only one definition has that name, the answer says so and shows that one. `impact` groups the users by file when they are more than 25 directly or 8 at a further step, and names the nearest tests first. These limits are for one target, so each of several asked together is told as much as when it is asked alone. A function in a test file that other tests call is a helper, and leads on to those tests. One that only a main function or top-level code calls is a test itself, since a project's own test program runs its tests so (`Map::serves_tests`).

**`overview`** of a part with more than 60 code files shows its folders in two levels instead of every file: how much code each holds, what the rest of the project uses from it most, and the folders it uses. `overview FOLDER` goes deeper the same way until it lists files.

**`duplicates`** groups functions whose bodies match. `code_parser` fingerprints non-test function bodies during the final parse pass. The index stores that fingerprint with the definition. The answer takes bodies with enough tokens to compare and can filter by name, path or documentation. It tolerates simple renames and misses structurally different solutions.

### The memory map

The user can see the same knowledge. SETTINGS › MEMORY › Open memory map asks `code_map::graph` for the map's files, which files use which (the same `file_uses` that `overview` shows), and every fact `knowledge::all` keeps, checked for freshness, with the files it cites. A project with more than 400 mapped files shows its largest.

`desktop::memory_map` draws it over the window as a network that settles by itself: files are cells coloured by folder and sized by length, facts are diamonds tied to the files they cite, and a fact whose lines changed is drawn as needing checking. The user can move, zoom and search it. Choosing a file or fact shows what it is, what it uses and is used by, and what was learned about it.

## Checks after a change

The agents are told three things without asking: what an edit left behind, what a commit made harder to maintain, and where the work stands after a compaction.

### What an edit leaves behind

A compiler finds code that still names a removed definition. It does not find a member named in a string for reflection, a shader parameter that code sets by name, a key in data or a mention in a document. `edit_check::after_edit` compares the definitions of the edited files before and after an edit, and `after_command` those of the files that a command changed.

**What counts as changed.** A name counts as removed only if its text also became less frequent in the file, because a parser can lose its place in a half-finished edit. Most edits change only a body, so the text after the edit is parsed only when the changed lines name a definition less often than before, change how often they name a function, or reach a function's header: a very large file can take a few hundred milliseconds to parse.

**Where it looks.** For each removed name, and each function whose parameter list changed, it reads the rest of the edited file and the 200 indexed files that best match the name. Each line that still names it is labeled code, a string, data, a comment or documentation. Other files are read only in a project SIECode already indexes.

**What does not count as a mention:**

- A string with whitespace in it, which is prose, such as a label, and not a binding.
- A name joined to more of a word by a hyphen in a string or data, as in a package's name or a command's option. A package manager's lock file is not read.
- A common word in a comment, a document or code in another language. Only a distinctive name counts there, one with an inner capital, a digit or an underscore (a word in capitals only is still a word): Python's `os.walk` is not a Rust `walk`.
- A Rust string that names a Rust function or macro. Rust has no reflection, so it is the name of a tool or a key, not a call. A string in another language may still call it, as a web page invokes a Tauri command.
- A common word in a string, which is more often text than a name. It counts when the code gives it to something that reaches a member by its name, as in `GetMethod("Walk")`, when the line names the type too, or when the file imports the module that holds the function.
- A name given to stored data, as in `[JsonPropertyName("price")]`, which stays when the member gets another name.
- What stands inside a function, and what another file of the same change, or another part of a C# partial class, now defines in the same type.
- An archive (`Labels::history`), which holds history that an edit must not change.

A line that writes the name after the definition's type or module names it plainly, as a benchmark's Rust test kept in a Python string writes `crate::project_search::walk`. There a common word counts as a distinctive one does, and so does a Rust string.

**When another file defines the same name,** or only the parameters changed, only strings are reported: code may mean the other definition, and the compiler checks calls. A removed name that a line writes after the type or module is reported too, since it cannot mean the other definition. A string counts only in a file that also names the definition's type or module (`definitions::owner`): checks that call `Draw` by name on the game do not count for another type's `Draw`. The notice then says that other files define the name too.

**What the notice shows.** At most four names and five places for each: strings and data first, as they fail only when the program runs, then code, comments and documents. A long line is shown around the name, where the line writes it after the type or module if it does. Where the definition and the place are both in Rust, C# or TypeScript (`edit_check::compiled`), the next build names the code, so the notice only counts it after the places it lists, and a name that only such code still names is left out. Otherwise a call by reflection could come among rows of code that the build reports anyway.

**Shader files,** which the parser does not read, give their top-level parameters, constant buffer members, structures, functions, macros, techniques and passes through `definitions::shader_names`, every name of a declaration such as `float a, b;` included. Effects often declare the same parameter, so another shader among the matches that declares the name counts as defining it.

### After a command

An edit tool says which file it changed and what the file held before. A command does not, and scripts, `sed` and `git apply` change code too. `edit_check::after_command` therefore updates the index and takes the code files whose time on disk lies within the command's run, with two seconds of slack. What they held before is the text that the index had. `project_search::keep_replaced` keeps each text that an update replaces for ten minutes in the table `source_replaced`, because a question about the map can update the index between the command and the check. A file that is gone has no time of its own, so it counts as gone when its folder last changed (`project_search::gone_since`). Otherwise a file moved long before would be put down to the command that runs when the index notices. It uses no agent's own report of changes, so it works alike for all three agents.

- `edit_check::command` first tells from the command whether it only reads, and then nothing is looked up.
- A command that moves between versions, such as `git checkout` or `git stash`, brings the index up to date without a notice, since it changes files on both sides of a name.
- The agent waits at most eight seconds. The index keeps what it read by then. More than 200 changed files count as a rewrite and are not checked.
- A command in the background is not checked, because its end is not reported with what it ran.

### How the agents get the notice

- **Claude Code** runs `siecode hook` as a `PostToolUse` hook after Edit, MultiEdit, Write, Bash and PowerShell, and as a `PostToolUseFailure` hook after the two shells, since a command that fails may have changed files first. It adds the hook's answer to the agent's context. After an edit the hook takes the project from `CLAUDE_PROJECT_DIR` and the text before the edit from the event's `originalFile`. Claude Code gives that text with `\n` line ends even where the file keeps `\r\n`, so the hook reads the file the same way; otherwise every line would differ. A panic in the hook stays silent.
- **Codex.** The bridge reads each file when it approves a change. When the change or a command completes, it sends the notice to the running turn with `turn/steer`. A notice is dropped if the turn has ended, so it never starts one.
- **The local agent** finds the notice as `left_behind` in the result of `edit`, `write` and `run`.

With debug learning on, every check adds a line to `.siecode/debug/edit-check.log`: who changed what, how long the check took, and whether it said something. A check that saw nothing can then be told from one that found nothing.

### The same places before an edit

`explain` and `impact` show them from `edit_check::named_outside_code`, under "Named where no compiler checks".

- Code in the definition's own language is the map's to link, so only code in another language counts here, such as a Python script that reads a C# setting. The files that define the name and archives are left out.
- When another file defines the name too, only strings and lines that write the name after the type or module are shown, from files that name the type or module. When a string is among them the answer says that it may still mean the other definition.
- Each answer shows the first eight in the notice's order, at most three from one file, and says how many more there are and in how many files, so a key repeated through one data file does not fill the list.
- `impact` lists them alphabetically, like its other sections, and leaves out a C# use by name that it already shows with its line.

### What a commit makes harder to maintain

When a command asks Git for a commit (`edit_check::command::commits`), `after_command` also runs `edit_check::commit`. It comes after the commit and not before, because it must not stop one, and an agent would hear a hook before the command at the same moment. It takes the commits from the history of the head (`git log -g`): the latest rows since the command began that are commits, and the row before them. So several commits by one command are looked at together, and an amended commit is compared with what it was. A merge, a pull or a rebase is not the agent's own code and ends the search.

`git diff -U0` between the two gives the lines that are new and those that are gone. A line that went in one place and came in another was only moved and counts as neither, so splitting a file says nothing. A file with changes that are not committed is left out, because its lines no longer fit the index. The rest comes from the map: `code_map::functions` gives the project's functions without tests and archives, and `code_map::copies` the groups that `duplicates` shows. Three things are told, at most three of each, in the notice's order:

- A function of at least 100 lines that has at least 20 more than before.
- A function of at least five lines, at least a third of them new, whose body does the same as another's.
- A piece of code that the commit spreads to several places (`repeats`). It must name something in quotes, such as a file, a key or a setting, and be a whole expression or whole statements: all brackets closed, not the end of a chain of calls and not some of a call's arguments. Without these two conditions most of what is found only looks alike. It counts in three places from 10 tokens if one function would save 30, and in two places from 50 tokens. Where it stood in three or more places before, it counts only if the commit at least doubles them; otherwise the commit only does as the project does.

The check shares the eight-second limit and the log of the edit check.

### What an agent is told after a compaction

A summary can lose where the work stands. `brief::tell` looks it up again at that moment:

- The files Git calls changed or new, the latest first and without temporary work (`project_search::Scope`), which can be thousands of files.
- The names that a notice of the last day told of and that other places still name. `edit_check::remember` keeps the names in the table `open_warnings`, and `still_left` searches for each again and forgets those that are settled.
- The session's last failed command that has not succeeded since. `brief::ended` keeps a failure in `failed_commands` until a command does all of the same work in the same session (`command::work`, such as `cargo test`). `friction::diagnosed` tells a failure from the output too, because the end of a pipe such as `cargo test | tail` hides the exit code.

With nothing to tell, nothing is said. Claude Code gets the brief from the `SessionStart` hook with the source `compact`, and Codex by `turn/steer` after its `contextCompaction` item. The local agent's journal keeps its own state through a compaction.

## Memory

### Learned knowledge

The parsed map knows only what code says about itself, and only in the languages it reads. What an agent establishes by work is kept by `knowledge` as a fact, in any file or outside the files: where data lives, how a feature flows, a convention, a pitfall, the state of a long task. This follows SIE's propositions with evidence and origins.

- **Learning.** The map's `learn` operation records a fact: its subject, its text, who taught it (the MCP client's name, `local agent` or `command line`) and when. The places it cites as `file:line`, `file:first-last` or a file name become its evidence, with a digest of their lines. `knowledge::learn` stores the claim, its full-text entry and its evidence in one transaction. A fact with no project file is kept but marked as one that cannot be checked.
- **Kinds.** `Measured:`, `Tested:` and `Inferred:` are labels that the author gives. Older claims retain an unspecified basis. A saved recheck command is text only.
- **Showing.** `find` shows strongly related facts after locations. `explain` and `impact` show the matching facts first, and before a change `impact` shows what the change may make stale. `notes` reads active findings by keyword or ID.
- **Checking.** Each fact is checked when it is shown. Lines that only moved get their new place. A fact whose lines changed or whose file is gone is shown with `CHECK`, so an agent verifies it instead of trusting it or losing it.
- **Comparing.** Saving a different claim on an existing subject brings up earlier claims. Neither an exact subject match nor unchanged source proves whether the claims agree.
- **Forgetting.** `forget` puts a wrong or outdated fact away. It is kept in the table but not shown.

Facts are primary data in `.siecode/local.sqlite`, outside the index tables that are dropped when the index is rebuilt. Writing a fact changes nothing in the project, so the map still needs no permission; the user decided this on 2026-12-12. Inference between facts and parsed code is not done yet.

Set `SIECODE_NOTE_HINTS=1` to try an optional reminder with the desktop agents or local model. On a new request, `knowledge::turn_hint` looks for an identifier or multiple terms including a subject match. Only note IDs go into the hint. Slash commands and sessions with `SIECODE_NO_MAP` skip it. The CLI question `reminder WORDS` previews matching without enabling prompt changes. The default stays off pending live evaluation.

### Earlier tasks

SIECode also learns without anyone writing anything down. `agent_history::worked_in` treats each request in the agents' sessions, with the work that followed it until the next request, as a task. It finds the tasks whose words, the agent's included, match a `find` question, and counts the project files their tool calls edited and read. A task that touched few files weighs more for each of them, an edit weighs three reads, and a file named after a word of the question ranks higher. Only files that are still in the index count. `find` lists these files last. A repeatedly visited file that also matches by name can promote one existing result on a multiword query. Edits that an agent makes with shell scripts count as reads.

### Earlier conversations

The map operations `history` and `message` belong to the `agent_history` module, and `code_map::query` routes them there before updating the code index. It reads the agents' own records into one text search in the project's memory database (`.siecode/local.sqlite`). The index is derived data: the original files remain the source, and are only read. The local agent's tools use the same index, so it also finds its earlier tasks and Claude Code's sessions.

| Source | How it is read |
| --- | --- |
| Claude Code | Its session files (JSON lines). The format is not a documented interface, so its interpretation is in one function (`claude_messages`), and a test describes the expected format. |
| Codex | It keeps every project's sessions by date (`~/.codex/sessions`, or `CODEX_HOME`) and names the working folder on each file's first line. `codex_sessions` opens each new file once to read that line; another project's file is marked and never opened again. `codex_messages` reads messages, tool calls and results, and leaves out the instructions and environment context that Codex records as user messages. |
| Local agent | Its `agent_archive` table. Only the text the user and the agent wrote enters the index, not tool calls and their results, so a new session reads the conversation rather than the work steps. |

- Every question first reads the complete lines added to the files. If a file has shrunk, it is read from the start.
- A search ranks its matches by their words and their age together, where age decides at most half.
- It leaves out the history's own earlier answers, which agents' session files also record. Sessions in which Codex reviews its own actions for approval (`agent_history::is_review`) are not read: each repeats the conversation as the user's words, and in one project they were two thirds of the history.

## Debug learning

Debug learning (`ModelSettings::debug_learning`, SETTINGS › DEBUG, or `SIECODE_DEBUG_LEARNING=1`) is for improving SIECode itself. `mcp::instructions` and the local agent's system prompt then add `mcp::DEBUG_LEARNING`, which asks the agent to report at the end of each turn, through the map's `feedback` operation, what in SIECode slowed it down or misled it in that turn and what would have helped, naming the call. `memory::record_feedback` appends each report with its time and the agent to `.siecode/debug/siecode-feedback.md`, which the session export includes. Agents get their instructions when they start, so the switch applies to agents started after it changes.

When a turn ends with debug learning on, the window and the local agent in `siecode ask` pass the tool calls to `friction::measure`. Every turn with tool calls is recorded, including turns with no apparent friction. Each record summarizes tool calls, map operations, text searches, file reads and final context size. A command that both searches and reads contributes once to each count. The collector compares the recorded text of repeated inputs when available. It cannot verify changes in images. For the first failed call it prefers a diagnostic line, excluding exit code 1 from an empty search. It also reports consecutive history reads and words shared between a `find` and later searches. These signals and the agents' own reports guide investigation. See the [measurement guide](performance.md) for controlled comparisons.

With debug learning on, `memory::record_measured` identifies the build and session. `friction::navigation` records a bounded `find` query, visible response length, ranked project paths and ranges, and the first twelve follow-up actions through the next find, first edit call or turn end. It counts text searches throughout that interval. File matches and overlapping ranges have separate ranks. If no overlap was observed, the report also checks up to twelve calls after the next find, stopping at an edit, another find or turn end. A delayed overlap is reported separately and only for a file absent from the newer results.

Numbered read results take precedence over requested ranges. Literal shell selections include PowerShell slices of a single file assigned within the same command. A selection over combined files gives file matches only. A matching range requested in a failed call is recorded as an attempt and excluded from both ranks. The collector never executes commands or resolves variables outside the captured command. These observations cannot establish usefulness, actual model attention or a successful edit.
