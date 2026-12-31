# Layer 4: Task Patterns and Container Invariants

Task patterns encode cross-domain interaction rules above primitive controls so every feature behaves consistently across desktop, web, terminal, and mobile.

## 1. Container-Enforced Single Primary CTA (`ds.pattern.single-primary-cta`, `rule`)

- At most **one** `emphasis="primary"` action may appear inside a task container.
- Wrap custom multi-action areas in `TaskPatternScope` and render action rows with `PatternActionBar` (backed by `validateSinglePrimaryActions` / `assertSinglePrimaryActions`).
- Configure enforcement via `TaskPatternPolicyProvider`: default `'demote'` automatically demotes extra primary actions to `'default'` and fires `onPrimaryCtaViolation`; `'throw'` raises `SinglePrimaryCtaError` in tests and strict dev verification.

## 2. Settings (`ds.pattern.settings-instant-vs-draft`, `rule`)

- **`mode="instant"`**: Use for independent, low-risk toggles (e.g., sound alerts, compact density). Changes commit immediately; on failure, roll back the control and display an inline danger `Callout` with quiet `Revert changes` (when `onRollback` is wired and not yet rolled back) and optional `Retry` (`onRetry`).
- **`mode="draft"`**: Use for multi-field or server-validated settings (e.g., endpoints, credentials, quotas). Pairs with `createSettingsController` and `resolveSettingsDirtyBarRecipe`:
  - Shows a sticky dirty bar with quiet `Discard` and primary `Save changes` when `dirty` or `saving` is true.
  - Navigating away while dirty opens the unsaved-leave `ModalDialog`: default `Keep editing` (initial focus), danger `Discard changes` (`subtle` when `onSaveAndLeave` is provided, `primary` otherwise), and primary `Save and leave`.
  - If `Save and leave` rejects, the dialog **stays open** and renders the error `Callout` inside the dialog so the user never loses edits.

## 3. Destructive Actions (`ds.pattern.destructive-undo-vs-confirm`, `rule`)

- **`path="undo"`**: Use for reversible actions (archive thread, remove tag, hide item). Executes immediately and displays a timed Undo recovery bar via `createDestructiveActionController` while blocking duplicate re-triggers until resolved.
- **`path="confirm"`**: Use only for irreversible deletion (delete project, clear history permanently). Opens a `ModalDialog` with `role="alertdialog"`, initial keyboard focus locked on `Cancel`, and a bottom-right `emphasis="primary" tone="danger"` CTA whose label passes `isConcreteDestructiveVerb` (concrete verb like `"Delete permanently"`, never `"OK"`, `"Yes"`, or `"Confirm"`).

## 4. Choice & Approval (`ds.pattern.choice-approval`, `rule`)

- Use `ChoiceApprovalPattern` (`toggleChoiceSelection`, `resolveNextChoiceIndex`, `resolveChoiceOptionRecipe`) for agent approvals, tool confirmations, and structured `selectionMode` (`'single' | 'multiple'`) choice flows.
- Set `requireSelection` when an option must be chosen before enabling the single primary Approve CTA; render diff or command previews inside `context`.

## 5. Async Actions (`ds.pattern.async-action-width-lock`, `rule`)

- Use `AsyncActionPattern` (`createAsyncActionController`, `resolveAsyncProgressRecipe`) for network, build, sync, or upload actions.
- Combines width-locked 300 ms / 500 ms delayed loading, optional determinate `progress` (`0..1`) bar, and in-place danger `Callout` with `Retry` recovery.

## 6. Collections & Inspectors (`ds.pattern.collection-and-inspector`, `rule`)

- **`CollectionPattern`** (`resolveCollectionState`, `formatCollectionCount`): Separates all five `CollectionViewState` branches (`loading` skeletons, `error` with `Retry`, true `empty` with create action, `filtered-empty` with `Clear filters` instead of the first-run onboarding state, and `ready` with tabular-nums counts).
- **`InspectorPattern`** (`filterVisibleInspectorGroups`): Standardized `36 pt` header (`INSPECTOR_HEADER_HEIGHT`), `28 x 28 pt` icon controls (`INSPECTOR_CONTROL_SIZE`), status dot, and automatic pruning of empty property groups.

## 7. Agent Activity (`ds.pattern.agent-activity-live`, `rule`)

- Use `AgentActivityPattern` (`resolveAgentActivityMeta`, `resolveAgentActivityRecipe`) to surface live execution states (`queued | running | needsDecision | failed | completed`) with canonical `6 pt` `StatusDot`, semantic `Pill`, host icon, `tabular-nums` elapsed time, and scoped recovery/cancel actions.
