# Models and Agent Execution

## Ownership Boundaries

- **Agent service**: Owns sessions, message admission, active runs, queued messages, and each run's original execution basis.
- **Settings service**: Owns provider connections, credentials, and model configuration. Model selection references an observed connection revision, model identity, and supported thinking level.

UI and Host plugins should read and mutate these through their generated contracts (`references/sdk/contracts/`) and configuration schemas (`references/sdk/configurations.ts`) rather than duplicating session or connection state.

## What Is (and Isn't) in the JS SDK

The JavaScript plugin SDK does **not** currently expose a `models.register` API, a custom executor-session factory, or a global model-interception hook.

To add or modify model providers or Agent execution paths, build a native Rust integration in the owning runtime:

- Agent runtime: `plugins/agent/native/src/model.rs`, `plugins/agent/native/src/owner.rs`, `plugins/agent/native/src/tools.rs`
- Provider connections & credentials: `plugins/settings/native` and the underlying provider crates

## Invariants for Execution Changes

- **Preserve admission facts**: Queued messages must retain their original source, requested model, and configuration revision. Do not assume opaque tool or provider activations remain equivalent after a restart.
- **No silent fallback**: If the original model, workspace, or authority changes or becomes unavailable, surface that clearly instead of silently substituting another model or permission scope.
- **Test the real boundary**: Verify actual outgoing provider requests and durable records, not just UI selector state.
