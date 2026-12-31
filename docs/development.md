# Development and checks

## Before a change

Find the current owner in the [architecture](architecture.md). Use `rg` to find the implementation, its callers and the tests for the feature. When porting, also check the [Python counterpart](migration.md). Compare the same use cases, storage formats and error cases before you merge implementations.

## During a change

- Use the existing data types, errors and service boundaries when their meaning fits the use case.
- If two callers need the same rule, implement the rule in the owner of that state and call it from both. Code that looks the same can belong to different modules if it implements a different rule.
- If a compatibility adapter is needed, keep it close to the interface whose old format it reads. Record why compatibility is needed and when the adapter can be removed.
- Do not call egui `Context` or `Response` methods inside `data_mut`, `memory_mut` or `input` closures. The context lock then freezes the window.
- Add a test when the current suite does not cover a concrete regression. Use the feature's normal startup or call path. For storage changes, also check old data and the state after an interruption.

## Windows and Linux

The same code runs everywhere. What calls an operating system belongs in `src/platform`, with the same function for each system. Do not mark other code with `cfg(windows)`. A test runs on every system, with another command where the shells differ. `.github/workflows/check.yml` formats, lints and tests on both.

With bash 5.3 before 5.3.20, as in Ubuntu 26.04, `the_typed_text_is_known_also_in_a_new_width` fails: see the [known gaps](CURRENT/HANDOFF.md#known-gaps).

## Before handing over

The Rust build links SQLite statically. Install a C compiler that fits the Rust target and make sure it is on PATH. The Windows GNU target needs GCC from MinGW-w64. For the MSVC target, use the Visual C++ Build Tools environment.

Windows builds also embed the application icon. MSVC uses the Windows SDK resource compiler (`rc.exe`). MinGW uses `windres`, which you can override with `WINDRES`. Both window and executable icons are generated from `assets/siecode-mascot.svg`. The window's shaders are compiled with `d3dcompiler_47.dll`, which every Windows has, so the program for Windows is built on Windows.

```powershell
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
python tests/local_model_smoke.py
python tests/model_server_smoke.py   # Linux
python tests/keyring_smoke.py        # Linux
python tests/legacy_review_smoke.py
python tests/find_benchmark.py
python tests/knowledge_checks.py
python tests/impact_benchmark.py
python tests/left_behind_benchmark.py selftest
```

After a change to the ranking of `find`, also run `python tests/find_commit_benchmark.py` with the
program from before the change and the new one.

The map checks run on temporary copies. See [performance](performance.md) for comparing
two builds against the same project. Keep replay output local because it can contain source
and saved project notes.

When the parser or the way the map follows names changes, compare its connections with a compiler's before and after. `python tests/map_accuracy.py` does it for Rust, and `python tests/csharp_accuracy.py PROJECT --only src/` for a C# project in Git. The second needs the .NET 10 SDK, downloads nothing, and takes the libraries of the project's packages from `--references FOLDER`; `-v` shows examples of each difference. Run it on a copy, as the map writes its index into the project. Keep the output local when the project is private.

The Windows smoke test for the local model uses Python as a test server. It checks the Rust release binary's streaming, continuing a conversation, an error response, reading, editing and reverting a large file, blocked commands, and reading an old SQLite archive. It says nothing about the quality of a real model.

Check the use case of the changed feature on Windows, and on Linux when it touches `src/platform`. An agent startup test can check the program path and arguments with a test process. Actually continuing a conversation, the permission prompt and interruption are checked with that agent's own CLI. See the port's acceptance evidence in the [migration table](migration.md). In the results, say what you ran and what was left unverified.

## Benchmarks with a real model

`tests/local_benchmark.py` runs the same questions, coding tasks and two-session tasks as the Claude Code benchmarks, without the map (`SIECODE_NO_MAP=1`) and with it, and checks the results with hidden tests. The model follows SIECode's saved settings, and the script starts it with `siecode model`.

- A loop guard stops a run that gets the same error eight times or goes past 120 calls or 20 minutes. A stopped run counts as failed, with its reason. The guard does not count repeats of the same call, because a progress line shows only the file: reading different lines of one file would look like a repeat. The agent has [a guard of its own](architecture.md#its-loop), so this one only stops runs that get past it.
- **The same model in Claude Code:** set `ANTHROPIC_BASE_URL` to the llama-server address, give the model's name, and run one at a time (`BENCH_WORKERS=1`). That measures the same model with two agents.
- **Codex:** a model named `gpt-...` runs the Claude Code benchmarks in Codex instead, through `tests/codex_agent.py`, with your Codex login and with Codex memories off. Its two-session runs keep their first session, so they appear in your Codex session list.
- The benchmark copies share one Cargo build folder, so verification updates the times of a copy's source files before testing. Otherwise Cargo could reuse another copy's test binary.
- `tests/readme_charts.py` draws the README's charts from the numbers in it, into `docs/images`. Update them there when the results change.

## Packaging a release

`python tests/package_release.py` builds the downloadable Windows program with the C runtime built in, so it runs without the Visual C++ runtime installed, and packs it into `target/package` with `LICENSE`, the README and `THIRD_PARTY_LICENSES.txt`. Attach the zip to a GitHub release named after the version in `Cargo.toml`.

On Linux the same script packs a `tar.gz` with the menu entry, the icon and `install.sh` from `assets/linux`. **The program needs a glibc at least as new as the one it was built with**, and the script says which. A package built on a new system, such as Arch, does not start on an older one. The workflow [package](../.github/workflows/package.yml), started by hand on GitHub, builds both packages, Linux on Ubuntu 22.04, and keeps them with its run without publishing them.

People install on Linux with [`install.sh`](../assets/linux/install.sh) straight from `main`, so a change to it reaches them when it is pushed, without a release. Through a pipe it gets the newest release and runs the `install.sh` in that package. It finds the package by the end of its name, `-linux-x64.tar.gz`, so **keep that name, and attach the package to every release**.

`tests/third_party.py` writes the last file: the licenses of the font, of Rust's own library and of every library compiled into the program, each once, after the works it covers and their copyright notices. These licenses require their notices to travel with the program. It takes them from Cargo's sources, one license where a library offers a choice, and the standard text with the package's authors where a library names its license but ships no file. Packing stops when a library has no license to pass on or isn't in the [list of libraries](libraries.md).

Run on its own, the script also asks osv.dev for known security problems. Do that before every release.
