# Architecture

## Current Rust code

| Responsibility | Owner |
| --- | --- |
| Command-line parsing, the project path and finding programs | [src/main.rs](../src/main.rs) |
| Window state, background thread events, passing on permission requests and starting the model server | [src/desktop.rs](../src/desktop.rs) |
| Drawing the window: conversation, message field, changes and events, frame, settings, saving a conversation for analysis ([debug](../src/desktop/debug.rs)), what the agent does now and what the conversation has done ([overview](../src/desktop/overview.rs)), the window's own title bar, the mascot and its animations, and the shared colours, buttons and scroll bars | [chat](../src/desktop/chat.rs), [composer](../src/desktop/composer.rs), [inspector](../src/desktop/inspector.rs), [mascot](../src/desktop/mascot.rs), [shell](../src/desktop/shell.rs), [settings](../src/desktop/settings.rs), [titlebar](../src/desktop/titlebar.rs), [theme](../src/desktop/theme.rs) |
| The local agent's tools and model loop | [src/local_agent.rs](../src/local_agent.rs) |
| What the agents may do without asking: request kinds, the rules saved for a project, and the user's answers | [src/permissions.rs](../src/permissions.rs) |
| The local agent's persistent working memory, archive and context compaction | [src/journal.rs](../src/journal.rs) |
| The llama-server connection, streaming and assembling tool calls | [src/local_model.rs](../src/local_model.rs) |
| Model settings and importing the prototype's settings | [src/model_settings.rs](../src/model_settings.rs) |
| Listing source code, paged reading, structure and text search for the agent | [src/source_tools.rs](../src/source_tools.rs) |
| The project index: detecting changed files and text search | [src/project_search.rs](../src/project_search.rs) |
| The project map: definitions, their connections and answering questions | [src/code_map.rs](../src/code_map.rs) |
| Offering the map to other agents as an MCP server | [src/mcp.rs](../src/mcp.rs) |
| Agents' earlier conversations: searching and exactly reading Claude Code's and Codex's session files and the local agent's archive | [src/agent_history.rs](../src/agent_history.rs) |
| Parsing source code into definitions and references | [src/code_parser.rs](../src/code_parser.rs), [tokens](../src/code_parser/tokens.rs), [rust](../src/code_parser/rust.rs), [typed](../src/code_parser/typed.rs) (C#), [script](../src/code_parser/script.rs) (JS and TS), [python](../src/code_parser/python.rs) |
| Confining paths to the project, immediate edits with backups, approval and revert | [src/file_review.rs](../src/file_review.rs) |
| Running a command, collecting output, time limits and containing child processes | [src/agent_process.rs](../src/agent_process.rs) |
| A conversation's long-running processes, such as a development server | [src/processes.rs](../src/processes.rs) |
| The Codex and Claude Code protocols in the window | [src/agent_bridge.rs](../src/agent_bridge.rs) |
| Starting Codex and Claude Code in a terminal, their session arguments, and finding, installing and signing in to their clients | [src/agent.rs](../src/agent.rs) |
| The conversation list, the database connection and reading the old SIEForge archive | [src/memory.rs](../src/memory.rs) |
| Git review on the command line | [src/review.rs](../src/review.rs) |

## Responsibilities in the Rust port

The desktop window draws the prototype's three-panel layout with eframe and Glow rendering. The logo and mascot are in `assets` as copies of the prototype's SVG files. The mascot is pixel art, so `mascot` reads its SVG once into an 11 by 11 grid and paints the cells itself: the start screen and the busy line at the end of the conversation use the same drawing, and the busy line moves it. The busy line's act follows the kind of the newest unfinished call, which `overview` classifies, and it dozes while only background commands run. `local_model::read_images` checks attached images for every agent: the local model and Claude Code get them encoded, Codex gets their paths. The diff and an opened image share `theme::full_view`. Each conversation is a `desktop::Conversation`: its messages, agent process, running work, permission request and overview. The open one is `Workspace::chat`; one left while it still has a turn, a pending request or background commands goes to `Workspace::parked`, and `poll` handles each parked one by swapping it in as the open one, so its events, requests and endings go through the same code. Claude Code and Codex name a new conversation only when its first turn ends, so it is listed under a temporary `new:` name until then. Compaction on request goes through the same turn: `agent_bridge::COMPACT` is Claude Code's `/compact`, Codex's `thread/compact/start`, and `local_agent::compact` for the local agent's journal.

Every permission request of the local agent, Codex and Claude Code names its kind (`permissions::Kind`): a command, file edits, a tool, a path outside the project, or something no rule may cover, such as a script. `desktop::ask` decides it the same way for all three: allowed for the conversation, covered by a rule saved for the project, or put to the user, whose answer can save the rule. A command rule is its program and subcommand; commands that chain, pipe or redirect, and shells, are never generalised. Rules are stored in the project database's `permission_rules` table. The [VT323 font](../assets/VT323-Regular.ttf) is included under the [OFL license](../assets/VT323-OFL.txt). The Windows folder picker uses the system's own dialog.

- **The user interface** shows the state of the project and the conversation. It passes the user's actions to the application's command path and uses the same path whichever agent is chosen.
- **Project handling** owns confining paths, file operations, and checking and reverting changes. Every view of the interface uses this same owner for actions that change the project.
- **Conversation and SIE memory** own search, saved messages, observations and context compaction. Keep a reference to the original material when the active context is compacted.
- **Agent integrations** adapt the events of Codex, Claude Code and the local model to the application's use cases. Keep each service's protocol in its own adapter. Merge only events that mean the same thing. Keep each agent's session IDs and the meaning of its permission requests.

## The project map

The database holds only what each file says itself: definitions, imports and written references. Connections between files are worked out when a question is asked. So when a file changes, reading that file again is enough, and no stale connections remain. `project_search::sync` runs before every search and map question, so editors do not need to report their changes.

The parser is SIECode's own and uses no compiler or external library. The languages share character reading, expressions and name tracking. A new language needs a row in the `LANGUAGES` table and its own reader for definitions. When the parser's output changes, increase the constant `code_parser::VERSION` so that old indexes are read again.

A connection is certain when a name or a value's type leads to a definition. If a value's type is unknown, a rare name gives a possible connection. Common names such as `get` are then left out. C# overloads are treated as one, because argument types are not inferred.

`find`, which leads from words to code, uses the index's text search (`project_search::best_files`) and names the definition around each hit. The map's description for agents is in the constant `code_map::DESCRIPTION`. The local agent and the MCP server use the same description. `Agent::attach_map` attaches the server when Claude Code and Codex start.

The local agent's text search adds the map's answer when the query is a code name: `code_map::direct_users` lists the definitions that use it directly and counts the tests. Most calls are written without the module path, so the text alone finds only some of them. Small models search before they ask the map, and listed 3 of 17 callers before this.

The map operations `history` and `message` belong to the `agent_history` module, and `code_map::query` routes them there before updating the code index. The module reads Claude Code's session files (JSON lines) read-only, and the local agent's `agent_archive` table, into one text search in the project's memory database (`.siecode/local.sqlite`). The index is derived data: the original files remain the source. Every question first reads the complete lines added to the files. If a file has shrunk, it is read from the start. Claude Code's file format is not a documented interface, so its interpretation is in one function (`claude_messages`), and a test describes the expected format. Codex keeps every project's sessions by date (`~/.codex/sessions`, or `CODEX_HOME`) and names the working folder on each file's first line. `codex_sessions` opens each new file once to read that line; another project's file is marked and never opened again. `codex_messages` reads Codex's messages, tool calls and results, and leaves out the instructions and environment context that Codex records as user messages. Codex does not pass an MCP server's instructions to its model, so `Agent::attach_map` gives the same instruction as `developer_instructions`; without it, Codex searched with `rg` and never asked the map. The local agent's tools `history_search` and `history_get` use the same index, so the local agent also finds its earlier tasks and Claude Code's sessions. From the local agent's archive, only the text the user and the agent wrote enters the index, not tool calls and their results, so a new session reads the conversation rather than the work steps. The working memory (`journal`) owns only the active window, writing the archive and compaction.

The local agent's model loop (`local_agent::work`) tracks identical tool calls (`Repeats`). When exactly the same call fails a third time, the model is told not to repeat it, and on the fifth time the task stops with an error. Repeating the same read gets a reminder, but the count resets when a file changes, because reading again is then right. If an edit's old text matches nothing but matches one place line by line apart from indentation and trailing spaces, `file_review::edit` makes the edit there, shifts the new text's indentation the same way, and says so in the result. Otherwise the error says where the text is: the lines of the matches, or the closest lines, numbered. Local models used to repeat a failing edit or search for up to an hour.

`local_model` owns the llama-server lifecycle. The server is attached to a Windows job object, so it ends with SIECode. `siecode model` and `siecode ask` start it with the saved settings through the same function as the desktop app (`start_server`), and `ModelSettings::can_start` tells everyone whether the model can be started.

Update the ownership table above with the right paths as responsibilities move to Rust. Keep the dependencies between presentation, storage and agents one-directional. Make the error and interruption path of a ported feature visible to its caller.
