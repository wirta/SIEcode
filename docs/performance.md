# Measuring performance

Measure the differences a user notices with a release build of the native Rust application and with the Python prototype on the same Windows machine. Use the same project snapshot and record the number and size of its files. Compare the same action, and keep the model in the same state in both runs.

| Metric | Measurement |
| --- | --- |
| Startup | From process start until the first view accepts input. Report cold and warm starts separately. |
| Memory | The application's working set when idle, and its peak while opening a project and searching. Report child processes' working sets separately. |
| Large-project response | Time to open the project, to the first search result and to a repeated search. Keep the query and the project state the same, and record whether an index was used. |
| Agent response | Time from a request to the first event and to the first visible answer. Separate the application's processing from the model's response. |

Record the test machine, versions, method, number of repeats, and the median and a measure of spread when the sample allows it. Compare before and after when a change touches a critical path. If a result gets worse, find the cause of the cost and record why the trade-off was accepted.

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
