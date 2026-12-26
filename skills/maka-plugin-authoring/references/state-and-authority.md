# State, Authority, and Settlement

## Identity and Ownership

- **Package revision** (`{ id, revision }`): identifies immutable bytes.
- **Instance UUID** (`key`): identifies the durable state owner within a Root and deployment.
- **Configuration revision**, **activation epoch**, and **invocation**: identify runtime changes without changing state ownership.

Always preserve an instance's UUID when upgrading its package or editing its configuration. Durable business state belongs in the owning Host service, not in a duplicate UI cache.

## Authorization Model

**Within the same deployment, service-to-service calls are authorized by committed composition `bindings`; external Client and Peer entrypoints are authorized by each endpoint's `grant` (`{ methods, recovery }`).**

- Recovery keeps its own grant and exact persisted owner.
- A package manifest or service catalog describes an interface; it never overrides the live deployment's committed bindings or endpoint `grant` declarations.
- UI modules run as trusted code in the shared NSH client VM. Their `application.ui.imports` and instance bindings route business calls cleanly through `context.application` and `context.services` while retaining the real client session and original receipts.

## JavaScript Host I/O and Persisted State

JavaScript Host entries have no ambient Node globals (`fs`, `http`, `child_process`). Instead, they perform I/O in two sanctioned ways:

1. **Built-in Host-managed `invoke` primitives**: `stateRead`, `stateScan`, `stateWrite`, `completeState`, `fetch`, `webSocketConnect`/`Send`/`Recv`/`Close`, and `processSpawn`/`Write`/`Read`/`Kill`.
2. **Declared composition `imports`**: calling other Host services via `call`, `mutate`, `beginMutation`, and `subscribe`.

### When to use `stateWrite` vs. `completeState`

- **Use `host.invoke({ operation: 'stateWrite', ... })`** for straightforward instance key-value updates (background sync loops, caches, or non-transactional writes outside a receipt-tracked mutation).
- **Use `context.invoke({ operation: 'completeState', mutations, value })`** inside a mutation handler when your state changes and the mutation's provider receipt must commit **atomically in one Root transaction**:

```ts
const current = await context.invoke({ operation: 'stateRead', key: 'counter' });
const prev =
  current?.data.kind === 'present' && typeof current.data.value === 'number'
    ? current.data.value
    : 0;
const next = prev + 1;

return await context.invoke({
  operation: 'completeState',
  mutations: [
    {
      key: 'counter',
      expectedRevision: current?.revision ?? null,
      data: { kind: 'present', value: next },
    },
  ],
  value: { count: next },
});
```

Rules for `completeState`:

- `completeState` seals a write plan; it does not commit until your handler returns that exact same `value` with **no further Host requests**.
- If the handler throws, returns a different value, or loses its VM, nothing is committed.
- Compare key revisions (`expectedRevision`) for optimistic concurrency; deleted keys retain revisions.

## Mutation Receipts and Recovery

`mutate` returns an `OperationReply` directly, while `beginMutation` returns `{ mutationId }` and delivers `OperationReply` in `mutationNext`'s `{ kind: 'finished', reply }` event. Each `OperationReply` carries a `reference` and `receipt`:

- Only `receipt.kind === "recorded"` represents a durable journal outcome.
- Inspect `outcome` and `cleanup` **independently**:
  - `outcome.kind === "returned"` has `result.kind === "success"` (`value`) or `result.kind === "failure"` (`diagnostic`). A returned failure is a known handler result, not proof that zero side effects happened.
  - Known business outcome does not prove physical cleanup finished, and confirmed cleanup does not make an unknown outcome known.
- **Never replay a mutation after an unknown result.** Reconnect and recover using the exact original `reference` (never synthesize a new one from current import bindings).
  - `not_recorded` means no provider receipt was found — it does **not** prove execution was prevented. Only the original provider's fenced `not_executed` proof establishes non-execution.
  - A definite result cannot be overwritten by a retry or a manual risk decision.

### Caller `recovery` payload and `lookupIntent`

- Host `mutate` / `beginMutation` calls accept an optional opaque caller-owned `recovery` object. Freeze the exact final input and readable immutable content references before admission (incoming attachment slot names are not durable resource grants; if a resource cannot be safely reacquired, record that and block recovery instead of guessing).
- JSON integers in recorded intents must be exactly representable in JavaScript, and the entire recorded caller intent must fit within the 1 MiB intent-page budget.
- If the reply was lost before you received `OperationReply.reference`, call `lookupIntent` with the original `operationId`. It returns the recorded intent and original reference, or `null` only after an authorized successful lookup (errors or missing storage are not proofs of absence).

## UI State, Reloads, and Cancellation

- Each UI instance's `UiActivation` owns its controllers and `prepareReload()` handoff; unmounting a view keeps activation state alive. Before reloading the shared VM, Maka calls `prepareReload()` and passes the returned JSON to the matching instance/package via `context.restored`.
- Register UI timers and subscriptions with `nsh.cleanup`.
- Track unresolved UI mutations via `context.operations.pending()` and `context.operations.recover(id)`; `abandon(id)` only fences an attempt that never prepared.
- Cancellation asks work to stop — a dropped observer or closed stage/view does not prove native I/O or child processes have physically exited. Native providers must hold their Call resource ticket until physical completion and surface cleanup errors to the owner.
