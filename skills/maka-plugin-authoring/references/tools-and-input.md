<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# Services and explicit model tools

A JavaScript Host entry exports `activate(configuration, host)` and optionally
`close()`. For each declared service export `activate` returns
`{ contract, service: ["exportedObject"] }`. The exported object maps method
names to handlers `(input, observation, context)`. Declare `query`, `mutation`
or `subscription` and exact input/output/resource schemas in the service contract.
Validate unknown responses before consuming them.

`host` stays live for the entire activation (until retirement invokes `close()`
and tears down activation resources), enabling background loops, timers
(`setTimeout`/`setInterval`), `console`, `crypto.randomUUID()`, `WebAssembly`,
and Host-managed `fetch`, `webSocketConnect`/`Send`/`Recv`/`Close`, and
`processSpawn`/`Write`/`Read`/`Kill` I/O. Per-request `context` inherits the
caller's cancellation scope and request-local attachments and expires when that
handler returns.

Both `host.invoke` and `context.invoke` call the instance's committed composition
`imports` directly (`call`, `mutate`, `beginMutation`/`mutationNext`/`mutationCancel`,
`subscribe`/`subscriptionNext`/`subscriptionClose`, `stateRead`/`stateScan`/`stateWrite`):

```ts
const result = await context.invoke({
  operation: 'call', import: 'echo', method: 'echo', input: 'hello',
});
if (typeof result !== 'string') throw Error('Invalid Echo result');
```

Committed composition bindings authorize internal service-to-service calls within
the same deployment; no separate static `NativeGrant` list is required.

Subscriptions publish with `await context.invoke({ operation: 'emit', value })`;
await each emission to honor backpressure. Mutations use `operation: 'mutate'`
or `beginMutation`, supply the original `operationId` and caller-owned opaque
`recovery` object, and inspect the returned `OperationReply`, including its
independent outcome and cleanup. Use `lookupIntent` and `recover` after uncertain
acknowledgments rather than replaying a new mutation.
[State and authority](state-and-authority.md) covers unknown results and recovery.

To expose dynamic tools to Maka's Agent from a Host plugin (including community
packages installed via the marketplace), export `sdk.contracts.toolProvider`
(`maka.agent.ToolProvider@1`, implementing `listTools` and `callTool`) and bind
it to the Agent's `toolProviders` import. Because the composition graph is a
strict DAG, a `ToolProvider` Host sits below `agent` (it cannot simultaneously
import `agent`; split agent-calling bridge logic into a separate instance or
package). For statically selected product service tools, configure `agent.tools`
with `name`, `description`, `target`, `method`, `result`, `confirmation`,
and optional `nestable: true`.

The same Host service can be consumed by its package's UI or by another UI plugin.
Declare the contract in `application.ui.imports`, bind its providers in the UI
instance, and call `context.services[importName][providerIndex]`, including when
selecting a provider from a `many` import. `context.application` supplies the
application client bound to those declared imports. These calls use the actual UI
consumer's session and original mutation receipt. Trusted modules retain the full
client `context.host` and shared NSH capabilities. See [Shared NSH UI plugins](ui-plugins.md).

Skills use the ordinary Library contract, actual registered tool names and independent
`search`, `load` and `prepare` grants. `agent.skillLibrary` explicitly selects input
preparation. Prepared inputs and receipts remain in the original message record;
queued execution must not reread mutable inputs. A general custom input-preparation
hook is not currently a public application ABI: implement the required capability
and its Agent integration explicitly instead of assuming a global registry.
