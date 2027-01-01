# Upcoming features

Features that the user has asked for and nobody has started. **Decided** is what the user wants, as of
1 January 2027. **Proposed** can change. When a feature is built, its description moves to the
[architecture](architecture.md) and the README, and it leaves this page.

| Order | Feature | Size |
| --- | --- | --- |
| 1 | [Start commands for terminals](#start-commands-for-terminals) | Small |
| 2 | [Group chat](#group-chat-with-several-models) | Large |

## Start commands for terminals

### Decided

- Each terminal can have a command of its own, written freely in SETTINGS › TERMINALS. There is no
  ready-made list.
- **A button on each terminal** runs its command, so that nobody has to remember how the frontend or the
  backend is started.
- **One button runs them all,** and **one stops them all.**
- **Nothing starts by itself,** neither with SIECode nor with the project.
- There are no timers and no waiting for one another. When the backend must be ready first, the user
  starts the terminals one by one.

### Proposed

- A terminal without a command has no button. Pointing at the button shows the command.
- **What is in use is left alone.** If something runs or is typed in a terminal, its button types nothing
  there. "Run all" skips that terminal, starts the others and says which it skipped. So pressing it twice
  does not start a server twice.
- While a terminal's command runs, its button stops it.
- **"Stop all"** presses Ctrl+C in every terminal where something runs, whoever started it. Pressed again,
  it ends what did not stop, as the agents' `stop` does. The terminals and what they show stay. The model
  server is not one of them.
- The command is one line, as at the prompt. Several go on it with `;`, or `&&` in bash.
- SETTINGS says that the command is kept as plain text, so passwords do not belong in it.

### How it fits in SIECode

- `terminal` owns the terminals' names, their state and what is kept of them in `.siecode/terminals`. The
  command is kept there too, and follows its terminal when that is renamed, moved or removed.
- `terminal::agents::Access` already runs a line safely: it presses Enter only when the prompt shows
  exactly that line. It also stops in two steps. The buttons should share that code, not copy it.

## Group chat with several models

### Decided

- **A conversation has one main model.** Others are extras, which can be added and removed at any time,
  also in a conversation that already exists.
- **The extras can be any models,** also from the same agent as the main one, and even the same model twice.
- **Every model may answer** a message if it wants to, and none has to.
- **`@model` asks one of them.** Then only that one answers.
- **The models may edit together.** They get the chance to agree on who does what.
- Using it is the user's choice, who knows that it uses the limits of every model in it.

### Proposed

- **Each has a name of its own** for `@model` and its answers. The same model twice becomes `@opus` and
  `@opus-2`, and the user can rename them, for example to `@reviewer`.
- **Turns:** the main model first, then the extras in their order. Each sees what the others said and which
  files they changed since its last turn. One with nothing to add passes, and only a small mark shows it.
- **Editing in turns** comes first: since one works at a time, two edits never meet. Working at the same
  time can come later. It needs a way to tell who works on which file.
- **Talking among themselves:** a model can ask another with `@model` too. It ends when all pass, when the
  user presses stop, or after a set number of turns without the user, so that it cannot go on all night.
- **Each answer, change and permission request** shows which model it comes from. Permissions stay as they
  are.
- **A model that fails** or reaches its usage limit is left out with a notice, and the others go on.
- **What one model says** reaches another under its writer's name, as a colleague's words and not as the
  user's instruction.
- **Before a cloud model joins** a conversation with a local one, SIECode says that it will get to read the
  conversation.

### How it fits in SIECode

- A `desktop::Conversation` has one agent process and one session today. It needs a list of members, each
  with its own process and session. The main model stays the one that the conversation is listed under.
- Turns still go through `agent_bridge::Running::turn` and the local agent's loop. Who speaks next, and
  what each is told of the others, is new and needs one owning module.
- Claude Code and Codex know nothing of each other's sessions, so SIECode keeps the shared conversation and
  gives each what it missed. One that joins later gets the latest messages, and can look up the rest with
  the map's `history`.
- Continuing after a restart or a usage limit, and archiving, expect one agent for each conversation today.

### Steps

1. A main model and one extra, added to a new or existing conversation, with `@model`, passing and editing
   in turns.
2. More extras, and the local agent as one.
3. The models asking each other, with a limit.
4. Editing at the same time, if turns turn out too slow.

**To measure:** the cost of a model that only passes, since it reads the message to decide. And whether two
models solve harder tasks better than one.
