# Host Services and Agent Tools

## JavaScript Host Entry Lifecycle

A JavaScript Host entry exports `activate(configuration, host)` and optional `close()`. For each export declared in `maka.extension.json`, `activate` returns `{ contract, service: ["exportedObject"] }`, where the exported object maps method names to handlers `(input, observation, context)`:

```js
export function activate(configuration, host) {
  return {
    Echo: { contract: ECHO_CONTRACT, service: ['echo'] },
  };
}

export const echo = {
  async echo(input, observation, context) {
    return input;
  },
};

export async function close() {
  // Tear down timers, sockets, or child processes started with `host`.
}
```

- Declare `mode` (`"query"`, `"mutation"`, or `"subscription"`) plus JSON schemas for `input`, `output`, and `resources` on every method. Validate unknown responses before using them.
- Packages with a single Host entry declare `application.host` (selected by `usePackage: "host"`). Packages with multiple Host entries declare `application.hosts.<name>` (selected by `usePackage: { hostEntry: "<name>" }`).

## `host` vs. Per-Request `context`

Both `host` and `context` implement `RequestContext` (`references/sdk/index.ts`), but they have different lifetimes:

- **`host` (activation-scoped)**: Lives from `activate()` until retirement calls `close()`. Use it for background loops, timers (`setTimeout`/`setInterval`), `console`, `crypto.randomUUID()`, `WebAssembly`, Host-managed `fetch`, WebSockets (`webSocketConnect`/`Send`/`Recv`/`Close`), subprocesses (`processSpawn`/`Write`/`Read`/`Kill`), key-value state (`stateRead`/`stateScan`/`stateWrite`), and bound service calls.
- **`context` (request-scoped)**: Inherits the caller's cancellation scope and request-local attachments (`metadata`/`read`), supports `emit` (in subscriptions) and atomic `completeState` (in mutations), and expires when the handler returns.

## Authorization and Calling Imports

**Within the same deployment, service-to-service calls are authorized by committed composition `bindings`; external Client and Peer entrypoints are authorized by each endpoint's `grant` (`{ methods, recovery }`).**

Call bound imports via `context.invoke` (or `host.invoke`):

```ts
// Query
const reply = await context.invoke({
  operation: 'call',
  import: 'echo',
  method: 'echo',
  input: 'hello',
});
if (typeof reply !== 'string') throw Error('Invalid Echo result');

// Subscription emission (await each emit to honor backpressure)
await context.invoke({ operation: 'emit', value: { tick: 1 } });
```

Available `invoke` operations for bound imports:

- Queries: `call`
- Mutations: `mutate`, or streaming/cancellable `beginMutation` / `mutationNext` / `mutationCancel`
- Recovery: `lookupIntent`, `recover`
- Subscriptions: `subscribe` / `subscriptionNext` / `subscriptionClose` (and `emit` inside subscription providers)

When calling `mutate` or `beginMutation`, pass the original `operationId` and an optional caller-owned opaque `recovery` object. `mutate` resolves directly to `OperationReply`; `beginMutation` returns `{ mutationId }`, and you receive `OperationReply` from `mutationNext` when `{ kind: 'finished', reply }` arrives. Always inspect `outcome` and `cleanup` independently, and never replay a mutation blindly after an uncertain acknowledgment — see [State, authority & settlement](state-and-authority.md).

## Exposing Tools to the Agent

### Dynamic tools via `ToolProvider` (recommended for plugins)

To expose tools from any Host plugin — including third-party packages installed into a live Maka deployment — export `sdk.contracts.toolProvider` (`maka.agent.ToolProvider@1`, implementing `listTools` and `callTool`) and bind it to the Agent instance's `toolProviders` import. See `references/source/plugins/application/stage-browser/package.ts` for a complete example.

```js
export const tools = {
  async listTools() {
    return {
      tools: [
        {
          name: 'greet',
          description: 'Return a greeting.',
          inputSchema: {
            type: 'object',
            properties: { name: { type: 'string' } },
            required: ['name'],
            additionalProperties: false,
          },
        },
      ],
    };
  },
  async callTool(input) {
    if (input.name === 'greet') {
      return { content: `Hello, ${input.arguments.name}!` };
    }
    throw Error(`Unknown tool: ${input.name}`);
  },
};
```

Because the deployment graph is a strict DAG, a `ToolProvider` sits **below** `agent` — it cannot also import `agent`. If a feature both provides tools to `agent` and calls `agent`, split those roles into separate instances or packages.

### Static product tools (`agent.tools`)

First-party product compositions can also wire static service methods directly in `agent.tools` with `name`, `description`, `target`, `method`, `result`, `confirmation`, and optional `nestable: true`.

## Consuming Host Services from a UI Plugin

Any Host service can be called from its own package's UI or another UI plugin. Declare the contract in `application.ui.imports`, bind provider targets on the UI instance, and call `context.services[importName][providerIndex]` (or `context.application`). Calls carry the actual UI consumer's session and original mutation receipts. See [UI plugins](ui-plugins.md).

## Skills

Packages can ship Agent skills alongside an `application` or `roomSpaces` declaration by listing skill directories (each containing `SKILL.md`) in top-level `skills` in `maka.extension.json`. A manifest containing only `skills` (with neither `application` nor `roomSpaces`) is rejected at validation, and plugin-bundled skills are discovered only while the package has an active instance. The built-in skills service uses `sdk.contracts.skillLibrary`, wired through composition `bindings`, with `agent.skillLibrary` selecting input preparation. Prepared inputs and receipts stay in the original message record so queued runs never reread mutable inputs. There is currently no general custom input-preparation hook ABI — implement new capabilities explicitly through services and Agent integration.
