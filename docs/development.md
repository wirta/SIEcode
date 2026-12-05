# Development and checks

## Before a change

Find the current owner in the [architecture](architecture.md). Use `rg` to find the implementation, its callers and the tests for the feature. When porting, also check the [Python counterpart](migration.md). Compare the same use cases, storage formats and error cases before you merge implementations.

## During a change

- Use the existing data types, errors and service boundaries when their meaning fits the use case.
- If two callers need the same rule, implement the rule in the owner of that state and call it from both. Code that looks the same can belong to different modules if it implements a different rule.
- If a compatibility adapter is needed, keep it close to the interface whose old format it reads. Record why compatibility is needed and when the adapter can be removed.
- Add a test when the current suite does not cover a concrete regression. Use the feature's normal startup or call path. For storage changes, also check old data and the state after an interruption.

## Before handing over

The Rust build links SQLite statically. Install a C compiler that fits the Rust target and make sure it is on PATH. The Windows GNU target needs GCC from MinGW-w64. For the MSVC target, use the Visual C++ Build Tools environment.

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
python tests/local_model_smoke.py
python tests/legacy_review_smoke.py
```

The Windows smoke test for the local model uses Python as a test server. It checks the Rust release binary's streaming, continuing a conversation, an error response, reading, editing and reverting a large file, blocked commands, and reading an old SQLite archive. It says nothing about the quality of a real model.

`tests/local_benchmark.py` measures a real model. It runs the same questions, coding tasks and two-session tasks as the Claude Code benchmarks, without the map (`SIECODE_NO_MAP=1`) and with it, and checks the results with hidden tests. The model follows SIECode's saved settings, and the script starts it with `siecode model`. A loop guard stops a run that gets the same error eight times or goes past 120 calls or 20 minutes. It does not count repeats of the same call, because a progress line shows only the file: reading different lines of one file would look like a repeat. A stopped run counts as failed, with its reason. The agent has its own guard (see the architecture), so the benchmark's guard only stops runs that get past it. The same Claude Code benchmarks can run against a local model: set `ANTHROPIC_BASE_URL` to the llama-server address, give the model's name, and run one at a time (`BENCH_WORKERS=1`). That measures the same model with two agents. A model named `gpt-...` runs the Claude Code benchmarks in Codex instead, through `tests/codex_agent.py`, with your Codex login and with Codex memories off. Its two-session runs keep their first session, so they appear in your Codex session list. The benchmark copies share one Cargo build folder, so verification updates the times of a copy's source files before testing. Otherwise Cargo could reuse another copy's test binary. The README's charts are drawn by `tests/readme_charts.py` from the numbers in it, into `docs/images`; update them there when the results change.

Do not call egui `Context` or `Response` methods inside `data_mut`, `memory_mut` or `input` closures. The context lock then freezes the window.

Check the use case of the changed feature on Windows. An agent startup test can check the program path and arguments with a test process. Actually continuing a conversation, the permission prompt and interruption are checked with that agent's own CLI. See the port's acceptance evidence in the [migration table](migration.md). In the results, say what you ran and what was left unverified.
