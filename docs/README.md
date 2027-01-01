# SIECode developer documentation

The working instructions shared by all agents are in [AGENTS.md](../AGENTS.md) at the root. [CLAUDE.md](../CLAUDE.md) brings them into Claude Code from that single source.

| Document | When to open it |
| --- | --- |
| [Handoff](CURRENT/HANDOFF.md) | When you continue the work: what the latest version brought, what is not verified, known gaps and what comes next |
| [Upcoming features](upcoming.md) | When you start a feature that the user has asked for, or plan what comes next |
| [Architecture](architecture.md) | Before you change a module boundary, add an owner or look for an implementation to reuse |
| [Development and checks](development.md) | When you make a code change or verify it before handing it over |
| [Libraries](libraries.md) | Before you add, update or remove a library: what is in the program, and why |
| [Rust port](migration.md) | When you compare Rust behaviour with the Python prototype or port a feature |
| [Performance](performance.md) | When you change startup, memory use or a common use case in large projects |

Update only the information that changed, in the document that owns it. Link to it from other documents. Commands for users are in the [project README](../README.md).
