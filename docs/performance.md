# Measuring performance

Measure the differences a user notices with a release build of the native Rust application and with the Python prototype on the same Windows machine. Use the same project snapshot and record the number and size of its files. Compare the same action, and keep the model in the same state in both runs.

| Metric | Measurement |
| --- | --- |
| Startup | From process start until the first view accepts input. Report cold and warm starts separately. |
| Memory | The application's working set when idle, and its peak while opening a project and searching. Report child processes' working sets separately. |
| Large-project response | Time to open the project, to the first search result and to a repeated search. Keep the query and the project state the same, and record whether an index was used. |
| Agent response | Time from a request to the first event and to the first visible answer. Separate the application's processing from the model's response. |

Record the test machine, versions, method, number of repeats, and the median and a measure of spread when the sample allows it. Compare before and after when a change touches a critical path. If a result gets worse, find the cause of the cost and record why the trade-off was accepted.

## Agent trials with names where no compiler checks, 25 December 2026

One round of `tests/agent_regression.py` compared the 0.13.3 release with 2fb96ee, which adds to
`explain` and `impact` the places that name a definition where no compiler checks. GPT-6.2-Sol ran
in Codex CLI 0.177.4 and Claude Sonnet 5.5 in Claude Code 2.1.334, on the snapshot and hidden checks
of the [0.13.3 baseline](#live-coding-baseline-before-the-guidance-change-24-december-2026), with
debug feedback disabled. Claude Code now reads the snapshot's CLAUDE.md, so compare its rows only
within this run. The [per-trial CSV](benchmarks/agent-unchecked-names.csv) holds all 26 trials. All
matched, and none was excluded.

| Agent and task group | Condition | Solved | Total tokens | Excluding cache reads | Calls to map | Seconds |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Codex single session | Plain | 3/3 | 528,326 | 45,277 | 0 | 157 |
| | 0.13.3 | 3/3 | 621,504 | 66,283 | 2 | 156 |
| | 2fb96ee | 3/3 | 642,479 | 66,932 | 3 | 177 |
| Codex two sessions | Plain, fresh | 0/1 | 262,248 | 29,771 | 0 | 68 |
| | 0.13.3, fresh | 1/1 | 318,056 | 30,808 | 3 | 90 |
| | 2fb96ee, fresh | 1/1 | 395,682 | 32,790 | 3 | 91 |
| | Native resume | 1/1 | 312,060 | 21,265 | 0 | 85 |
| Claude single session | Plain | 3/3 | 216,798 | 45,407 | 0 | 66 |
| | 0.13.3 | 3/3 | 186,180 | 45,593 | 2 | 61 |
| | 2fb96ee | 3/3 | 150,157 | 39,846 | 2 | 54 |
| Claude two sessions | Plain, fresh | 0/1 | 186,910 | 33,212 | 0 | 39 |
| | 0.13.3, fresh | 1/1 | 92,358 | 14,708 | 3 | 27 |
| | 2fb96ee, fresh | 1/1 | 92,515 | 14,906 | 2 | 27 |
| | Native resume | 1/1 | 90,429 | 14,157 | 0 | 34 |

Both versions solved every task, and the fresh plain second sessions again missed the first
session's requirements. The new section reached an agent in 1 of 10 map calls: Codex's `explain
file_review::edit` listed a line of `docs/architecture.md` that writes `file_review::edit`. Its
excerpt showed an earlier "edit" on that 754-character line, so a line is now shown where it writes
the name after the type or module. The snapshot has no reflection, shader parameter or data that
names its code, so these tasks cannot show what the section is for. The token differences follow
the number of turns. With 2fb96ee, Codex took 12 tool calls instead of 8 on the edit bug and used
50% more tokens for nearly the same tool output, and its handoff used 24% more. Claude took 11 calls
instead of 14 on the callers task and used 35% fewer. Over the single sessions 2fb96ee used 3.4%
more tokens than 0.13.3 with Codex and 19.3% fewer with Claude. One round cannot separate the
change from this variance.

Checking that fix on SIECode's current tree showed lines left out where other files define the
name. A test helper there defines `edit` too, so only strings counted, and the lines that write
`file_review::edit` were dropped. Such a line cannot mean another `edit`, so it now counts in the
map and in the notice after a removal. `explain file_review::edit` lists the five Rust tests that
the Python benchmarks keep in strings and the lines of documents that write the name, these notes
among them. On Waris, `ElevationTerrainRepeats.Draw` keeps its 13 strings and gains a line of a
review document that writes `ElevationTerrainRepeats.Draw`. The answer adds that a string may mean
the other definition only when it lists a string.

The round started with c13669a. A check on SIECode's own code then showed the noise described in
[The same places before an edit](#the-same-places-before-an-edit), and the round was stopped. Its
four plain and 0.13.3 edit-bug trials were kept. Its two edit-bug trials with c13669a were set
aside; neither got the new section from the map. The two 0.13.3 walk-size trials then running were
rerun in fresh folders. Verification first failed Codex's plain callers trial in
`agent_bridge::tests::only_silence_ends_a_long_request`, which expects output every 500 ms and
stops after 1.5 s of silence, while other builds ran on the machine. The trial changed only
`src/code_map.rs` and `src/main.rs`, and its check passed when run alone.

## Whether agents need the edit check, 25 December 2026

Windows 11 build 26300, Core i5-8250U, .NET SDK 10.0.201. The 0.13.3 release build served the map
and Claude Code's hook. Claude Code 2.1.334 ran Claude Haiku 5.5. Codex 0.177.4 ran its default
model, gpt-6.3-astra, in SIECode's bridge as the app runs it, started by a Rust test of this
repository.

`tests/left_behind_benchmark.py` copies `tests/left_behind`, a C# project of 20 files with 10 C#
sources, into a new Git repository and builds SIECode's index for it. Its checks read the
renderer's private members by reflection, the game sets shader parameters by name, and
`settings.json` may name only what `Settings` declares, so in each task the compiler misses what
the removal leaves behind. Four tasks name what to remove: a field, a parameter, a shader
parameter and a setting. Three ask for a cleanup that leaves the agent to find those things, and a
control removes a method that nothing else names. The agent may read, edit, build and use the map.
It may not run the game or its checks, which the project says need a launcher session. A hidden
check then builds a clean copy and runs the checks in a session. A result is clean when the
requested removal was made and every remaining check passes, broken when a check fails, and kept
when the agent did not make the removal. Both arms offer the map. Only `warn` adds the edit check:
Claude Code's hook, or the notice that the bridge sends to Codex.

`python tests/left_behind_benchmark.py selftest` makes each task's smallest edit with a script.
Each one broke exactly the check it should, and the hook's notice named the place: the reflection
string, the line that sets the shader parameter, or the key in `settings.json`. The scripted fixes
passed. The control broke nothing, and its edit check stayed silent.

| Agent | Arm | Trials | Clean | Kept | Broken |
| --- | --- | ---: | ---: | ---: | ---: |
| Claude Haiku 5.5 | map | 8, one per task | 7 | 1 | 0 |
| Claude Haiku 5.5 | warn | field, renderer cleanup | 2 | 0 | 0 |
| Codex | map | the three cleanups | 3 | 0 | 0 |
| Codex | warn | field, renderer cleanup | 2 | 0 | 0 |

In each of the 14 trials that left something to find, the agent read or searched the file that
held it before its first edit, with grep or the map. The trial that kept the field found that the
checks read it by reflection and asked before deleting a check. All four renderer cleanups kept the
field for the same reason and updated the reflection call to `UpdateStreaks`. The notice changed no
result. In Claude Code it came twice, after the first of several edits that the agent had already
sent together, and named places that the others updated. In Codex's field trial one patch took
every use, so nothing was left behind. In Codex's renderer cleanup it was a false alarm: one patch
dropped the parameter and updated the call by name, and the notice still listed that call, since a
changed parameter list makes every string that names the function suspect. The bridge now passes
all of a patch's files to the check, which skips a string on a line that the same patch rewrote.
Claude Code's hook sees one file at a time, so it still reports a call that the agent's next edit
updates. The first Claude trial's notice reached the model but not the log, because only Claude
Code's `stream-json` output reports what a hook says.

On a project this small, an agent can read every use, so these trials show no need for the notice,
not that it never helps. A larger project, where a search returns too much to read, is untested.
Haiku is the smallest current Claude model, and Codex ran its default. No task ran more than once
for an agent and an arm, and most ran in one arm only.

### The same places before an edit

In each of those trials the agent read or searched the file that held the place before its first
edit, so the map now shows such places when asked. `explain` and `impact` list, under "Named where
no compiler checks", what the edit check would report if the definition were removed. On the
fixture, 0.13.3 answered `explain _rippleVertices` with its constructor only and `impact
RainDensity` with no place at all. The candidate adds the reflection string in
`Tools/Checks/Program.cs:22`, the key in `settings.json` and the lines of the architecture document
that name them. The control's `OldSplash` gets nothing more.

On Waris, with 1,588 files, 26 symbols were drawn at random from its C# code: 12 names that one file
defines and that have an inner capital, 6 private fields that one file defines, and 8 names that at
least 8 files define. Each run drew from the live index, which changed between runs, so the runs
drew slightly different symbols. A first version listed every string that names a shared name, so
`ElevationTerrainRepeats.Draw` got 145, nearly all `Call(game, "Draw")` on the game, and `Update`
and `Title` got 11 and 3 that meant other definitions. A string for such a name now counts only in
a file that also names the definition's type or module, in the map and in the notice after an
edit. In the next run `Draw` kept 13 strings from the two check files that name
`ElevationTerrainRepeats`, one of which creates it by reflection and calls its `Draw`, and `Update`
and `Title` kept none. In the final run 4 of the 26 had places: `_windIntensityPercent`, which 33
lines of the checks set by reflection, `_terrainColorStamps` with one such line, `SimulationGroups`
with four lines of documents, two of them archived, and that `Draw`.

In the final run, 0.13.3 and the candidate, both release builds, answered each question three times
on the same index. The median includes starting the process and checking the index. The median
`explain` went from 0.393 s to 0.401 s and `impact` from 0.667 s to 0.674 s. The largest addition
was 0.19 s. Only the four answers with places grew, by at most 1,326 characters.

While this was built, the notice for an edit of SIECode's own `edit_check::shared` listed five lines
of `Cargo.lock` such as `"wasm-bindgen-shared"`. Lock files are no longer read, and in a string or
data a name that a hyphen joins to more of a word is not a binding. A long line is now shown around
the name: in 10 lines of Waris's checks a reflection string starts after 150 characters.

On SIECode's own Rust code the candidate listed names that could not mean the definition.
`explain file_review::edit` listed 9 strings `"edit"` and `impact code_map::query` 10 strings
`"query"`, the names of tools and JSON fields. Among the 9 places for `explain project_search::walk`
were Python's `os.walk` and two Rust strings in SIECode's tests. Rust has no reflection, so a Rust
string no longer counts for a Rust function or macro. Code in another language counts only for a
distinctive name, or where the line writes the name after the definition's type or module. Then
the strings for `edit` and `query` were gone, and `walk` got five Rust tests kept in Python
strings, a benchmark task that names it, and the comments and documents that write
`project_search::walk`. The map also shows at most three places from one file. On Waris,
`TileGraphic` is a key on 49 lines of `Data/Tiles.json`. Its answer showed eight of them, and now
shows three and says that 46 more are in that file.

In a self-test the hidden check once waited 300 s for a hung `dotnet build` and counted the result
as broken. A hung build is now tried once more, and a trial whose build hangs twice stays unscored
until the same command checks it again.

## Search on recorded queries and edit warnings, 25 December 2026

Windows 11 build 26300, Core i5-8250U, Rust 1.100.1, release profile, Claude Code 2.1.334.

### Search on recorded queries

`tests/find_history_benchmark.py` replays the `find` queries that agents asked in a project's
recorded sessions. It runs them on a text-only copy of the project and scores each answer by the
files the agent edited before the next user message. That key is imperfect: some of those edits
went to a project file, a document or a test harness that the query did not describe. 28 queries
qualified, 26 from Waris, a C# game with about 128 MB of text, and 2 from SIECode.

| Build | An edited file first | In the top 3 | In the top 10 | Mean reciprocal rank | Mean answer |
| --- | ---: | ---: | ---: | ---: | ---: |
| 0.13.2 | 9/28 | 17/28 | 21/28 | 0.455 | 1,503 characters |
| 0.13.3 | 11/28 | 17/28 | 21/28 | 0.506 | 1,473 characters |

The candidate for 0.13.3 added two rules to `find`. One listed a function that updates a term the
documentation uses. It changed no rank in this replay and added unrelated rows, such as an item
conversion for a query about area transitions, so 0.13.3 leaves it out. The other lists one
function whose code, outside strings and comments, uses at least two of the query's words. Paired
with 0.13.2 it improved four queries, from rank 3 to 1, 3 to 1, 2 to 1 and 9 to 1. It worsened five,
1 to 2 twice, 2 to 4, 4 to 5 and 7 to 8, where its row came before the edited file. In the case that
fell two places, the rule that lifts a strong document hit to third place then moved one above the
file too. The first file the agent edited was found less often: first for no query instead of one,
and in the top 3 for 2 queries instead of 3. Two projects and 28 queries are too few to generalize
from, and the rule was not tuned on them. In `tests/find_benchmark.py` the two cases whose function
names share no word with the query now rank first, where 0.13.2 did not list them. Those cases were
written for the rule, so they only show that it works.

### What an edit leaves behind

The release build ran `siecode hook` after each edit of a Waris copy with its index, and the file
was restored afterwards. The event gave the text before the edit with `\n` line ends, as Claude
Code does, while the files keep `\r\n`.

| Edit | Time |
| --- | ---: |
| A body edit of the largest file, 862 KB, that removes nothing | 0.45 s |
| A new first line in that file | 0.45 s |
| A Write that changes its first and last lines | 0.8 s |
| Removing a property of that file that it, two other files and two documents still name | 1.7 s |
| Removing a shader parameter that C# sets by name in three places | 0.2 s |
| An edit of a 5 KB file that removes nothing | 0.11 s |

Starting the program takes about 0.11 s and parsing the largest file about 0.3 s. An edit that
removes no use of a defined name and touches no function header needs one parse. Before that
shortcut, the body edit took 0.76 s. A Write that changes the first and last lines touches every
header, so it still needs two. A check that finds a removal first brings the index up to date. For
the property that meant reading the 862 KB file again; with the index already holding the edit,
the same check took 0.9 s. For the shader it meant reading the shader. Times without a removal
are medians of three runs, and sets of runs at different times differed by up to 0.2 s. The
removals are single runs on an index that held every other file as it was. The shader notice
lists the three C# lines that set the parameter and says that another effect declares it too.

With Claude Code 2.1.334 and Claude Haiku, the notice reached the model after an Edit and after a
Write. Asked to quote any text SIECode added, the agent quoted it word for word, including
`Checks.cs:5 in a string` for a field read by reflection and `p["Wind"]` for a removed shader
parameter. A fake Codex in the Rust tests receives the notice through `turn/steer` during its
turn. Whether agents need the notice is measured in the section above. The agent comparisons below
ran on Codex's candidate before the documentation rule was removed and before the edit check
existed.

## Focused reads and session previews, 25 December 2026

The [latest comparison](benchmarks/agent-adaptive-focused.csv) covers 24 new
candidate trials and the same 54 controls from the adaptive comparison below.
All 24 candidate solutions and all 24 release solutions passed. Across nine
single-session tasks and three handoffs per agent, Codex used 15.5% fewer
total tokens and Sonnet 19.0% fewer than 0.13.2. These totals depend on that
task mix. A single handoff task repeated three times is a small sample.

| Group | Solved | Candidate tokens | vs 0.13.2 | Median paired change (range) vs 0.13.2 | vs plain | vs plain excluding cache reads |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Codex single session | 9/9 | 1,600,601 | -20.7% | -27.1% (-60.2% to +39.2%) | +1.6% | -4.1% |
| Codex handoff | 3/3 | 1,108,887 | -6.8% | -7.2% (-13.8% to +0.0%) | +40.5% | +11.5% |
| Sonnet single session | 9/9 | 597,964 | -28.6% | -8.7% (-57.4% to +9.6%) | -1.9% | -16.3% |
| Sonnet handoff | 3/3 | 301,181 | +10.3% | +2.2% (-5.0% to +36.3%) | -30.8% | -37.3% |

Fresh plain sessions missed the earlier requirement in all six handoffs. Native
resume solved 3/3 for each and used fewer tokens than the candidate in
aggregate. On single-session tasks the candidate returned 55.0% less tool
output for Codex and 60.0% less for Sonnet than 0.13.2, measured in characters.
Tool calls increased from 89 to 93 and from 69 to 82 respectively.

When the initial request also appears in the recent messages, history now
shows it once by ID and uses the saved space for a longer preview. Agents
can fetch exact text for truncated or formatting-sensitive requirements.
The map points agents to the definition range before reading unfamiliar
symbols. In all three Sonnet handoffs, the second session used history and
explain together and read a bounded section of the target file. Compared with
the previous candidate, Sonnet handoff tool output fell from 123,920 to
43,301 characters and total tokens fell 28.4%. Codex handoff tokens rose
7.6% against that candidate. Relative to 0.13.2 the remaining Sonnet handoff
overhead was 10.3% total and 1.3% excluding cache reads. Two of three Sonnet
handoffs used more total tokens than the release.

We ran the new cases with the debug executable while the release build
compiled. Both builds returned identical instructions, session history and
symbol explanations on a benchmark copy. Use the measurements for tokens
and correctness only. The original CLI versions and snapshot are listed
below. After an account interruption, we restored missing fixture files
from Git, verified all 15 existing solution fingerprints and excluded two
attempts that ran on an incomplete snapshot. The runner now restores missing
snapshot files and rejects unexpected differences on resume. Keep the trial
workspaces until verification finishes.

## Adaptive map guidance, 24 December 2026

The earlier revised build passed all 24 candidate cases, as
did 0.13.2. Single-session token totals fell for both providers relative to
0.13.2, but both still exceeded the standalone CLI totals. Sonnet handoffs
used more tokens than 0.13.2 in every round.

The [first comparison](benchmarks/agent-adaptive-pilot.csv) repeated the 78
cases below. The initial instruction to skip the map at known locations
coincided with Codex skipping history on all three handoffs. Each missed the
size requirement. Sonnet also missed the indirect-call distinction once.
The revised instructions separate navigation from recovery of missing context.
The base instruction and tool description together fell from 4,074 characters
in 0.13.2 to 1,805, excluding coverage and optional debug guidance.

The [revised comparison](benchmarks/agent-adaptive-revised.csv) keeps those
54 controls and replaces all 24 candidate trials with fresh runs. This gives
102 scored trials across the two comparisons. All matched. The revised runs
followed the controls, so timing and provider variability may affect the
comparison. These are repeated tasks on one Rust snapshot. They do not measure
quality in other projects or prove a general saving.

| Group | Condition | Solved | Total tokens | Excluding cache reads | Map calls | Tool output characters |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Codex single session | Plain | 9/9 | 1,575,787 | 161,289 | 0 | 501,035 |
| | 0.13.2 | 9/9 | 2,018,167 | 215,237 | 22 | 820,583 |
| | Revised | 9/9 | 1,642,353 | 177,175 | 1 | 483,163 |
| Codex handoff | Plain | 0/3 | 789,512 | 90,255 | 0 | 226,546 |
| | 0.13.2 | 3/3 | 1,189,206 | 116,852 | 16 | 310,414 |
| | Revised | 3/3 | 1,030,494 | 101,221 | 6 | 249,366 |
| | Native resume | 3/3 | 838,272 | 53,340 | 0 | 122,965 |
| Sonnet single session | Plain | 9/9 | 609,344 | 139,891 | 0 | 203,719 |
| | 0.13.2 | 9/9 | 837,287 | 178,748 | 5 | 287,134 |
| | Revised | 9/9 | 693,026 | 117,589 | 0 | 127,901 |
| Sonnet handoff | Plain | 0/3 | 435,420 | 74,835 | 0 | 110,616 |
| | 0.13.2 | 3/3 | 272,992 | 46,362 | 13 | 43,003 |
| | Revised | 3/3 | 420,474 | 84,864 | 9 | 123,920 |
| | Native resume | 3/3 | 250,639 | 43,192 | 0 | 42,529 |

| Revised total tokens vs 0.13.2 | Combined change | Median paired change | Paired range | Fewer tokens |
| --- | ---: | ---: | ---: | ---: |
| Codex single session | -18.6% | -15.9% | -45.3% to +13.7% | 7/9 |
| Codex handoff | -13.3% | -9.2% | -25.7% to -5.0% | 3/3 |
| Sonnet single session | -17.2% | -7.1% | -41.0% to +32.2% | 6/9 |
| Sonnet handoff | +54.0% | +49.1% | +41.7% to +73.3% | 0/3 |

Pairs match the same agent, task and round. Single-session totals exceeded
plain Codex by 4.2% and plain Sonnet by 13.7%. After subtracting cached reads
the differences were +9.8% and -15.9% respectively. The three tasks used
few map calls with the revised instructions, so these runs say little about
navigation of unfamiliar code. Output lengths use each CLI's event format.

Every revised Codex handoff called history and message. In Sonnet's second
sessions, 0.13.2 used explain and read about 5,200 characters of the target
file. The revised agent skipped explain, read about 16,700 characters and
also read a second file in all three trials. This prompted the focused-read
comparison above.

The adaptive comparisons used the CLI versions, snapshot and hidden checks
below. Debug feedback was disabled. After a Codex usage interruption we
restored missing unedited files from the original snapshot, retained the
completed Sonnet edits and retried incomplete Codex cases in fresh folders.
The two CSVs contain the scores and measurements only.

## Live coding baseline before the guidance change, 24 December 2026

The [per-trial CSV](benchmarks/agent-0.13.3.csv) compares GPT-6.2-Sol
(Codex CLI 0.177.4) and Claude Sonnet 5.5 (Claude Code 2.1.334) on Windows.
The agents used the signed-in providers. `plain` is the CLI without SIECode,
`before` is the packaged 0.13.2 map and `after` is the initial 0.13.3 build
with only the feedback collector changed.
`resume` continues a conversation in the original CLI without SIECode.
The map arms include SIECode instructions. The CLI comparison exercises the
MCP integration. The desktop feedback collector was measured separately.

### Results on complete comparisons

| Agent and task group | Condition | Solved | Total tokens | Excluding cache reads | Calls to map | Seconds |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Codex single session | Plain | 9/9 | 1,575,823 | 192,462 | 0 | 468 |
| | 0.13.2 | 9/9 | 2,008,356 | 214,987 | 21 | 520 |
| | 0.13.3 | 9/9 | 2,119,336 | 191,187 | 19 | 547 |
| Claude single session | Plain | 9/9 | 581,918 | 112,216 | 0 | 189 |
| | 0.13.2 | 7/9 | 561,840 | 116,918 | 4 | 188 |
| | 0.13.3 | 8/9 | 575,444 | 112,637 | 4 | 197 |
| Claude two sessions | Plain, fresh | 0/3 | 410,508 | 76,280 | 0 | 128 |
| | 0.13.2, fresh | 3/3 | 298,620 | 51,770 | 13 | 227 |
| | 0.13.3, fresh | 3/3 | 301,607 | 47,341 | 11 | 97 |
| | Native resume | 3/3 | 281,815 | 47,060 | 0 | 97 |
| Codex two sessions | Plain, fresh | 0/3 | 900,793 | 100,310 | 0 | 220 |
| | 0.13.2, fresh | 3/3 | 1,260,811 | 120,858 | 16 | 311 |
| | 0.13.3, fresh | 3/3 | 1,184,805 | 115,615 | 17 | 288 |
| | Native resume | 3/3 | 854,351 | 52,697 | 0 | 232 |

All 78 trials in the final comparison matched, 39 per agent. Both agents
passed every handoff with either version of SIECode or native resume.
Every fresh plain session failed the hidden check for the earlier requirements.
With 0.13.3, Claude used 26.5% fewer tokens than a fresh plain session and
7.0% more than native resume. Codex used 31.5% more than a fresh plain session
and 38.7% more than native resume. Native resume was the least expensive
successful option by total tokens for both agents on this task.

On single-session work, Codex with 0.13.3 used 34.5%
more total tokens than plain and 5.5% more than 0.13.2. With cache reads
removed, it used 0.7% fewer tokens than plain. Claude used 1.1% fewer total tokens
than plain and 2.4% more than 0.13.2. These small samples leave
the no-regression goal unproven. The map implementation did not change.

All bug fixes and refactors passed. All feature patches passed the original
checks. Review showed that some implementations returned uncertain interface
calls as confirmed direct callers. An additional check applied to every
feature patch caught two Claude cases with 0.13.2 and one with 0.13.3.
Claude made no map calls on those feature trials. This cannot establish a
causal link to SIECode. In one Codex feature trial, the candidate
read the entire source file twice, returning over 164,000 characters in
those two shell calls. Tool output length alone does not measure token cost.

### Method and limitations

Each trial started from the same public Rust snapshot (`dcfc7b9`) with read
and edit tools. The agents left execution to the verifier. Codex used its shell
to read files. The archive had no Git metadata. Some commands such as
`git diff` and searches of omitted benchmark files failed or printed extra
text. These calls count toward usage. After an interruption, unchanged
temporary files were restored from the same commit, preserving the edits.
The parser's Python fixture was restored only during verification because it
contains the original hidden checks. Each distinct solution was checked in a
separate copy with 50 active Rust tests, one ignored test and hidden checks.
Passing these checks does not guarantee maintainability.

Condition order rotated across three rounds of a sequential edit bug, a
callback refactor, a direct-caller feature and a two-session handoff. Only
complete groups for the same model, task and round enter the table. In the
handoff, the second session must finish a directory filter and size cutoff
without a reminder of the earlier boundary conditions. Both sessions count.

An account limit interrupted the Codex runs. In the initial handoff, plain
Codex inspected local transcripts and a sibling trial. We discarded that
pilot and reran all four Codex handoff conditions for three rounds with the
same instruction in both prompts to stay inside the trial workspace and
avoid CLI transcripts. The Claude handoff prompts did not have this addition.

Claude Code ran with `--setting-sources ""`, which also skips the snapshot's
CLAUDE.md, while Codex read AGENTS.md. From 25 December 2026 the runner passes
`--setting-sources project`, so Claude reads the project's instructions as in
real use, still without user settings. Compare Claude rows only within one run.

Total tokens count provider-reported input including cache reads and writes,
plus output. `uncached` subtracts cache reads and is not a billing estimate.
Codex reports cumulative tokens on native resume, verified against session
events. Each token is counted once. Seconds sum wall time including startup,
with concurrent trials. Failed tool events can include empty searches. Repeats
count identical tool inputs within an invocation. Interrupted requests without
complete usage are outside the totals.

### Reproducing the comparison

The current runner gets project instructions from each executable's MCP
`initialize` response. Earlier runs read the shared constant from the working
tree. That worked for the initial comparison because the instructions were
identical. It would give the old build the new policy in a comparison of
different prompts. Compare builds within the same run.

Use a fresh private output directory per build pair. Live runs consume both
providers' allowances and require Python 3.12+, Rust, Git, model logins and
the two executables. Save the previous binary outside the build output first.

```powershell
python -B tests/test_agent_regression.py
$env:SIECODE_DEBUG_LEARNING = '0'
python -B tests/agent_regression.py run target/live --before target/siecode-0.13.2.exe
python -B tests/agent_regression.py verify target/live
python -B tests/agent_regression.py report target/live
```

Running the same command skips completed trials. Retain the temporary workspaces
referenced by `base.txt` until verification finishes. Inspect local diffs under
`scores` and review tool events for cross-trial access. Use `report target/live
--partial` after an interruption. Only rows with `matched=True` enter the table.
Keep raw events private.

## Debug learning replay, 24 December 2026

The 0.13.1 and 0.13.2 tags have identical `src/friction.rs` and `short_text`.
On Windows, a temporary Rust harness ran that collector and the 0.13.3 candidate
on the same 18 measured turns dated 23 December, with 251 Codex and 409 Claude
calls. The replay used original map answers, commands, text outputs and exit
statuses from provider transcripts, converted to collector calls. It preserved
the positions of Codex edits and image views without copying their contents.
The harness did not execute recorded commands. The baseline reproduced all
eleven logged navigation lines exactly.

| Observation | 0.13.1 / 0.13.2 | 0.13.3 candidate |
| --- | ---: | ---: |
| Codex calls classified as file reads | 33 | 51 |
| Codex calls classified as text searches | 32 | 40 |
| Claude calls classified as file reads | 105 | 105 |
| Claude calls classified as text searches | 92 | 92 |
| Codex searches followed by a matching file | 5/7 | 6/7 |
| Codex searches followed by a direct line overlap | 2/7 | 4/7 |
| Claude searches followed by a matching file | 2/4 | 2/4 |
| Claude searches followed by a direct line overlap | 0/4 | 0/4 |
| Claude searches with a separate delayed overlap | Untracked | 1/4 |
| Failure previews containing the expected diagnostic | 6/14 | 14/14 |

The same command can count as both a read and a search. A dynamic path can
contribute to the read count without establishing any file match.
The delayed read covered the first result of the earlier query. Its file was
absent from the next answer. One additional Codex command printed a matching
function before exiting with an error. The candidate records only an attempt.

Each of 21 nonzero exits was replayed individually so the first-failure preview
could be checked. Two were empty searches. Five had no clear diagnostic and the
candidate reported their exit codes. The remaining fourteen had identifiable
diagnostics, including a failed test name, compiler errors and exceptions.
The candidate recognized all seven targeted patterns in synthetic cases.
On ten negative controls, false overlaps fell from one to zero. The baseline
had treated a quoted command inside an echo statement as a read.
These small samples measure recognition only. They cannot establish better
ranking or time saved.

On Windows 11 build 26300, Core i5-8250U and Rust 1.100.1, the release-mode
harness timed `measure` alone, excluding input conversion and log writes.
After one warm-up, 30 paired runs alternated which collector ran first.
The median total for 18 turns rose from 14.48 ms (12.77–27.75 ms) to
18.63 ms (15.82–31.47 ms). The median of per-turn medians rose from
0.38 ms to 0.56 ms. The largest turn, 285 calls, rose from 5.19 ms to
5.76 ms. The additional parsing and comparisons cost less than a millisecond
on that turn and recovered previously missed reads.

Run `cargo test --locked friction::` for the project-independent cases. For a
fresh comparison, feed the same ordered calls to each version's `measure`,
verify the baseline against the recorded ranks, then check candidate ranks
against the commands and numbered outputs. Keep the original data local.
Check for false overlaps with changed bindings, failed reads, combined output,
gaps in numbering, ambiguous results and edit boundaries.

## Search relevance and batch impact, 21 December 2026

Windows 11 build 26300, Core i5-8250U, Rust 1.100.1, release profile. The baseline
was built from 527bfb2 (0.12.0). Both builds ran locally over a persistent MCP connection.
To reproduce, save the baseline executable before rebuilding the working tree, then run

```powershell
python tests/find_benchmark.py --before target/siecode-527bfb2.exe --project C:\Projects\Waris --impact --repeats 5
python tests/impact_benchmark.py --repeats 10
python tests/knowledge_checks.py
```

Omit `--project` for the standalone billing example. The optional project replay copies
the Git working files including untracked, non-ignored files and backs up the project's
SQLite database. Both builds use private copies of that snapshot. The case study used
Waris ee691e7 with local changes. Results can vary with source, notes and history.
Use `--output target/find-replay` to inspect answers locally.

Rank counts indented answer rows, including preceding notes and history. The script looks
for the filenames or identifiers in the case list. Movement has no single known destination,
so its identifier matches are exploratory. A high rank shows that an expected location is
visible. It cannot establish that the agent read it or that a task succeeded.

The baseline ran first. Each query warmed up once, then ran five times. Times are median
milliseconds with minimum and maximum. Output sizes count characters. The script's rough
token estimate divides by four. No model usage or billing was measured.

### Find results

On the copy of 2,342 files (671,333,074 bytes), the six responses together went from
53,618 to 9,511 characters, down 82%. All expected keys found by the baseline remained
visible. Individual warm timings went in both directions. The biggest increases were
terrain interpolation and equipment.

| Query | First row before → after | Hits in top three before → after | Characters before → after | Before ms | After ms |
| --- | --- | --- | --- | --- | --- |
| Fall damage | 5 → 1 | 0 → 1 | 8,728 → 1,830 | 324 (312–371) | 324 (311–353) |
| Movement (exploratory) | absent → 1 | 0 → 2 | 8,966 → 1,545 | 396 (386–410) | 384 (382–402) |
| Terrain interpolation | 38 → 3 | 0 → 1 | 9,023 → 1,452 | 399 (391–448) | 445 (389–538) |
| Animation | 4 → 2 | 0 → 1 | 8,963 → 1,837 | 351 (340–368) | 334 (324–363) |
| Combat | 42 → 3 | 0 → 1 | 9,006 → 1,318 | 451 (419–466) | 402 (391–406) |
| Equipment | 20 → 1 | 0 → 2 | 8,932 → 1,529 | 434 (432–593) | 457 (453–461) |
| Synthetic overdue payments | 9 → 1 | 0 → 1 | 2,162 → 332 | 23 (19–32) | 23 (21–28) |
| Synthetic exact identifier | 1 → 1 | 1 → 1 | 218 → 119 | 13 (12–14) | 13 (13–14) |
| Synthetic documentation | 1 → 1 | 2 → 2 | 165 → 154 | 15 (14–17) | 13 (13–14) |

For the equipment query, a single common word could admit a full note. All matching
notes and prior work appeared before definitions, with truncation applied afterward.
The measured baseline began with seven notes followed by eight earlier file associations.
Definitions began after 6,718 characters. The first locations now include these results
(shortened here to names and locations).

```text
OrderedStatusEquipmentSlots  GameRoot.cs:8234-8235
OrderedEquipmentSlots        GameRoot.cs:8237-8266
                             docs/CURRENT/presentation/CHARACTERS.md:75
DescribeEquipmentSlots       World/Body.cs:310-313
```

The first query with the original index took 585 ms on 0.12.0 and 39.6 s on the new
build, which had to rebuild derived data for the parser change. This is a one-time cost
for each project on upgrade. A second run with `--reindex --repeats 1` forced both
copies to rebuild. That took 39.7 s for the baseline and 40.8 s for the new build
including the first lookup. One pair cannot establish a typical difference. The six
new ranks and response lengths were identical on replay. The baseline's first
equipment hit moved from row 20 to row 17 after reindexing.

### Impact and saved knowledge

The old constructor lookup listed `Reset`. The updated lookup found the caller
`PathQuery` at line 139 and separately listed the reflection reference in
`HeightmapChecks.SurfaceMovement.cs` at line 119. A custom test runner may sit
outside recognized test paths. This example prompted a wording correction to avoid
reporting zero tests for an unclassified name match. Both builds resolved
`IsCombatantDown` and shortened its long answer. Neither found a test through
resolved references for `CreatePlayerCorpse` within four steps.

Ten pairs of separate and batched impact requests ran in alternating order after warmup.
The benchmark compares per-target evidence rows, including attribution, and rejects
truncated answers. The C# fixtures have 930 files. The Rust fixtures copy this project's
source and manifest. These measurements use the final build with the corrected wording.

| Group | Separate ms | Batch ms | Characters separate → batch |
| --- | --- | --- | --- |
| Six C# methods in 30 partial declarations | 87.9 (79.0–91.1) | 34.5 (31.5–36.6) | 3,885 → 1,452 |
| Six C# methods in 929 partial declarations | 103.1 (100.3–115.5) | 41.1 (36.7–49.2) | 3,885 → 1,452 |
| Three Rust knowledge functions | 123.9 (114.1–191.1) | 69.0 (65.3–113.2) | 7,362 → 4,913 |
| Three Rust functions in different modules | 147.9 (135.8–184.8) | 107.3 (102.3–164.4) | 7,296 → 6,992 |

`tests/knowledge_checks.py` checks retrieval of two claims on one subject, a stale
citation and a retired claim. It also checks three positive and four negative reminder
examples, one renamed copy, three similar but different bodies and an edit that removes
a duplicate. These are deterministic examples. Live evaluation should compare searches
before an edit and first opened result rank on similar tasks, keeping unfamiliar work
separate from revisits and experiments with reminders separate from search ranking.

## First startup measurement of the Windows interface

Windows 11 Home 10.0.26200, Intel Core i5-8250U, Python 3.12.10 and a Rust release build. Five alternating runs without a project or a model. Rust is ready when Windows recognises its main window. Python is ready when its local TCP port accepts a connection. The Python prototype's browser was turned off. The working set was read at the moment of readiness, without child processes.

| Process | Startup, median (range) | Working set, median (range) |
| --- | --- | --- |
| Rust desktop window | 83 ms (73-110 ms) | 13.0 MiB (8.9-14.2 MiB) |
| Python HTTP server | 568 ms (564-1,630 ms) | 42.3 MiB (40.5-42.6 MiB) |

The measurement concerns the Windows window that preceded the three-panel eframe interface. It compares each process's own point of readiness. End-to-end startup of the browser interface, large-project response and peak memory during a model run were not measured.

## After porting the prototype's interface

Same machine, release build, window without a project or a model. Five consecutive runs of each version. Startup is the time from process start until Windows shows the main window. The working set was read three seconds later, and CPU time was measured over the following five seconds.

| Version | Startup, median (range) | Working set, median (range) | Idle CPU, share of one core |
| --- | --- | --- | --- |
| Before the port | 735 ms (472-873 ms) | 95.6 MiB (95.4-103.2 MiB) | 0.3% (0.0-3.1%) |
| After the port | 587 ms (414-724 ms) | 96.3 MiB (96.1-97.2 MiB) | 1.2% (0.6-15.0%) |

The new version asks for the model server's state every two seconds. The cause of the higher idle use was not broken down.

`tests/benchmark_native.py`, 2,001 files and 1.8 MB: the first indexing took 4.3 s with Rust and 20.7 s with Python. The median search took 153 ms with Rust and 324 ms with Python, including process startup. Indexing was run once with each.

## After the project map

Intel Core i5-8250U, Windows 11 Home 10.0.26300, release build, 5 December 2026. Times include process startup. Memory is the peak working set from one run. Question times are medians of five runs.

| Project | Source in the map | First indexing | `explain` | Broad `impact` | Peak memory | Database |
| --- | --- | --- | --- | --- | --- | --- |
| SIECode without the prototype | 19,000 lines | 1.5 s | 208 ms | 229 ms | 15.5 MiB | 2.9 MiB |
| Newtonsoft.Json (C#) | 197,000 lines | 9.3 s | 1.7 s | 4.6 s | 32.9 MiB | 29 MiB |

`tests/benchmark_native.py`, 2,001 files: the first indexing took 7.7 s with Rust and 20.3 s with Python, and the median search 190 ms and 332 ms. Before the map, Rust indexing took 4.3 s. The extra time goes to reading and storing definitions and references. It is paid once, because later only changed files are read.

WordPress core (latest release in December 2026, 1,684 PHP files among 3,106 indexed), the first indexing with the file cache warm: 6.2 s, and 2.2 s with the PHP files left out through `.git/info/exclude`. The PHP reader's share, about 4 s, is paid once. Right after unpacking, before Windows had read the files once, the same indexing took 47 s.

### A large C# project

A C# application with 929 source, data and text files, 20 December 2026, release build, times with process startup, best of two or three runs. Before this, code over 512 KB was left out, which hid its two largest source files (853 KB, 15,000 lines, and 799 KB). Reading them adds about 0.4 s to the first indexing, which took 3.9 s instead of 3.5 s, and the database grew from 46 to 54 MB. `impact` on a method of the largest class with 48 direct users takes 1.5 s.

The overview of one file worked out everything that each possible user of it uses. It now looks only at the names the file defines, with the same answers:

| Overview of | Before | After |
| --- | --- | --- |
| the largest file, 853 KB | 25.0 s | 5.4 s |
| the main window's file | 24.4 s | 5.1 s |
| a rendering file | 23.9 s | 2.7 s |
| a small part of the largest class | 13.8 s | 0.45 s |

### Listing every file

The same application, 20 December 2026, release build, one copy for each version. Before this, files whose extension was not on a list were left out without a word: shaders, project files, images, sounds and large data.

| | Before | After |
| --- | --- | --- |
| Files in the index | 894 | 1,385 (941 whole, 37 as an outline, 407 by name) |
| Database | 54 MB | 56 MB |
| First indexing, one run | 8.1 s | 10.3 s |
| Ten `find` questions, best of four runs each | 0.15 to 0.17 s | 0.15 to 0.18 s |
| Start of the map's server, best of five, with an index | 0.08 s | 0.09 s |

The 37 outlines of 58 MB of data take 0.24 MB. Without an index the server opens every file once to see whether it is text, which took 0.7 s.

### Accuracy of connections

`tests/map_accuracy.py` compares the map's connections between functions with the Rust compiler's MIR output. In SIECode's own code the compiler sees 1,671 connections between 540 functions. The map found 1,630 (97.5%) as certain and 19 as possible, and 22 were missing. 5 of the certain connections and 11 of the possible ones were not in the compiler's output. The parser was developed on the same code, so the result may be weaker in other projects. No such comparison has been made for other languages.

### How much text there is to read

Ten questions about SIECode, such as what happens on the Stop button and how a message reaches the model. The map's answers came to 14,000 characters in total, counting the answers to wrongly guessed names. Reading in full the first relevant file for each question would have come to 269,000 characters. The comparison is rough: an agent can read part of a file, and even after the map it reads the places it changes. The saving with a real model was not measured here.

### Smaller models with and without the map

`tests/claude_benchmark.py` asks eight questions about SIECode's source as it was at commit `56911ec`. The right names and lines of every answer were checked against the source. Conditions: only Read, Glob and Grep (*without*), the map as an MCP tool (*offered*), and the map together with an instruction that SIECode adds to the system prompt (*map*). Claude Code 2.1.334, one run per question, totals over eight questions.

| Model and condition | Correct | Tool calls | Tool output, characters | Input tokens | Cost | Time |
| --- | --- | --- | --- | --- | --- | --- |
| Haiku, without | 100% | 53 | 144,000 | 432,000 | $0.027 | 113 s |
| Haiku, offered | 100% | 31 | 64,000 | 243,000 | $0.015 | 76 s |
| Haiku, map and `find` | 100% | 27 | 36,000 | 256,000 | $0.013 | 72 s |
| Sonnet, without | 81% | 28 | 77,000 | 230,000 | $0.273 | 89 s |
| Sonnet, offered | 100% | 17 | 24,000 | 153,000 | $0.164 | 66 s |
| Sonnet, map and `find` | 100% | 15 | 20,000 | 135,000 | $0.141 | 58 s |

The map halved the cost and the tool calls with both models, and input tokens fell by about 40%. Sonnet without the map gave line numbers without function names in two questions. They were not wrong, but the check requires the names. For the smaller models the offered map was enough: they used it without the system prompt instruction.

In the first run, questions without a code name (the Stop button, the model settings) started with an overview and continued with text search. That is why the map got the `find` question. After that, Sonnet answered the settings question with one call instead of four, and the Stop question with four instead of seven. Haiku still goes through the Stop path in about ten calls, because it reads the implementation of stopping. The run also produced two fixes: the map accepts a name preceded by the kind of definition (`method a::B::c`), and test helper functions no longer show up as tests.

### A local model

`tests/local_benchmark.py` runs the same questions, coding tasks and two-session tasks with SIECode's own agent. Model: Qwen3.6-35B-A3B (unsloth UD-Q4_K_M), TurboQuant llama-server, a 178,072-token context, `--reasoning off`, temperature 0.6. SIECode started the server itself with the saved settings. Machine: RTX 3080 Ti 12 GB, Ryzen 9 5900X, 32 GB, Windows 10. The model loaded in 42 seconds and used 11.3 GB of video memory and 12.8 GB of main memory. One run per task, 5 December 2026. Context tokens are the sum of the context of every model call.

The first run exposed three faults, fixed before the second run: the map tool was given the process tool's operations, the local agent's `history_search` searched only the current task, and the prompt gave vague advice about the map. In the second run the prompt names which map question fits which request, and tells the agent to look up the earlier conversation when the user refers to it.

| Condition | Questions correct | Coding solved | Two-session tasks | Tool calls (questions + coding) | Context tokens (questions + coding) | Time (questions + coding) |
| --- | --- | --- | --- | --- | --- | --- |
| Without the map | 86% | 3/6 | 0/3 | 216 | 3,136,000 | 1,119 s |
| Map, first run | 88% | 4/6 | 0/3, 1/3 after the fix | 199 | 2,323,000 | 968 s |
| Map, fixed agent | 88% | 5/6 | 1/3 | 142 | 1,255,000 | 665 s |
| Map, loop guard, indentation tolerance and history without work steps | 86% | 5/6, 5/6, 4/6 | 2/3 | 122-168 | 1,007,000-1,753,000 | 630-869 s |
| Continuing the first session | | | 3/3 | | | |

The fixed agent solved five of the six coding tasks, where three were solved without the map. It read 60% less context and took 41% less time. The `path` question needed one map call, where the first run made 24 calls. In the two-session tasks, every second session now looked up the earlier conversation first and found the requirements. Two of three still failed in the implementation: the model split the name only on underscores, and the `walk` task's implementation did not meet all the rules. The continued session, which still had everything in its context, solved all three. With a local model the history is found, but applying it is weaker than with Claude.

The last row has three coding runs and one run of the questions. The first coding run (5/6) had only the loop guard and the edit hints; the other two also had the indentation tolerance. Three things were fixed at the same time. The agent tells the model when exactly the same call fails a third time, and stops at the fifth. An edit that fits one place apart from indentation is made there: the model had written 18 spaces instead of 17 and tried the same thing five times despite the hint. From the local agent's archive, only the conversation enters the history. Before, a new session read the previous one message by message, tool call by tool call, and did not find what had been agreed before the benchmark's loop guard stopped it. `callers` failed in every run.

#### The same model in Claude Code

Claude Code was run against the same llama-server (`ANTHROPIC_BASE_URL`, one run at a time). The same tasks, the same model and the same machine, so the difference comes from the agent.

| Agent | Questions correct | Tool calls | Coding solved | Two-session tasks |
| --- | --- | --- | --- | --- |
| Claude Code without SIECode | 63% | 87 | 3/6 | 0/3 |
| Claude Code with SIECode's map and history | 89% | 42 | 3/6 | 2/3 |
| Claude Code, the first session continued | | | | 2/3 |
| SIECode's own agent | 86% | 55 | 5/6, 5/6, 4/6 | 2/3 |

The map and history help the local model in Claude Code too: questions answered correctly rose from 63% to 89% with half the calls, and a new session continued the work as well as the continued session. In coding, SIECode's own agent solved more than Claude Code with the same model. So the weakness of the first runs lay more in the agent than in the model. Claude Code's coding and session results are from one run.

No condition solved the `database` question: it asks for 17 functions, and the model listed three of them. It searched the text for `memory::database`, and most calls are written without the module path. Since the text search adds the map's direct users of a code name, the question took one call instead of six and the model listed 12 of 17. It left out the six functions inside `memory.rs` itself, reading the question as calls from other modules. All eight questions went from 86% to 96% correct, with 33 tool calls instead of 55 (one run). Without the loop guard, one two-session task in the first run went on for 37 minutes and 193 calls, because the broken `history_get` failed 40 times. In the second run the guard stopped two runs: one read the same file eight times, the other tried the same failing edit five times.

### Context size and memory for a local model

The largest context of any model call, from the local agent's run logs (`context N tokens`), over every run in the table above:

| Task | Without the map | With the map, largest of all runs |
| --- | --- | --- |
| Questions | 13,000 tokens | 18,000 tokens |
| Coding | 68,000 tokens | 34,000 tokens |
| Two-session tasks | 105,000 tokens | 37,000 tokens |

Questions are short either way, and the map's answers made them a little longer. In the longer tasks the map replaced most of the file reading.

llama-server reserves memory for the largest context it allows. The same model and arguments as `local_model::start_server`, with the user's settings (`--fit on`, 8-bit keys, `turbo3` values), started once with 178,072 tokens of context and once with 49,152, each followed by the same 7,800-token prompt and a 300-token answer; two runs each, 5 December 2026, RTX 3080 Ti 12 GB:

| Context | GPU context buffer | GPU work buffers | Expert layers left in system memory | Reading the prompt | Answering |
| --- | --- | --- | --- | --- | --- |
| 178,072 tokens | 1,327 MiB | 723 MiB | 27 of 41 | 702-752 tokens/s | 31.9-32.9 tokens/s |
| 49,152 tokens | 411 MiB | 451 MiB | 24 of 41 | 824-834 tokens/s | 34.0-35.5 tokens/s |

`--fit` filled the freed 1.2 GiB with three more layers of the model's experts. Qwen3.6-35B-A3B keeps full attention in only some of its layers, so its context is small for its size. For a dense model with ordinary attention the context is much larger: 64 layers with 8 key-value heads of 128 dimensions and an 8-bit cache (34 bytes per 32 values) take 136 KiB per token, 13.6 GiB for 105,000 tokens and 4.9 GiB for 37,000. That is calculated, not measured.

### Codex

The same three benchmarks in Codex (codex-cli 0.167.1) with GPT-6-Luna, OpenAI's small fast model, and GPT-6.1-Sol, the model the user works with. A model named `gpt-...` runs through `tests/codex_agent.py`: the same prompts and checks, except that Codex reads files with shell commands, so it is told not to build, run or test instead of having no commands. Questions run read-only, code changes in a sandbox that can write the copy. Codex memories are off for these runs. The map is attached as SIECode attaches it (`Agent::attach_map`), with the instruction as `developer_instructions`. 5 December 2026, one run each, two at a time. Codex runs on the ChatGPT plan's allowance, so there is no cost per run.

| Model and condition | Questions correct | Question tool calls | Code changes solved | Coding tool calls | Second sessions solved | Second-session tool calls |
| --- | --- | --- | --- | --- | --- | --- |
| GPT-6-Luna, without | 62% | 21 | 5/6 | 33 | 0/3 | 12 |
| GPT-6-Luna, map and history | 96% | 30 | 5/6 | 54 | 2/3 | 24 |
| GPT-6-Luna, first session resumed | | | | | 1/3 | 8 |
| GPT-6.1-Sol, without | 86% | 22 | 5/6 | 40 | 0/3 | 9 |
| GPT-6.1-Sol, map and history | 96% | 32 | 6/6 | 87 | 3/3 | 62 |
| GPT-6.1-Sol, first session resumed | | | | | 3/3 | 11 |

In a first try without the instruction, Codex answered with `rg` alone and never asked the map, though the tool was offered; told to use it, GPT-6-Luna listed all 17 callers of `memory::database` in one call. Codex does not pass an MCP server's instructions to its model, so SIECode now gives them as `developer_instructions`.

Without the map, Codex answered quickly from little reading: GPT-6-Luna missed names and lines in four questions. With the map both models answered 96%. Unlike Claude, Codex used the map alongside its shell searches rather than instead of them, so it made more tool calls and read more input, not less. The gain is correct answers and finished work. In the coding tasks GPT-6.1-Sol also solved `callers` with the map; both models missed one task in each condition otherwise.

In the two-session tasks a fresh Codex session without SIECode solved nothing. With SIECode, which now reads Codex's own session files, GPT-6.1-Sol solved all three, as many as resuming the first session, and GPT-6-Luna solved two, one more than resuming. The fresh sessions looked up the earlier conversation and read the code more than a resumed session needs to, so they made more calls.

### A long job stopped by a usage limit

`tests/continuation_benchmark.py` gives one request with five changes: two map operations, a rule for their empty answers, two rules for `project_search::walk` and a bug fix. The first session works with SIECode and commands until it is stopped after 20 tool steps, as a usage limit stops it. Then the job is continued with only "The work in this project was stopped by a usage limit before it was finished. Continue where it stopped and finish the job": in a fresh session without SIECode (*plain*), in a fresh session with SIECode (*SIECode*), and by resuming the stopped session (*resume*). A hidden test for each change counts the changes done. 12 December 2026, Claude Code 2.1.346 and codex-cli 0.167.1, two runs each, totals of the continuations:

| Model and condition | Changes done | Project tests pass | Tool calls | Input tokens | Cost | Time |
| --- | --- | --- | --- | --- | --- | --- |
| Sonnet, plain | 2/10 | 2/2 | 43 | 913,000 | $0.80 | 553 s |
| Sonnet, SIECode | 10/10 | 2/2 | 96 | 1,298,000 | $0.95 | 299 s |
| Sonnet, resume | 10/10 | 2/2 | 62 | 1,523,000 | $0.63 | 529 s |
| GPT-6.1-Sol, plain | 5/10 | 2/2 | 51 | 2,373,000 | | 610 s |
| GPT-6.1-Sol, SIECode | 10/10 | 2/2 | 128 | 3,133,000 | | 727 s |
| GPT-6.1-Sol, resume | 10/10 | 2/2 | 117 | 4,027,000 | | 871 s |

When stopped, Sonnet's first sessions had finished none of the changes and GPT-6.1-Sol's one or two. Without SIECode a fresh session lost the job: it could see only the bug, fixed it and stopped. With SIECode a fresh session found the request and what had been done in the earlier session and finished every change, as resuming did. It read 15% (Sonnet) and 22% (GPT-6.1-Sol) fewer tokens than resuming and took less time. Sonnet's cost was still higher, because a resumed session reads its old conversation from Claude's prompt cache at a tenth of the price.

Every fresh session with SIECode began with `history` and `message`, which found the request and the work of the stopped session. Experience records of earlier tasks, which `find` showed in a trial build, came only later in these sessions, and no comparison showed that they helped, so they were left out.

The same job with SIECode's own agent and the local model, through `siecode ask` (Qwen3.6-35B-A3B, 12 December 2026, two runs), compared the trial build with SIECode as it was before it. The trial build also kept the local agent's tool calls in the history. Its continuations read the history a message at a time and used 8.3 million context tokens against 3.7 million, without a clear difference in the changes done: four of five against three in the first run, none in the second. In the second run both were stopped by the benchmark's loop guard, because the agent repeated a command that the rules saved for the run did not allow. The local agent's history therefore still keeps only what was said.

### A later, different task in the same project

`tests/learning_benchmark.py` gives each of three tasks two requests. A first session does the first with SIECode. A second session then gets a different request that needs what the first found out or was told, without any mention of it: a second map operation after `callers`, another symptom of a bug whose cause the first session explained, and a change to the Python index after a fix in it. Both sessions work as in real use, with commands; in these runs, though, Claude Code had no shell tool, because on Windows it is called PowerShell and the benchmark offered only Bash. The second session runs on the same code without SIECode (*plain*), with SIECode but no memory (*map*), and with what the first session left (*memory*): its facts and its session, which a trial build also showed in `find` as experience records. 12 December 2026, Claude Code 2.1.346 and codex-cli 0.167.1, two runs of each task, totals of the second sessions:

| Model and condition | Solved | Tool calls | Input tokens | Cost | Time |
| --- | --- | --- | --- | --- | --- |
| Sonnet, plain | 5/6 | 96 | 1,110,000 | $1.35 | 222 s |
| Sonnet, map | 6/6 | 90 | 783,000 | $0.93 | 183 s |
| Sonnet, memory | 6/6 | 94 | 981,000 | $0.85 | 191 s |
| GPT-6.1-Sol, plain | 6/6 | 112 | 5,142,000 | | 1,349 s |
| GPT-6.1-Sol, map | 6/6 | 135 | 4,562,000 | | 1,281 s |
| GPT-6.1-Sol, memory | 6/6 | 137 | 4,384,000 | | 1,195 s |

With memory, Sonnet cost 37% less than plain and 8% less than the map alone; GPT-6.1-Sol read 15% fewer tokens than plain and 4% fewer than the map alone. Every first session of GPT-6.1-Sol kept a fact with `learn`, but Sonnet's did so only in the map task. The second sessions found the facts in their first `find` and kept the facts current: they forgot a fact that their own change made wrong and learned the corrected one. The tasks were still within reach of both models without memory, so quality hardly differed, and the rule given only in the first request was followed in every condition, because the first session's code showed it. The runs vary a lot: the same condition took 753,000 and 1,329,000 tokens in two runs. In these runs `find` listed at most 10 definitions and 12 source lines. The limits went back to 15 and 25 afterwards, because no run had shown that the shorter answers saved anything, and a place left out costs the agent another search.

In a first run, a strong model taught a weaker one in the same way. Claude Opus kept a fact in each task and Claude Haiku found it in its first call, while GPT-6.1-Sol kept none, so GPT-6-Luna read the first session's raw messages and used more tokens than with the map alone. That led to the trial of experience records, which need no agent to write anything; they were not kept, because no run showed that they helped.

### Continuing work in a new session

`tests/claude_session_benchmark.py` splits three tasks over two sessions. In the first session the user gives requirements or a bug report and asks for only part of the work. The second session gets only a request to continue, such as "Make the fix we discussed last time". The information needed was said only in the first session, not in the code. Conditions for the second session: a new session without SIECode, a new session with SIECode's map and conversation history, and continuing the first session (`--resume`), where everything is still in the context. Each pair works in its own copy, and the result is checked with a hidden test and the whole test suite. One run each; the figures are totals of the second session over three tasks.

| Model and condition | Solved | Tool calls | Input tokens | Cost | Time |
| --- | --- | --- | --- | --- | --- |
| Haiku, new session | 0/3 | 32 | 353,000 | $0.026 | 82 s |
| Haiku, new session with SIECode | 3/3 | 22 | 270,000 | $0.020 | 74 s |
| Haiku, continued session | 3/3 | 14 | 311,000 | $0.027 | 78 s |
| Sonnet, new session | 0/3 | 14 | 140,000 | $0.135 | 38 s |
| Sonnet, new session with SIECode | 3/3 | 22 | 187,000 | $0.189 | 57 s |
| Sonnet, continued session | 3/3 | 10 | 126,000 | $0.274 | 38 s |

Without history, two of three tasks ended with a question about what the user meant, and in the third the model did only part of the requirements. Haiku's solution also did not compile. With SIECode, every session started by asking `history` and read the messages it needed exactly (`message`), and every one solved its task. The cost was lower than with the continued session, because the old conversation was not read again in full. This shows that a new session can be started before a long context weakens quality, without losing earlier work.

The first history read of this project's 48 MB session file took 0.7 s, and after that a question took 0.2 s. The memory database grew by 5 MB.

### Coding tasks with and without the map

`tests/claude_coding_benchmark.py` gives six real tasks in a fresh copy of this repository (commit `38529a9`; the Python prototype, which is not published, comes from a copy saved with the benchmark data): renaming a function, changing a callback's type through every caller, a new map operation, a Python parameter carried through to the server, and two bugs described by their symptoms, one in Rust and one in Python. The agent may only read and edit. Then a hidden test is added to the copy, and for the Rust tasks the whole test suite runs. The Python task passes when the hidden test passes and the number of the prototype's already failing tests (13) does not grow. One run each.

| Model and condition | Solved | Tool calls | Tool output, characters | Input tokens | Cost | Time |
| --- | --- | --- | --- | --- | --- | --- |
| Haiku, without | 5/6 | 52 | 175,000 | 646,000 | $0.039 | 141 s |
| Haiku, map | 6/6 | 68 | 101,000 | 667,000 | $0.037 | 153 s |
| Sonnet, without | 6/6 | 49 | 71,000 | 322,000 | $0.395 | 124 s |
| Sonnet, map | 6/6 | 45 | 67,000 | 306,000 | $0.389 | 118 s |

In the editing tasks the map hardly changed the cost. The tasks named the code to change, so text search found it as fast, and Claude Code requires reading a file before editing it. Both conditions read files by line ranges rather than whole. The cost depends mostly on the number of turns, because every tool call reads the conversation again. The map cut Haiku's tool output by 42%, and with the map Haiku solved every task. Without the map its `callers` implementation broke an existing test. A difference in one run does not yet prove better reliability.

### Claude Code with and without the map

Claude Code 2.1.334, plan mode, with Read, Glob and Grep as tools and the map through MCP. One run each, so the results are indicative.

| Question | Without the map | Map and an instruction in the system prompt |
| --- | --- | --- |
| What must change if `project_search::walk` also returns the file size? | 14 tool calls, 30,700 characters of tool output, $0.23, 38 s | 4 calls, 8,600 characters, $0.09, 18 s |
| What happens when the user presses Stop? | 7 calls, 15,200 characters, $0.14 | 10 calls, 21,900 characters, $0.20 |

In the change question, both answers named the same four places to change. The answer without the map also had a few side remarks. The Stop question starts from a word that is not a name in the code. Claude asked the map only for an overview and found the rest with text search. So the map helps when a question concerns named code, but it does not replace text search. Without the system prompt instruction, Claude did not use the map at all, and the cost was the same as without the map.
