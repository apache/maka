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

# One-shot Cloud Session activation

`maka activation run` starts the shipped product Host, admits one explicit input,
waits for a terminal Run, publishes a Workspace checkpoint, and stops its execution
generation. It reuses the product composition, Agent service, model configuration,
tools, operation journal, and checkpoint ports. It has no Kubernetes dependency.

The CLI supplies the Unix `FileRepository` reference adapter. Production embeddings
may supply their own `SessionRepository`, immutable object store and
`ExecutionAuthority`; an imported archive or serialized grant alone is never an
execution capability.

## Invoke

Initialize a separate configuration Root with the existing
`maka host init --root /config --settings-stdin` command. Configure its default
model there. Provider credentials stay in that Root; they are neither copied into
the worker State Root nor adopted from checkpoint history. The embedding holds
that configuration owner's lease until the Host and catalog have closed. Give
concurrent workers independent injected configuration Roots.

```sh
maka activation run \
  --state-root /workers/a/state \
  --workspace-root /workers/a/project \
  --config-root /workers/a/config \
  --repository /durable/checkpoints \
  --input /requests/activation.json
```

Omit `--input` to read JSON from stdin. Arguments contain paths only. Input is
limited to 1 MiB and must arrive within 10 seconds; stimulus text is limited to
256 KiB. Roots must be independent, with no ancestor/descendant overlap. The State Root must be absent on first invocation; an existing Root must belong
to the same recorded activation. Ordinary desktop
Roots with existing Sessions are not an activation bootstrap input. Path overlap and
configuration-Root ownership are checked before creating a worker Root, so correcting
rejected arguments can reuse the originally requested State Root path.

Example for a worker whose surrounding environment supplies isolation:

```json
{
  "schemaVersion": 1,
  "activationId": "f57447e3-42d7-4715-a2ab-dd6b87da1723",
  "agentId": "2e22433d-5cbc-47d1-ab14-f611537290bf",
  "start": { "kind": "new" },
  "stimulus": { "kind": "message", "text": "Continue the investigation." },
  "timeoutMillis": 60000,
  "tokenBudget": 10000,
  "permissions": { "access": "danger_full_access", "requestPermissions": false },
  "ceiling": { "sandbox": { "kind": "disabled" }, "tools": [] },
  "tools": [],
  "acceptExternalWritersRisk": true
}
```

For a standalone Git project on Unix, add `"includeGit": true` to the initial
request and every successor. File capture skips Git metadata by default.
The first inventory read during handoff compares the request with the actual
checkpoint. Either mismatch stops preparation before reading Git packs,
populating the target workspace or sending the stimulus. The CLI reports
`git_checkpoint_requires_include_git` or `checkpoint_does_not_include_git`.

Direct Host callers set `includeGit` on `publishCheckpoint`, `prepareCheckpoint`
and `restoreSessionCheckpoint` for Git workspaces. Local restore checks both
mismatches before reading workspace objects or importing history. The Host
returns `agent_checkpoint_git_not_requested` for a Git checkpoint without
opt-in and `agent_checkpoint_git_missing` for a file-only checkpoint with opt-in.

For portable checkpoints, supply `--include-git` separately to `maka checkpoint export` and
`maka checkpoint open`. Treat archives containing repository history as sensitive.

Opt in only for a trusted repository whose complete local branch and tag
histories, detached HEAD and staged content may be stored in the checkpoint
repository. Previously committed secrets remain part of Git history even when
the working copy excludes them. Pause other writers, including background Git
maintenance. Capture requires Git on PATH, enough scratch space for a full pack,
and up to 180 seconds per Git command within the activation budget. A cancellation
or timeout stops the Git child. Restore does not contact a remote.

Use a complete SHA-1 clone with a committed HEAD and a regular stage-zero index.
A shallow or partial clone, linked worktree, submodule, nested repository in the
selected tree, unresolved merge, in-progress rebase or unsupported index entry
prevents publication. Symbolic branch and tag refs, replacement refs and active
bisection are also unsupported. Git capture rejects a repository containing
`.git/info/attributes` or a `core.attributesFile` setting in `.git/config`
(`git_checkpoint_attributes_unsupported`). Losing local conversion rules can
turn clean files into unstaged changes. Capture does not follow the configured
path. A tracked `.gitattributes` file remains part of the workspace.

The sanitized config keeps supported repository-local values of `core.filemode`,
`core.autocrlf` and `core.eol`, defaulting to `true`, `false` and `native`.
Check for reliance on global configuration or custom filters before capture.
Only supported HTTPS and SSH fetch addresses are retained. Relative
`git@host:path` addresses keep their SSH home-relative meaning. Review remote
names and paths before publishing. Supply credentials, author identity and
signing policy independently on the target. Reflogs, stashes, remote tracking
branches, hooks and repository-specific filters are omitted.

`disabled` does not establish OS isolation. The trusted launcher can instead
supply a restricted `managed` sandbox ceiling. Requested base permissions and
explicit tools must fit that ceiling after applying the Host's private-path
restrictions. Managed tools cannot read or write the injected configuration Root
or shared checkpoint repository, even if the ceiling otherwise allows host reads.
Explicit denials for those paths are accepted on both creation and continuation;
other excess permissions are still rejected. Interactive permission escalation is not
available in this protocol. The token budget uses the existing Run budget; the
wall-clock execution budget is 1–600 seconds, with no automatic model retries.
Resource shutdown follows execution and must be confirmed before success.

`message`, `schedule`, and `system` identify the incoming stimulus in the request
journal. They all enter through ordinary `agent.send`; the latter two do not grant
System-prompt, scheduler, or tool authority.

## Planned continuation

Use a fresh State Root, workspace parent and activation ID for each successor.
Replace `start` with the exact identity and revision returned by the preceding
activation:

```json
{
  "kind": "resume",
  "identity": {
    "session": "<logical Session UUID>",
    "agent": "<the same Agent UUID>"
  },
  "revision": "<committed checkpoint UUID>"
}
```

For resume, `--workspace-root` is the parent of a newly materialized directory.
The source Root and source project are not needed. The authority must confirm
that the predecessor has stopped and that this is still the retained revision.
The existing prepare/activate management operations install historical context
without restarting its old Run. Only this activation's explicit stimulus starts
new work. Publication advances the same logical Session Head conditionally.

An ordinary native Session can continue with its Workspace after completed
Code Mode calls, including file edits and foreground Shell commands. The history
snapshot carries accepted tool names in discovery order. Activation retains only
names in the target's explicitly requested, available and authorized tools.
A missing historical preference is dropped. Explicitly requesting an unavailable
tool still fails. Historical calls and results remain in context without rerunning
the calls. The target must supply its own runtimes and dependencies.

Saved Code Mode values (such as `store("key", value)`), standalone Cells and
unfinished work still prevent ordinary continuation. Memory, Goal, WorkHub,
crash takeover and external side-effect reconciliation remain out of scope.
The explicit external-writer acknowledgment means
the caller keeps editors and other writers quiet throughout capture; hashing does
not turn a changing directory into an OS snapshot.

## JSONL output and original results

Every event has `schemaVersion: 1`. Valid input emits `started`, then bounded
`session_ready`, `answer`, `runtime_completed` and `publication_prepared` events as
those phases occur, followed by one `terminal` event when output is available.
Malformed input emits a single fatal terminal. The first bounded answer page is
provisional; `truncated` signals that the full answer remains in Session history.
No streamed answer or `runtime_completed` event claims a committed Head.

Every returned checkpoint includes its source-certified `continuation`:
`{"kind":"ordinary_native_v1"}` or `{"kind":"unavailable","reason":"saved_cell_state"}`
(and other source rejection reasons). `completed` means publication and cleanup
succeeded; only the continuation certificate describes eligibility for a future
cross-Root activation. Status and detached receipts preserve the same certificate,
even after the source Root is deleted or the Head moves. A detached receipt verifies
the history bundle to read its certificate; it does not scan Workspace objects.
Live results reuse the publication receipt already held by the worker.

Startup failures also close acquired resources before acknowledging a stopped
generation. Unconfirmed cleanup remains blocked and cannot authorize a successor.

The terminal `outcome.status` is one of:

- `completed`: the exact original checkpoint commit was observed and catalog,
  Host, native processes, SQL and execution-generation cleanup were confirmed.
- `blocked`: `execution_busy`, `head_changed`, `interaction_required`,
  `recovery_required`, or `cleanup_unconfirmed` requires orchestration action.
  An observed commit may accompany unconfirmed cleanup; it does not authorize a
  successor execution.
- `retryable_failure`: a bounded execution, transport or commit-observation failure.
  The caller must query the original result and reconcile any effects before
  deciding how to proceed. It must not blindly replay input under a new ID.
- `fatal_failure`: invalid input, identity or startup configuration.

`completed` exits 0, `blocked` exits 3, failures exit 1. Ordinary diagnostics go to
stderr. User text and provider error details are not copied into protocol errors.
A SIGTERM/SIGINT during execution requests cleanup; killing the process cannot
produce a terminal event or manufacture `Stopped` evidence.

The caller's `activation.json` stores original operation references **before**
confirmation. Repeating the exact request never sends a second message. Before
a grant is saved, interrupted preparation can continue: no Host has started yet.
Once a grant is durable, replay only observes the original authority receipt and
stop status; it never starts a replacement Host or acknowledges the old generation
as stopped. A committed checkpoint with unconfirmed cleanup remains
`blocked/cleanup_unconfirmed`, including after lease expiry. Without a committed
result, unfinished execution remains `blocked/recovery_required`. Changing input,
paths or identity conflicts.

```sh
maka activation status --state-root /workers/a/state
```

Before publishing, `publication_prepared.query` supplies a small original receipt
query containing the grant data and operation ID. Persist that query in the
orchestrator before discarding the worker. It is an observation reference, not a
bearer credential. Even after the worker Root is deleted and the Head advances:

```sh
maka activation receipt --repository /durable/checkpoints --input /receipts/a.json
```

This returns the exact original `publication` receipt (or null), never the latest
Head and never a replacement commit. It does not claim worker cleanup. A lost
response or null observation is not permission to send another stimulus.

## Verification

`products/maka/cli/tests/integration/activation.rs` uses actual product CLI
processes and a persistent coordinator/object directory outside their Roots.
The provider is a local mock; the Host, journals, storage and handoff are real.
Run it through the existing CLI integration suite. The storage execution suite
also checks original receipts after Head movement and generation mismatch.
The CLI cases cover worker death before commit, loss of the commit response,
restricted permissions, timeout cleanup, pending interaction, and duplicate input.
The four-worker test creates, edits and runs a script, then continues with only
read access. Each predecessor's state and workspace are removed before resume.
The Git case compares status and both diffs after handoff, commits the staged
changes with Shell and checks the new commit and remaining edits in a third
Root. A target that omits Git consent must leave its workspace parent empty.
The upgrade capsule verifies the original receipt and resumes with a fresh model
endpoint after upgrade. Git-enabled capsules also verify the restored commit.
