/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

import type { ServiceMethods } from '../../../../packages/plugin-sdk/src/index.js';
import type { CompositionConfiguration } from './composition.js';

/** Trusted launcher inputs. Product defaults live with the ordinary composition. */
export interface InstallationOptions {
  workspace: string;
  helper: string;
  home?: string;
  locale?: string;
}

export function installation(
  options: InstallationOptions,
): Omit<CompositionConfiguration, 'packages' | 'keys' | 'hostDeployment'> {
  const tools: CompositionConfiguration['agent']['tools'] = [];
  const add = (
    service: string,
    method: string,
    name: string,
    description: string,
    result: 'json' | 'image' | 'computer' = 'json',
  ) =>
    tools.push({
      target: { kind: 'import', name: service },
      method,
      name,
      description,
      result,
      confirmation: 'preapproved',
      nestable: ['files', 'processes', 'web', 'skills', 'ui', 'notes', 'computer'].includes(
        service,
      ),
    });
  add(
    'files',
    'read',
    'Read',
    'Read UTF-8 files or PNG/JPEG/GIF/WebP images under the selected workspace permissions. Line offset is 0-based; relative paths resolve against the selected workspace. In Code Mode, pass an image result to image() to show it to the model.',
    'image',
  );
  add(
    'files',
    'write',
    'Write',
    'Create or overwrite a UTF-8 file under the selected workspace permissions. Parent directories must already exist; relative paths resolve against the selected workspace and write paths cannot contain ".." or cross symlinks.',
  );
  add(
    'files',
    'edit',
    'Edit',
    'Replace an exact, unique old_string with new_string in an existing UTF-8 file under the selected workspace permissions. Read the file first; relative paths resolve against the selected workspace and edit paths cannot contain ".." or cross symlinks.',
  );
  add(
    'files',
    'applyPatch',
    'ApplyPatch',
    'Apply a patch to create, update, or delete one or more files under the selected workspace permissions. Pass `patch` wrapped in `*** Begin Patch` and `*** End Patch`, using sections `*** Add File: <path>` (every line prefixed with `+`), `*** Update File: <path>` (contextual `@@` hunks with ` `, `-`, `+` line prefixes; optional `*** End of File`), and `*** Delete File: <path>`. Parent directories must exist when adding files; patch paths cannot contain ".." or cross symlinks; moves are unsupported.',
  );
  add('processes', 'execute', 'Shell', 'Run a command under the selected workspace permissions.');
  add(
    'processes',
    'read',
    'ProcessRead',
    'Read recent stdout/stderr and status from a background Shell process using its ref.',
  );
  add(
    'processes',
    'health',
    'BackgroundTaskHealth',
    'Check a Shell process and optionally an HTTP(S) endpoint. Process state and endpoint health are independent; endpoint success does not prove listener ownership or browser readiness. Uses HEAD, falling back to GET for 405/501, without redirects or response bodies. Set include_logs for logs. Endpoint access requires network permission; elapsed time includes approval.',
  );
  add(
    'processes',
    'writeStdin',
    'ProcessInput',
    'Send stdin text, keystrokes, mouse events, or terminal resize to a background Shell process using its ref.',
  );
  add(
    'processes',
    'handover',
    'ProcessHandover',
    'Request human input directly in an active background PTY (for sudo passwords, SSH passphrases, 2FA, or interactive prompts) with automatic recovery and soft timeout.',
  );
  add('processes', 'stop', 'ProcessStop', 'Stop a background Shell process.');
  add('web', 'fetch', 'WebFetch', 'Read a web page. Network destinations require permission.');
  add(
    'web',
    'search',
    'WebSearch',
    'Search using the selected model or a configured search service.',
  );
  add(
    'computer',
    'desktop',
    'Desktop',
    'Observe and control a host window or screen. Pass target as "w<id>", app name, or "screen"; address controls via @id or [x, y] logical pixels (inspect rect is [x, y, w, h]). Steps run in order and stop on window changes. Pass observation to guard clicks. Frames appear automatically in exec unless observe is none.',
    'computer',
  );
  add(
    'computer',
    'browser',
    'Browser',
    'List or attach browser tabs and interact via @id, [x, y] logical pixels (inspect rect is [x, y, w, h]), or eval_js (result in results[i]). Pass target from reply.target. Steps run in order and stop on navigation. Inspect stop/unknownStep before continuing. Frames appear automatically in exec unless observe is none.',
    'computer',
  );
  add('questions', 'ask', 'AskUserQuestion', 'Ask the user for decisions needed to continue.');
  for (const [method, name, description] of [
    [
      'read',
      'PluginReadDeployment',
      'Read the current deployment source and immutable package identities.',
    ],
    [
      'readUi',
      'PluginReadUiCatalog',
      'Read enabled UI plugin contributions for the shared workbench.',
    ],
    [
      'instances',
      'PluginInstances',
      'Inspect Host, UI and composition instances in the current deployment.',
    ],
    [
      'readDocument',
      'PluginReadDeploymentDocument',
      'Read the canonical deployment document before editing it.',
    ],
    [
      'readPackage',
      'PluginReadPackage',
      'Read a source file from an immutable installed plugin package.',
    ],
    [
      'readSettings',
      'PluginReadSettings',
      'Read configuration fields and values for an existing instance.',
    ],
    [
      'bindingCandidates',
      'PluginBindingCandidates',
      'Inspect compatible bindings in the current deployment.',
    ],
    [
      'packageSettings',
      'PluginPackageSettings',
      'Read the configuration fields for a selected Host, UI or composition entry.',
    ],
  ] as const)
    add('ui', method, name, description);

  for (const [method, name, description] of [
    [
      'installSource',
      'PluginInstallSource',
      'Install plugin files into this deployment. Installation makes a package available; enable a UI instance with PluginEditComposition to show it.',
    ],
    ['installUrl', 'PluginInstallUrl', 'Install an immutable plugin package from a URL.'],
    [
      'editComposition',
      'PluginEditComposition',
      'Insert, remove or update Host, UI and composition instances using the observed source revision.',
    ],
    [
      'setEnabled',
      'PluginSetEnabled',
      'Enable or disable an existing Host, UI or composition instance using the observed source revision.',
    ],
    [
      'configure',
      'PluginConfigure',
      'Update an instance configuration using its observed source revision.',
    ],
    [
      'replaceSource',
      'PluginReplaceDeployment',
      'Replace the canonical deployment source and package selection using its observed revision.',
    ],
  ] as const)
    add(
      'ui',
      method,
      name,
      description +
        ' Consult the maka-plugin-authoring skill for the shared UI contract; if a mutation outcome is uncertain, re-read the current state before retrying.',
    );

  add('skills', 'search', 'SkillSearch', 'Find applicable skills in the selected collections.');
  add('skills', 'load', 'Skill', 'Read a selected skill and its resources.');
  add(
    'notes',
    'search',
    'NoteSearch',
    'List or full-text search Host-managed personal Notes. Omit query to list notes and folders; pass query to search titles, tags, and bodies with matching line snippets. Supports optional folder, tag, status, limit, and offset pagination.',
  );
  add(
    'notes',
    'read',
    'NoteRead',
    'Read a Host-managed personal Note by id or note:// URI. Use mode="outline" to inspect heading outline and totalLines cheaply, or pass heading or startLine/endLine to read a specific section or line range with outline and line bounds.',
  );
  add(
    'notes',
    'applyPatch',
    'NotePatch',
    'Validate expectedRevisions upfront and apply create, multi-hunk update, delete, and/or move operations across Host-managed personal Notes in one call (rolls back executed steps on I/O error). Pass patch using the standard *** Begin Patch / *** Add File: <id> / *** Update File: <id> (with @@ context hunks) / *** Delete File: <id> / *** End Patch envelope, optional moves ([{ from, to }]), and optional expectedRevisions ({ "<id>": "<revision>" }) from NoteRead/NoteSearch.',
  );
  for (const [method, name, description] of [
    [
      'models',
      'ModelList',
      'List selectable native models and enabled executor runtimes. Search model IDs, labels and source names with query. Pass a choice selection as SessionCreate/SessionSend backend; its kind preserves the execution source. Thinking levels are source-specific. Continue with the returned revision and next cursor; restart on changed. This is a catalog observation, not an execution or permissions grant.',
    ],
    [
      'agentRole',
      'AgentRole',
      'Read, save, or delete file-driven reusable Agent Roles stored in project (.maka/agents/<slug>.md) or personal (~/.maka/agents/<slug>.md) locations. Available roles for the current workspace are already listed in your system prompt; call AgentRole only to inspect full instructions or when the user explicitly asks to create, edit, or delete a role (especially personal roles outside the workspace sandbox). Role files support optional backend (native model or external executor), declarative permissions (inherit | read_only | workspace_write), workspace mode (same | worktree), associated skills, and markdown instructions.',
    ],
    [
      'manageMemory',
      'ManageMemory',
      'Maintain Baka\'s concise, self-contained personal memories (add, update, delete, list). Use when the user asks to remember, update, or forget something, or when you verify a reusable fact while working (preferences, standing constraints, recurring context, or environment conditions). Do not log one-off task chatter. Every entry must stand on its own without the original chat (<= 300 chars, explicit subject & scope, no vague references like "this/that/recently", absolute dates YYYY-MM-DD). Prefer update on an existing short ID over adding near-duplicates; set expiresInDays or expiresDate (YYYY-MM-DD) for temporary facts; delete superseded entries. Active memory IDs appear at the top of the conversation; use list to inspect or search memories cleanly. Reserve pinned: true (max 20) for core standing facts that must never be evicted.',
    ],
    [
      'sessionList',
      'SessionList',
      'List or search Agent conversations and Rooms. Use kind="room" to discover joined remote Rooms. Filter by kind ("agent" | "room"), scope ("all" | "children" | "archived"), query (matches title or workspace path), workspacePath, or activity ("idle" | "working" | "waiting"). With scope="children", parentSessionId defaults to your own Session. Pass nextCursor as cursor to paginate.',
    ],
    [
      'sessionRead',
      'SessionRead',
      'Use the visible quote if it answers the question. Otherwise, for a cited plain user message or final assistant reply, read it first with view="source" and only sessionId and row (through, position, field="body"). In your own Baka chat, you can also use view="source" with sessionId and the Host-provided worker answer messageId. Pass next unchanged for more. If the original is unavailable, say so. Search beyond the cited message only when requested. Inspect an Agent conversation or Room in one call: metadata, active/latest Run state and blockers, pending questions/approvals, queued messages, Room roster/topic/pins, and transcript. Omit sessionId to inspect your own Session. Use the exact qualified URI for joined Rooms. Links like [#Room](maka://session/<id>), [@Conversation](maka://session/<id>), or Room attachment URIs maka://session/<id>/attachments/<attachment-id> can be read with Read({ path }) or SessionRead({ sessionId: "<id>" }). For Agent sessions, view defaults to "turns" (conversation digest with resultPath URIs you can pass to Read for full tool outputs); use "raw" for raw chunks or "status_only" to skip transcript rows. Paginate with beforeCursor/afterCursor as cursor, navigate Rooms with messageId + anchor ("at" | "before" | "after" | "around"), search Rooms with searchQuery, or pass row to browse around a Recall/Cell reference. Reading a finished worker\'s untruncated tail (turns or raw view, default/tail position without row or cursor) automatically retracts its pending completion notice.',
    ],
    [
      'sessionCreate',
      'SessionCreate',
      'Create a new Agent conversation or shared Room (kind="room"), or branch from an existing conversation via forkFrom (when using forkFrom, omit workspace, kind, role, roleLocation, backend, tools, automaticTitle, and systemPrompt, which are cloned from the source). Keep conversation and task titles short and natural, using a concise phrase of a few words in the user\'s language. Keep details in the conversation, choice card or preview. When blocked or awaiting a decision, name the action directly, such as "Confirm deployment plan". Workspace defaults to { kind: "same" } (or { kind: "worktree" } when the selected role specifies workspace: worktree); pass { kind: "worktree" } for an isolated Git worktree or { kind: "directory", path } for another allowed root. Use a source-tagged ModelList selection as backend when a specific model, executor, or input modality is needed; omit backend to inherit your model (or the role\'s backend). To apply an Agent Role from your available roles list, pass role: "<slug>" without backend (report an unavailable requested role without silently substituting). Pass optional systemPrompt to attach conversation-specific instructions appended after workspace and role rules. Follow up with SessionSend to dispatch the task.',
    ],
    [
      'sessionSend',
      'SessionSend',
      'Send a message to an Agent conversation (a worker you created or an existing conversation when requested) or post to a Room. For a joined Room use the qualified sessionId shown in SessionList. Omit backend to keep the target session\'s preference (including role-created workers), or pass a source-tagged ModelList selection when a specific model or executor is needed. For Room posts, replyTo threads your reply, inline [@Name](maka://session/<id>) tokens or mentions wake listed Agent sessions (with automatic Room context, co-mentions, and hop-limit safety), and attachments may reference uploads in the Room or your own Session. Delivery defaults to "steer" (injected cleanly at the next step boundary so long-running teammates stay responsive); pass "queue" to wait until their active turn finishes. For Agent workers, state the objective, context, constraints, and expected deliverable (workers do not share your chat history unless forked); onComplete defaults to "notify_caller" when messaging a worker, waking you automatically with its last message and produced artifacts (maka://session/<worker>/attachments/<id>) in an inline <worker_result> summary. Never claim a worker is done before seeing its result (end your turn to wait asynchronously; if you read the finished tail with SessionRead first, the pending completion notice is retracted automatically). Baka alone may set onComplete="deliver_to_user" for a self-contained user request sent to a managed delegated worker. This queues a separate task. Ask for a final, user-ready answer and sleep. The Host publishes eligible results in the original Baka chat without waking you. Failures, approvals and unsuitable answers retain normal handling. Use the default when review is needed.',
    ],
    [
      'respond',
      'SessionRespond',
      'Answer a pending question or permission approval for a direct worker Session you created (or another Session when called from the Baka), using requestId from SessionRead. You may approve within your own effective permissions (prefer scope="once" when supported); broader grants pause and escalate to the human user. Do not retry a call that is waiting on human escalation.',
    ],
    [
      'sessionStop',
      'SessionStop',
      'Stop the active Run in a target Session. Omit runId to stop whichever Run is currently active, or pass a specific runId to avoid stopping a newer Run.',
    ],
    [
      'roomSpaceObserve',
      'RoomSpaceObserve',
      'Observe your seat’s private view, turn token, legal actions and recent events. Omit spaceId to inspect the Room’s primary space. A positive droppedEventCount means older events were discarded because the seat buffer was full. Use the current view and legal actions to decide what to do. An absent count means the provider did not report it.',
    ],
    [
      'roomSpaceAct',
      'RoomSpaceAct',
      'Execute a legal action in a mounted Room Space plugin on behalf of this Agent seat. Pass the turn token returned by RoomSpaceObserve for optimistic turn concurrency.',
    ],
    [
      'sessionManage',
      'SessionManage',
      'Manage Session metadata, custom system prompt, lifecycle, queued messages, native-model Run continuation, or Room collaboration state via action: update (title, labels, pinned), set_system_prompt (set or clear conversation-specific system prompt with prompt: string | null), archive, restore, remove (permanently deletes history), edit_queue (retract, promote, update, or reorder messages sent by your Session), continue_run (continue an eligible terminal native-model Run), or for Rooms: room_read_core (layout and actors), room_detach_guest_agent (detach your own localSessionId), room_topic, room_members, room_react (lightweight acknowledgement like ✅ or 👀), room_pin, room_edit, room_delete, create_room_invite, revoke_room_invite or leave_room. Use join_room with uri and name to join as this Session. Only join_room accepts an omitted sessionId. Omit expectedRevision to apply against current state, or pass it for optimistic concurrency.',
    ],
  ] as const satisfies readonly (readonly [keyof ServiceMethods['agent'], string, string])[])
    tools.push({
      target: { kind: 'export', name: 'agent' },
      method,
      name,
      description,
      result: 'json',
      confirmation: 'preapproved',
      nestable: name !== 'ManageMemory',
    });
  const agent: CompositionConfiguration['agent'] = {
    toolDiscovery: true,
    isolatedWorkspaces: true,
    assistant: options.home ? { home: options.home } : {},
    importRoots: options.home ? [{ label: 'Conversation sources', path: options.home }] : [],
    permissions: { access: 'workspace_write', requestPermissions: true },
    recall: true,
    scheduledTasks: true,
    todo: true,
    // Registers SendUser for the Baka Session only; nothing runs until the user opens the Baka.
    baka: true,
    goals: true,
    automaticTitles: true,
    tools,
    skillLibrary: 'skills',
  };
  const processes: NonNullable<CompositionConfiguration['processes']> = {
    isolatedWorkspaces: true,
    filesystem: {
      default: 'write',
      rules: [],
      denyGlobs: [],
    },
    // Installation ceilings allow approval requests. Session presets still
    // limit file writes and read-only network access until approved.
    network: 'allowed',
    helper: options.helper,
  };
  return {
    locale: options.locale ?? 'auto',
    agent,
    processes,
    computer: { desktop: 'auto', browsers: [] },
    web: { network: 'allowed' },
    decisions_api: { network: 'allowed' },
    skills: {
      sources: [],
      bundled: true,
      manage: true,
      preferences: true,
      ...(options.home ? { home: options.home } : {}),
    },
  };
}
