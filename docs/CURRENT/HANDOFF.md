# SIECode 0.13.2 handoff

## Current state

Debug learning now identifies the build and session for each measured turn.
For each `find`, the log includes the query, ranked locations and follow-up
actions. It separates file matches from line overlaps, including common shell
reads. Unknown ranges stay unknown. Search ranking is unchanged.

Debug learning and the activity panel share the names of common read and
search programs. Each retains its own rules for counting work. Source parsing
and feedback use one Unicode-aware text preview helper. Every `find` call
produces a navigation report, including calls with no ranked locations.

Chat draws each table divider once. The window title shows only the project
folder name, or SIECode when no project is open. The window and the Windows
executable use the transparent mascot from `assets/siecode-mascot.svg`.
`build.rs` generates the window PNG and embeds nine icon sizes in the executable.

Claude Code and Codex each have a **Continue automatically when possible.**
toggle, off by default. A confirmed five-hour interruption with a usable reset
time can trigger one continuation in the open conversation. Leaving the chat,
disabling the toggle or sending a new instruction clears the wait. Pending
continuations do not survive restart. Normal permissions still apply.

## Verification

Formatting and Clippy passed. The Rust suite passed with 129 tests and six
ignored. Regression checks cover single table dividers, links, folder-only
titles and the no-project title. The packaged executable reported 0.13.2.
Windows extracted a transparent mascot from the executable. The ZIP passed
integrity checks and includes the README and license notices. Live account
resets and manual desktop appearance were not tested.

## Resume here

Validate one real five-hour interruption per provider with the toggle on. Check
that the displayed reset time matches the provider and exactly one continuation
reaches the original session. If the time is missing, compare the captured
provider events with `usage_limits::claude_reset` or `usage_limits::codex_reset`
and `agent_bridge`. Check the Windows task switcher and wide tables visually.

For the next navigation review, filter measured turns by build and session in
`.siecode/debug/siecode-feedback.md`. Compare first overlapping reads and
follow-up searches before changing ranking. The effect of automatic note hints
on real work remains unmeasured. Keep `SIECODE_NOTE_HINTS` unset by default.

The original live Codex approval stall was not independently reproduced. If it
recurs, capture the request ID, reply and next agent event around
`Workspace::answer` and `Codex::follow`. Custom test runners may only appear as
possible name matches. Absence of a resolved test within four steps cannot
establish that a change is safe.

The earlier 0.11.0 stash overlaps the integrated changes. Keep it separate.
Post-compaction assistance, broader semantic duplicate detection and branch
auditing remain separate proposals.
