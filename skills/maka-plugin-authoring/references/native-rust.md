# Native Rust Plugins

A native Host plugin is compiled directly into the Maka Host executable and selected by a package manifest via `implementation: { kind: "native", implementation: "<id>" }`.

## Anatomy of a Native Host Plugin

Keep the implementation identifier, configuration schema, and service contracts together in a `NativeDefinition::new(...)` constructor. Register that definition in `tools/schema/src/lib.rs` so schema generation exports it to TypeScript as `sdk.nativeImplementations.<name>` (the generator does not auto-discover definitions). `package.ts` then reuses it without duplicating schemas.

```rust
// 1. Define the contract and config schema once (typically in `plugins/<name>/api`).
pub const IMPLEMENTATION: &str = "example.service";
pub const EXPORT: &str = "service";

pub fn native() -> NativeDefinition {
    NativeDefinition::new(IMPLEMENTATION, configuration_schema(), [(EXPORT, contract())])
}

// 2. Implement and register the factory (in `plugins/<name>/native`).
pub fn provide(registry: &mut NativeRegistry) -> Result<(), String> {
    registry.insert(
        IMPLEMENTATION.into(),
        Arc::new(|context, configuration| Box::pin(activate(context, configuration))),
    )
}

async fn activate(context: NativeContext, configuration: Value) -> NativeActivation {
    // Acquire resources, validate persistence, and return NativeActivation directly.
    // On failure, pass `Err(...)` in `exports` while still returning a `NativeOwner`
    // that closes any partially acquired resources.
    NativeActivation {
        exports: Ok(build_exports(context, configuration)),
        owner: build_owner(),
    }
}
```

3. Register the `NativeDefinition` in `tools/schema/src/lib.rs` (and run `npm --workspace @maka-agent/plugin-sdk run schema:generate`), select the provider in `products/maka/native`, reference `sdk.nativeImplementations.<name>` in your plugin's `package.ts`, and wire an instance + its `bindings` in the deployment composition.

For full working examples in this repository, inspect `plugins/skills/native` and `plugins/workspace/workspace-web/native`.

## Activation, Persistence, and Cleanup

- A factory receives `NativeContext` (activation identity, selected package, captured `NativeServices` imports, and optional persistence) plus validated configuration.
- Return a `NativeActivation` with validated exports and a `NativeOwner` whose `close()` physically tears down all acquired resources — including partial resources acquired before a failed initialization.
- Durable state is owned by `(Root, deployment, instance)`. Package upgrades or new activation epochs do not create a new state owner. If your service requires persistence, explicitly reject an ephemeral context.
- Retain Call resource tickets until native I/O and background workers physically finish. `NativeOwner::close` must report physical settlement; dropping a receiver or signalling cancellation is not enough, and cleanup failures must remain visible to the owner independently of the business result.

## Handlers, Atomic Commits, and `ProviderJournal`

- Handlers return `HandlerResult`, keeping definite JSON/business failures distinct from unknown outcomes (e.g., lost worker or owner). Use the request's original `Context.scope()` and attachments.
- **Same-Root pure data updates**: Prepare a typed domain statement through the original `DataWriter` and return `context.complete_change(value, change)` (for an existing `DataChange`) or `HandlerValue::Commit` via `context.prepare_statement`.
  - These calls only seal the change — the Host validates your output and commits the SQL statement together with the original provider receipt in one writer transaction.
  - Never execute SQL before returning JSON, open a sidecar database/transaction, or mix network/file/subprocess effects into a `DataWriter` statement.
- **Reconciliation**: Obtain the real `ProviderJournal` bound to `(Root, deployment, instance, implementation)` (never construct one from a serialized reference). Parse the original job/receipt protocol version explicitly, report unsupported evidence as blocked, and never invoke a fresh handler to guess an uncertain past effect.

## Calling Other Services via `NativeServices`

`NativeServices` dispatches calls through the instance's captured composition `imports` — internal calls within the same deployment are authorized by committed composition `bindings`, while public identity fields are observations, not grants.

Declare an `execution_basis` only when immutable facts fully guarantee equivalent execution semantics across restarts; otherwise keep activation-specific identity.

## Native NSH UI Components

Custom Rust NSH elements register through `nsh_core::element::Registry` and are supplied via the workbench's `EngineConfig.ui_sets`. Keep native handles and resource lifetimes with the owning backend. Shared NSH components work across terminal and desktop backends; platform-native leaves require matching backend implementations. Because dynamically installed JS UI modules can only use already-registered Rust components, adding a new Rust element requires rebuilding the Maka executable.
