# Sitta

A local-first agentic development environment for working with GPT, Claude, and Gemini.

Sitta is being designed to let you focus on the task while your chosen models plan, implement, and verify the work.

## Status

Sitta has a macOS desktop foundation with persistent tasks and a local mock provider for testing cancellation, quota policy, and fallback. The current UI is temporary. Production provider adapters and project editing are not yet connected; Claude account validation is pending. A separate small Codex-to-Gemini subscription experiment passed.

## Development documents

- [Run and test the desktop foundation](apps/desktop/README.md)

- [Product agreements](docs/product-contract.md)
- [Implementation plan](docs/implementation-plan.md)
- [Provider integration findings](docs/integration-notes.md)
- [Reproducible subscription probe](tools/probes/README.md)
- [Contributing and writing changes](CONTRIBUTING.md)

## Planned direction

- A macOS-first desktop workspace for AI-driven software development.
- Configurable orchestrator, role-specific models, and explicit fallback models.
- Subscription-based access where supported, with optional, separately budgeted API use.
- Account-wide usage awareness and user-defined limits, subject to provider capabilities.
- Independent verification, isolated changes, and review before applying work.
- A compact interface with light and dark themes.

## Name

Sitta takes its name from the nuthatch genus: a small, agile bird.

## License

A license has not yet been selected.
