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

import { ErrorBoundary, mount, signal, Text, View, type JSX } from 'nsh';
import {
  AgentActivityPattern,
  AsyncActionPattern,
  Button,
  ChoiceApprovalPattern,
  CollectionPattern,
  createSettingsController,
  createUiThemeAdapter,
  DestructiveActionPattern,
  InspectorPattern,
  ListRow,
  MakaUiProvider,
  presetLooks,
  resolveTheme,
  SettingsPattern,
  PatternActionBar,
  SinglePrimaryCtaError,
  TaskPatternPolicyProvider,
  TaskPatternScope,
  UI_RUNTIME_CONTRACT_VERSION,
} from '@maka-agent/ui';
import type { UiContext, UiHost, UiToolkit } from '@maka-agent/plugin-sdk';
import { BrowserToolCard } from '../../../../../plugins/application/stage-browser/ui/BrowserToolCard';

function makeRuntime(): UiToolkit<JSX.Element> {
  const resolved = () =>
    resolveTheme({
      look: presetLooks.paper,
      environment: { systemColorScheme: 'light', os: 'macos', idiom: 'desktop' },
      accessibility: { reducedMotion: true },
    });
  const toast: UiToolkit<JSX.Element>['toast'] = () => {};
  return {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: createUiThemeAdapter(resolved),
    icon(name) {
      return <Text testID={`icon-${name}`}>{name}</Text>;
    },
    toast,
    overlays: {
      toast,
      hasOpenModal: () => false,
      trackModalSurface: () => () => {},
      holdHoverSidebar: () => () => {},
    },
    shared: {
      locale: () => 'en',
      isRtl: () => false,
      highContrast: () => false,
      reducedMotion: () => true,
      uiScale: () => 1,
      isTouchIdiom: () => false,
    },
  };
}

mount(() => {
  const ui = makeRuntime();

  // 1. Single Primary CTA demote + throw checks
  const demotedViolation = signal('none');
  const showStrictThrow = signal(false);

  // 2. SettingsPattern draft controller
  let failSettingsSave = true;
  const settingsState = signal({
    value: 'alpha',
    dirty: false,
    saving: false,
    error: null as string | null,
    rolledBack: false,
    leavePromptOpen: false,
  });
  const leftCount = signal(0);
  const settingsCtrl = createSettingsController({
    mode: 'draft',
    initialValue: 'alpha',
    onSave: async () => {
      if (failSettingsSave) throw new Error('Validation rejected');
    },
    onChange: (snap) => {
      settingsState.set({
        value: snap.value,
        dirty: snap.dirty,
        saving: snap.saving,
        error: snap.error,
        rolledBack: snap.rolledBack,
        leavePromptOpen: snap.leavePromptOpen,
      });
    },
  });

  // 3. ChoiceApprovalPattern
  const selectedIds = signal<readonly string[]>([]);
  const approvedChoice = signal('none');

  // 4. AsyncActionPattern
  let asyncAttempt = 0;
  const asyncOutcome = signal('idle');

  // 5. DestructiveActionPattern (Undo + Confirm)
  const archived = signal(false);
  const deleteCount = signal(0);

  // 6. CollectionPattern (with refresh error toggle)
  const activeFilter = signal('all');
  const collectionRefreshError = signal<string | null>('Refresh timed out');
  const allItems = [
    { id: '1', title: 'Alpha task', group: 'active' },
    { id: '2', title: 'Beta task', group: 'active' },
    { id: '3', title: 'Gamma task', group: 'done' },
  ] as const;

  // 7. P2-1 local demote override under throw policy + Blocking 3 empty-actions lock release
  const localDemoteViolations = signal(0);
  const showPrimaryBar1 = signal(true);
  const bar1HasActions = signal(true);
  const siblingViolations = signal(0);
  const siblingLastDemoted = signal('none');

  // 8. P2-6 vague destructive confirmLabel detection
  const vagueLabelCaught = signal('none');

  // 9. Blocking 4 Escape blocked while leave save is in flight
  const slowLeaveSaving = signal(false);
  const slowLeaveOpen = signal(false);

  // 10. Blocking 5 BrowserToolCard queued status preservation
  const queuedOpenCount = signal(0);
  const queuedOpenedUrl = signal('none');
  const browserUiContext = { ui } as unknown as UiContext<UiHost, JSX.Element>;
  const filteredItems = () => {
    const f = activeFilter();
    if (f === 'all') return allItems;
    return allItems.filter((item) => item.group === f);
  };

  return (
    <MakaUiProvider runtime={ui}>
      <View testID="patterns-root" style={{ padding: 12, gap: 12, backgroundColor: '#ffffff' }}>
        <Text testID="demoted-violation">{demotedViolation()}</Text>

        {/* 1. ChoiceApprovalPattern + Single Primary CTA demote guard */}
        <ChoiceApprovalPattern
          testID="choice-pattern"
          title="Approve deployment"
          selectionMode="single"
          options={[
            { id: 'opt-a', label: 'Staging', description: 'Deploy to staging cluster' },
            { id: 'opt-b', label: 'Production', description: 'Deploy to production cluster' },
          ]}
          selectedIds={selectedIds()}
          onChangeSelection={(next) => selectedIds.set(next)}
          onPrimaryCtaViolation={(v) =>
            demotedViolation.set(`violation:${v.primaryCount - 1}:${v.duplicateLabel}`)
          }
          actions={[
            {
              id: 'approve',
              label: 'Approve',
              emphasis: 'primary',
              disabled: selectedIds().length === 0,
              testID: 'choice-approve-btn',
              onPress: () => approvedChoice.set(`approved:${selectedIds().join(',')}`),
            },
            {
              id: 'escalate',
              label: 'Escalate',
              emphasis: 'primary',
              testID: 'choice-escalate-btn',
              onPress: () => {},
            },
          ]}
        />
        <Text testID="approved-choice">{approvedChoice()}</Text>

        <Button
          testID="trigger-strict-throw"
          label="Trigger strict throw"
          onPress={() => showStrictThrow.set(true)}
        />
        <If when={showStrictThrow()}>
          <ErrorBoundary
            fallback={(err) => (
              <Text testID="strict-caught">
                {err instanceof SinglePrimaryCtaError
                  ? 'caught:SinglePrimaryCtaError'
                  : String(err)}
              </Text>
            )}
          >
            <TaskPatternPolicyProvider primaryCtaPolicy="throw">
              <ChoiceApprovalPattern
                title="Strict throw test"
                actions={[
                  { label: 'One', emphasis: 'primary', onPress: () => {} },
                  { label: 'Two', emphasis: 'primary', onPress: () => {} },
                ]}
              />
            </TaskPatternPolicyProvider>
          </ErrorBoundary>
        </If>

        {/* 2. SettingsPattern (draft + dirty bar + leave confirm + rollback) */}
        <SettingsPattern
          testID="settings-pattern"
          dirtyBarTestID="settings-dirty-bar"
          leaveDialogTestID="settings-leave-dialog"
          mode="draft"
          title="Workspace settings"
          dirty={settingsState().dirty}
          saving={settingsState().saving}
          error={settingsState().error}
          rolledBack={settingsState().rolledBack}
          leavePromptOpen={settingsState().leavePromptOpen}
          onSave={() => {
            void settingsCtrl.save();
          }}
          onDiscard={() => settingsCtrl.discard()}
          onRollback={() => settingsCtrl.rollback()}
          onCancelLeave={() => settingsCtrl.cancelLeave()}
          onConfirmLeave={() => settingsCtrl.confirmLeave()}
          onSaveAndLeave={() => {
            void settingsCtrl.saveAndLeave();
          }}
        >
          <View style={{ flexDirection: 'row', gap: 8, alignItems: 'center' }}>
            <Text testID="settings-value">{`draft:${settingsState().value}`}</Text>
            <Text testID="settings-left">{`left:${leftCount()}`}</Text>
            <Button
              testID="settings-edit-btn"
              label="Edit draft"
              onPress={() => {
                void settingsCtrl.update('beta');
              }}
            />
            <Button
              testID="settings-leave-btn"
              label="Attempt leave"
              onPress={() => {
                settingsCtrl.requestLeave(() => leftCount.set(leftCount() + 1));
              }}
            />
          </View>
        </SettingsPattern>

        {/* 3. AsyncActionPattern (width-locked loading + 300ms delay + failure recovery) */}
        <AsyncActionPattern
          testID="async-pattern"
          buttonTestID="async-run-btn"
          label="Run sync"
          onRun={async (reporter) => {
            asyncAttempt++;
            reporter.setProgress(0.4, 'Syncing…');
            await new Promise((resolve) => setTimeout(resolve, 350));
            if (asyncAttempt === 1) {
              throw new Error('Upload timed out');
            }
            reporter.setProgress(1, 'Synced');
            asyncOutcome.set('async:succeeded');
          }}
        />
        <Text testID="async-outcome">{asyncOutcome()}</Text>

        {/* 4. DestructiveActionPattern: reversible Undo + irreversible Confirm */}
        <DestructiveActionPattern
          testID="undo-pattern"
          path="undo"
          triggerLabel="Archive thread"
          undoMessage="Thread archived"
          undoDurationMs={5000}
          onExecute={() => archived.set(true)}
          onUndo={() => archived.set(false)}
        />
        <Text testID="archived-state">{archived() ? 'archived:yes' : 'archived:no'}</Text>

        <DestructiveActionPattern
          testID="confirm-pattern"
          path="confirm"
          triggerLabel="Delete workspace"
          confirmTitle="Delete workspace?"
          confirmDescription="This permanently removes all workspace data."
          confirmLabel="Delete permanently"
          cancelLabel="Cancel"
          onExecute={() => deleteCount.set(deleteCount() + 1)}
        />
        <Text testID="deleted-state">{`deleted:${deleteCount()}`}</Text>

        {/* 5. CollectionPattern (filter + tabular-nums count + filtered-empty + refresh error) */}
        <CollectionPattern
          testID="collection-pattern"
          title="Tasks"
          totalCount={allItems.length}
          filteredCount={filteredItems().length}
          error={collectionRefreshError()}
          onRetry={() => collectionRefreshError.set(null)}
          activeFilterId={activeFilter()}
          hasActiveFilter={activeFilter() !== 'all'}
          filters={[
            { id: 'all', label: 'All', count: 3 },
            { id: 'done', label: 'Done', count: 1 },
            { id: 'blocked', label: 'Blocked', count: 0 },
          ]}
          onFilterChange={(id) => activeFilter.set(id)}
          onClearFilters={() => activeFilter.set('all')}
        >
          <View>
            <Each of={filteredItems()} key={(item) => item.id}>
              {(item) => <ListRow title={item().title} />}
            </Each>
          </View>
        </CollectionPattern>

        {/* 6. InspectorPattern (36pt canonical header slot) */}
        <InspectorPattern
          testID="inspector-pattern"
          headerTestID="inspector-header"
          title="Session details"
          statusTone="success"
          statusLabel="Healthy"
          groups={[
            {
              id: 'metrics',
              title: 'Runtime',
              items: [{ label: 'Latency', value: '42 ms', tabularNums: true }],
            },
          ]}
        />

        {/* 7. AgentActivityPattern (6pt canonical StatusDot) */}
        <AgentActivityPattern
          testID="activity-pattern"
          dotTestID="activity-dot"
          status="running"
          icon="globe"
          title="Fetching documentation"
          detail="https://docs.example.com"
          meta="1.2s"
        />

        {/* P2-1: local primaryCtaPolicy="demote" overrides parent "throw" + multi-bar reactive handoff */}
        <TaskPatternPolicyProvider primaryCtaPolicy="throw">
          <TaskPatternScope pattern="OverrideTest">
            <PatternActionBar
              primaryCtaPolicy="demote"
              onPrimaryCtaViolation={() => localDemoteViolations.set(localDemoteViolations() + 1)}
              actions={[
                { id: 'p1', label: 'Primary A', emphasis: 'primary', onPress: () => {} },
                { id: 'p2', label: 'Primary B', emphasis: 'primary', onPress: () => {} },
              ]}
            />
          </TaskPatternScope>
        </TaskPatternPolicyProvider>
        <Text testID="local-demote-count">{`localDemote:${localDemoteViolations()}`}</Text>

        <TaskPatternScope
          pattern="SiblingHandoff"
          onPrimaryCtaViolation={(v) => {
            siblingViolations.set(siblingViolations() + 1);
            siblingLastDemoted.set(v.duplicateLabel);
          }}
        >
          <View style={{ flexDirection: 'row', gap: 8 }}>
            <If when={showPrimaryBar1()}>
              <PatternActionBar
                actions={
                  bar1HasActions()
                    ? [{ id: 'b1', label: 'Bar 1 Primary', emphasis: 'primary', onPress: () => {} }]
                    : []
                }
              />
            </If>
            <PatternActionBar
              actions={[
                { id: 'b2', label: 'Bar 2 Primary', emphasis: 'primary', onPress: () => {} },
              ]}
            />
            <Button
              testID="empty-bar1-btn"
              label="Empty bar 1"
              onPress={() => bar1HasActions.set(false)}
            />
            <Button
              testID="restore-bar1-btn"
              label="Restore bar 1"
              onPress={() => bar1HasActions.set(true)}
            />
            <Button
              testID="unmount-bar1-btn"
              label="Unmount bar 1"
              onPress={() => showPrimaryBar1.set(false)}
            />
          </View>
        </TaskPatternScope>
        <Text testID="sibling-violations">{`siblingViolations:${siblingViolations()}`}</Text>
        <Text testID="sibling-last-demoted">{`siblingLastDemoted:${siblingLastDemoted()}`}</Text>

        {/* Blocking 4: Escape while saving=true must NOT dismiss SettingsPattern leave dialog */}
        <Button
          testID="open-saving-leave-btn"
          label="Open saving leave"
          onPress={() => {
            slowLeaveSaving.set(true);
            slowLeaveOpen.set(true);
          }}
        />
        <SettingsPattern
          mode="draft"
          dirty
          saving={slowLeaveSaving()}
          leavePromptOpen={slowLeaveOpen()}
          leaveDialogTestID="saving-leave-dialog"
          onCancelLeave={() => slowLeaveOpen.set(false)}
          onConfirmLeave={() => slowLeaveOpen.set(false)}
          onSaveAndLeave={() => {}}
        >
          <View />
        </SettingsPattern>

        {/* Blocking 5: BrowserToolCard queued payload maps to queued (not completed) with Open CTA */}
        <View testID="queued-browser-card">
          <BrowserToolCard
            context={browserUiContext}
            uiContext={browserUiContext}
            field="result"
            sessionId="s1"
            through={1}
            tool={{
              toolUseId: 'q1',
              call: null,
              result: null,
            }}
            userScroll={() => false}
            value={{
              ok: false,
              openedInStage: false,
              queued: true,
              url: 'https://queued.example.com',
              title: 'Queued page',
            }}
            t={Object.assign(
              (key: string) => (key === 'toolCardOpenButton' ? 'Open queued' : key),
              { keywords: () => [] as string[] },
            )}
            openInBrowser={(url) => {
              const nextCount = queuedOpenCount() + 1;
              queuedOpenCount.set(nextCount);
              queuedOpenedUrl.set(`queuedOpen:${nextCount}:${url}`);
            }}
          />
        </View>
        <Text testID="queued-opened-url">{queuedOpenedUrl()}</Text>

        {/* P2-6: vague confirmLabel detection */}
        <DestructiveActionPattern
          testID="vague-confirm-pattern"
          path="confirm"
          triggerLabel="Purge cache"
          confirmLabel="OK"
          onVagueConfirmLabel={(label) => vagueLabelCaught.set(`vague:${label}`)}
          onExecute={() => {}}
        />
        <Text testID="vague-label-caught">{vagueLabelCaught()}</Text>
      </View>
    </MakaUiProvider>
  );
});
