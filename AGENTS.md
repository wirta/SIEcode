# SIECode

Develop SIECode as a native Rust application. The [documentation index](docs/README.md) points to the instructions that matter for a change.

1. Read the [architecture](docs/architecture.md) and find the current implementations, callers and tests before a change. Search both by the feature's name and by the name of the data or interface it handles.
2. Give each function one owning module. Extend the existing implementation. If you replace it, move its callers and remove the old production path in the same change, when compatibility allows.
3. Keep presentation and input handling in the user interface. Let the owners of the project, storage, permissions and agents decide about their own state. Keep the meaning of errors, interruption and retries across module boundaries.
4. Write it in SIECode itself. Never add a library, or a feature that brings new packages, without the user's yes: see [libraries](docs/libraries.md). Prefer direct calls and clear types, and justify a parallel implementation or a new abstraction by the concrete need it solves.
5. When needed, update the [migration table](docs/migration.md) and the architecture's [owners](docs/architecture.md#owners). Check the implementation against the [development guide](docs/development.md). Use the [measurement guide](docs/performance.md) when a change affects startup, memory, indexing or interface response.

`SIECodePythonProto/` is the functional reference. It is kept only on the developer's machine, not in the repository (see `.gitignore`). If it is present, work in that folder also follows its own `AGENTS.md`.
