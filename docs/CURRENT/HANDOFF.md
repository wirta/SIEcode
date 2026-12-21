# SIECode 0.13.0 handoff

## Current state

The map now ranks code and documentation before related notes and prior work. Use
`find --more` to expand a search. On six replayed queries, the expected location
or identifier appeared in the first three rows every time. Combined answer size
fell from 53,618 to 9,511 characters. Warm latency varied by query. The parser
change triggers a one-time index rebuild. See the [measurements](../performance.md#search-relevance-and-batch-impact-21-december-2026).

- `impact` accepts up to eight targets, groups shared evidence and distinguishes
  possible C# name references from resolved callers. Explicit and target-typed
  construction are covered when the parser can resolve the type.
- `learn` records the author's basis for a claim and surfaces other claims on the
  same subject. `notes` retrieves evidence by topic or ID. Recheck commands are
  text only. `history` supports agent, session prefix, date and role filters.
- `duplicates` identifies similar function bodies after simple renames. Debug
  learning records navigation after a search. The desktop updates approval
  status when it sends a decision and shows when the request has expired.

## Verification

The developer reported the build working. Before finalization, 118 Rust tests
passed and six were ignored. Formatting, Clippy, Windows release builds, the
local-model and legacy review smoke checks, knowledge checks, and search and
impact benchmarks passed. The approval checks used a simulated client and a
desktop worker. No tests were run during release finalization.

## Resume here

No known release blocker remains. The next open question is whether automatic
note hints save work during real Claude and Codex sessions. Keep them off by
default. Start with `knowledge::turn_hint` in [knowledge.rs](../../src/knowledge.rs)
and `friction::navigation` in [friction.rs](../../src/friction.rs). Compare similar
unfamiliar tasks with debug learning enabled, first with `SIECODE_NOTE_HINTS`
unset and then set to `1`. Record the first opened result, follow-up searches,
irrelevant reminders and available model usage. The replay measured characters.
Actual token savings and behavior after compaction remain unmeasured.

The original live Codex approval stall was not independently reproduced. If it
recurs, capture the request ID, reply and next agent event around
`Workspace::answer` and `Codex::follow`. Custom test runners may only appear as
possible name matches. Absence of a resolved test within four steps cannot
establish that a change is safe.

The earlier 0.11.0 stash overlaps the integrated changes. Keep it separate.
Post-compaction assistance, broader semantic duplicate detection and branch
auditing remain separate proposals.
