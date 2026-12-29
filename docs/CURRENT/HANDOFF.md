# SIECode 0.14.0 handoff

## Current state

The local agent can use a model server that someone else runs, on this computer
or another one. SETTINGS > LOCAL MODEL has **Connect to a model server** with an
address and an API key. It works with OpenAI-compatible servers such as Strata
and llama-server. The [architecture](../architecture.md) names the owners.

- `local_model` alone contacts the server and adds the key, and only for an
  external server. It accepts only addresses on this computer, the local
  network or a VPN, because the connection is plain HTTP.
- `credentials` keeps each key in Windows Credential Manager under its server's
  address. The key is not in `settings.json` or in the session export.
- The server decides the model, its context size and the temperature unless the
  user chooses them. `ModelSettings::fitted` fits the other limits to the context.
- A refused key and a loading model have their own status. SIECode starts its
  own llama-server only when no server answers.

The settings for SIECode's own llama-server no longer have built-in personal
values. Empty fields are automatic and show what that means. The file fields
have a Browse button. Values already saved on a computer still apply.

## Verification

Before the final rewrapping of comments and documents and the version change,
formatting, Clippy and 178 Rust tests passed, with eight ignored. Both smoke
checks and the knowledge, search and impact checks passed. The release program
completed a turn with a tool call against Strata 0.1.96's own server with its
scripted mock engine. It reported missing and wrong keys, a model that was not
offered and a public address correctly. Screenshots of both forms of the
settings page were checked. The user then reported the build tested and working.

No tests were run during finalization. These have no recorded result of their
own:

- Strata's sharing port between two computers, and a real model behind it.
- Starting a real llama-server with every limit left empty.
- The Browse, Save settings and Remove saved key buttons.
- An external llama-server that needs a key.

## Unresolved

- HTTPS servers are refused. The HTTP client is built without TLS.
- Keys are saved only on Windows. Elsewhere only `SIECODE_LLAMA_API_KEY` works.
  Commands the agent runs inherit that variable.
- `local_model::start_server` still passes fixed tuning, such as `--top-p`,
  `--top-k`, `--min-p` and `--cache-ram`. The user was asked whether to remove
  the sampling options and has not answered.
- Strata lets the model think before it answers, while SIECode's own
  llama-server runs with reasoning off. The effect on speed and quality is
  unmeasured.
- The automatic continuation after a five-hour limit now waits a minute past
  Claude Code's reported reset. No real interruption is recorded with that
  change, or for Codex.
- The effect of automatic note hints on real work is unmeasured. Keep
  `SIECODE_NOTE_HINTS` unset by default.
- The live Codex approval stall was not reproduced. If it recurs, capture the
  request ID, reply and next agent event around `Workspace::answer` and
  `Codex::follow`.

## Resume here

No implementation is unfinished. Start with the open decision: ask the user
whether llama-server should decide the sampling options, and if so, remove them
from the argument list in `local_model::start_server`. Then cover the
unrecorded cases under Verification, beginning with a real llama-server and
empty limits.
