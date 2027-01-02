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

import { cleanup, mount, signal, Text, View } from 'nsh';
import type { UiHost } from '../../../../../packages/plugin-sdk/src/workbench';
import type { ConversationHandle } from '../../../../../plugins/agent/conversations/ui/Conversation';
import type { LibraryItem } from '../../../../../plugins/application/quick-library/library';
import {
  LibrarySettings,
  type Library,
} from '../../../../../plugins/application/quick-library/settings';
import { CompactDialog } from '../../app/CompactDialog';
import { createHost, HostProvider } from '../../app/host';
import { currentLocale } from '../../app/locale';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { Toaster } from '../../app/Feedback';
import { LoadingIndicator, LoadingReveal } from '../../app/Loading';
import { RecallSearch } from '../../app/RecallSearch';
import { RoomSchedulesDialog, useRoomSchedules } from '../../app/RoomSchedules';
import { MessageCopy } from '../../app/MessageCopy';
import { MessageRow } from '../../app/MessageRow';
import { hasOpenModalSurface, ModalDialog, WindowDialog } from '../../app/ModalDialog';
import { SessionCompactionPrompt } from '../../app/SessionCompactionPrompt';
import { SessionSystemPrompt } from '../../app/SessionSystemPrompt';
import { SettingsField } from '../../app/SettingsField';
import { createToastStore } from '../../app/toastStore';
import { ReturnToLatest } from '../../app/TurnNavigation';
import {
  Button,
  Dialog,
  MakaUiProvider,
  registerHostUiRuntime,
  SearchClearButton,
  useDelayedLoading,
} from '@maka-agent/ui';
import { workbenchUiRuntime } from '../../app/uiRuntime';
import type { Row } from '../../app/history';

const LONG_PROMPT = 'First line of instructions\nSecond line of instructions\nFinal line';

function Fixture() {
  installWorkbenchLocaleCatalog();
  currentLocale.set('en');

  const mode = signal<'idle' | 'compact' | 'compaction' | 'system' | 'snippets'>('idle');
  const showing = signal(false);
  const reason = signal('');
  const uncontrolledOpen = signal(false);
  const uncontrolledClosed = signal(false);
  const protectedModalOpen = signal(false);
  const dismissibleModalOpen = signal(false);
  const roomSchedulesOpen = signal(false);
  const recallOpen = signal(false);
  const recallOpened = signal('');
  const mutexPhase = signal<'idle' | 'loading' | 'empty' | 'failed'>('idle');
  const mutexLoading = useDelayedLoading(() => mutexPhase() === 'loading');
  const saving = signal(false);
  const saveClicks = signal(0);
  const savePressEdges = signal(0);
  const delayedSpinner = useDelayedLoading(saving);
  const toastStore = createToastStore();
  let lastToastId: string | null = null;
  const stackedToastIds: string[] = [];
  const submitted = signal('');
  const savedItems = signal<readonly LibraryItem[]>([]);
  const phase2Open = signal(false);
  const latestVisible = signal(false);
  const latestActivations = signal(0);
  const revealLoading = signal(false);
  const copyRowId = signal<'a' | 'b'>('a');
  const showLiveRow = signal(false);
  const searchDraft = signal('');
  const fieldError = signal('');
  const fieldErrorTick = signal(0);

  const makeRow = (id: string, text: string): Row => ({
    key: 'row/' + id,
    role: 'assistant',
    field: 'body',
    text,
    finalOutput: true,
    closedAt: 1,
    position: { kind: 'live', sequence: id === 'a' ? 1 : 2, fact: 'f-' + id, itemIndex: 0 },
    metadataThrough: 1,
    totalBytes: text.length,
  });

  const host = createHost({
    async query(endpoint: string, method: string) {
      if (endpoint === 'agent' && method === 'compactionPrompt') {
        return {
          revision: 3,
          prompt: LONG_PROMPT,
          compactionPrompt: LONG_PROMPT,
          defaultCompactionPrompt: 'Default prompt',
        };
      }
      if (endpoint === 'agent' && method === 'systemPrompt') {
        return {
          revision: 4,
          prompt: LONG_PROMPT,
        };
      }
      if (endpoint === 'agent' && method === 'source') {
        const text = copyRowId() === 'a' ? 'Row A text' : 'Row B text';
        return {
          kind: 'ready',
          through: 1,
          source: {
            position: {
              kind: 'live',
              sequence: copyRowId() === 'a' ? 1 : 2,
              fact: 'f-' + copyRowId(),
              itemIndex: 0,
            },
            field: 'body',
            role: 'assistant',
            format: 'text',
            path: null,
            offset: 0,
            totalBytes: text.length,
            text,
          },
        };
      }
      if (endpoint === 'agent' && method === 'list') {
        return await new Promise((resolve) => {
          setTimeout(() => {
            resolve({
              sessions: [
                {
                  id: 'sess-alpha',
                  kind: 'agent',
                  title: 'Session Alpha',
                  revision: 1,
                  labels: [],
                  archived: false,
                  pinned: false,
                  workspace: { path: '/tmp/alpha' },
                  createdAt: 1_800_000_000_000,
                  updatedAt: 1_800_000_000_000,
                },
                {
                  id: 'sess-beta',
                  kind: 'agent',
                  title: 'Session Beta',
                  revision: 1,
                  labels: [],
                  archived: false,
                  pinned: false,
                  workspace: { path: '/tmp/beta' },
                  createdAt: 1_799_000_000_000,
                  updatedAt: 1_799_000_000_000,
                },
              ],
              before: null,
              after: null,
            });
          }, 320);
        });
      }
      return null;
    },
    async subscribe(endpoint: string, method: string) {
      if (endpoint === 'agent' && method === 'watchSchedules') {
        let sent = false;
        return {
          next: () => {
            if (sent) return new Promise(() => {});
            sent = true;
            return Promise.resolve({
              kind: 'page',
              revision: 1,
              tasks: [
                {
                  id: 'sched-1',
                  revision: 1,
                  sessionId: 'room-1',
                  title: 'Daily standup digest',
                  workspacePath: '/tmp/workspace',
                  schedule: { kind: 'once', runAt: 1_800_000_000_000 },
                  timezone: 'UTC',
                  startsNewSession: false,
                  script: false,
                  approved: true,
                  status: 'active',
                  room: true,
                  nextFireAt: 1_800_000_000_000,
                  lastFireAt: null,
                  lastOutcome: null,
                  fireCount: 0,
                  createdAt: 1_799_000_000_000,
                  updatedAt: 1_799_000_000_000,
                  lastError: null,
                  pendingFire: null,
                },
              ],
              nextCursor: null,
            });
          },
          async close() {},
        };
      }
      return {
        next: () => new Promise(() => {}),
        async close() {},
      };
    },
    async command() {
      return { kind: 'accepted', operationId: 'op-1' };
    },
  } as unknown as UiHost);

  const roomSchedules = useRoomSchedules(
    host,
    () => 'room-1',
    () => roomSchedulesOpen(),
  );

  const owner = {
    sessionId: 'sess-1',
    async compact(prompt?: string) {
      submitted.set(`compact:${prompt ?? ''}`);
    },
  } as unknown as ConversationHandle;

  const session = {
    id: 'sess-1',
    title: 'Prompt test',
    revision: 3,
    labels: [],
    archived: false,
    pinned: false,
    workspace: { path: '/tmp/workspace' },
  };

  const library: Library = {
    items: savedItems,
    failure: signal<unknown>(null),
    requestEdit: () => () => {},
    takePendingEdit: () => null,
    save(next) {
      savedItems.set(next);
      const last = next[next.length - 1];
      if (last) submitted.set(`snippet:${JSON.stringify(last.value)}`);
    },
  };

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, padding: 12, gap: 8 }}>
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <Button accessibilityLabel="Open compact" onPress={() => mode.set('compact')}>
            <Text>Open compact</Text>
          </Button>
          <Button accessibilityLabel="Open compaction" onPress={() => mode.set('compaction')}>
            <Text>Open compaction</Text>
          </Button>
          <Button accessibilityLabel="Open system" onPress={() => mode.set('system')}>
            <Text>Open system</Text>
          </Button>
          <Button accessibilityLabel="Open snippets" onPress={() => mode.set('snippets')}>
            <Text>Open snippets</Text>
          </Button>
        </View>
        <Button accessibilityLabel="Show modal" onPress={() => showing.set(true)}>
          <Text>{hasOpenModalSurface() ? 'Modal mounted' : 'Modal gone'}</Text>
        </Button>
        <Button
          accessibilityLabel="Open uncontrolled dialog"
          onPress={() => {
            uncontrolledClosed.set(false);
            uncontrolledOpen.set(true);
          }}
        >
          <Text>{'Uncontrolled closed:' + String(uncontrolledClosed())}</Text>
        </Button>
        <Text>{reason()}</Text>
        <If when={uncontrolledOpen()}>
          <Dialog testID="uncontrolled" onClose={() => uncontrolledClosed.set(true)}>
            <Text>Uncontrolled dialog</Text>
          </Dialog>
        </If>
        <WindowDialog
          open={showing()}
          testID="controlled"
          startingClass="opacity-0 scale-96"
          endingClass="opacity-0 scale-96 duration-150"
          closeOnSwipe
          backdropTestID="scrim"
          backdropClass="bg-black"
          onOpenChange={(event) => {
            reason.set(event.reason);
            showing.set(event.open);
          }}
        >
          <Text>Controlled modal</Text>
        </WindowDialog>
        <Text testID="result">{submitted()}</Text>
        <If when={mode() === 'compact'}>
          <CompactDialog owner={owner} close={() => mode.set('idle')} />
        </If>
        <If when={mode() === 'compaction'}>
          <SessionCompactionPrompt
            session={session}
            current={() => mode() === 'compaction'}
            close={() => mode.set('idle')}
            change={async (action) => {
              if (action.kind === 'compaction_prompt') {
                submitted.set(`compaction:${action.prompt ?? ''}`);
              }
            }}
          />
        </If>
        <If when={mode() === 'system'}>
          <SessionSystemPrompt
            session={session}
            current={() => mode() === 'system'}
            close={() => mode.set('idle')}
            change={async (action) => {
              if (action.kind === 'system_prompt') {
                submitted.set(`system:${action.prompt ?? ''}`);
              }
            }}
          />
        </If>
        <If when={mode() === 'snippets'}>
          <LibrarySettings library={library} kind="snippet" input={undefined} />
        </If>
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8 }}>
          <Button
            accessibilityLabel="Open protected modal"
            onPress={() => protectedModalOpen.set(true)}
          >
            <Text>Open protected modal</Text>
          </Button>
          <Button
            accessibilityLabel="Open dismissible modal"
            onPress={() => dismissibleModalOpen.set(true)}
          >
            <Text>Open dismissible modal</Text>
          </Button>
          <Button accessibilityLabel="Start loading" onPress={() => saving.set(true)}>
            <Text>Start loading</Text>
          </Button>
          <Button accessibilityLabel="Stop loading" onPress={() => saving.set(false)}>
            <Text>Stop loading</Text>
          </Button>
          <Button
            emphasis="primary"
            loading={saving()}
            onPressDown={() => savePressEdges.update((n) => n + 1)}
            onPressUp={() => savePressEdges.update((n) => n + 1)}
            onPress={() => saveClicks.update((n) => n + 1)}
          >
            Save motion test
          </Button>
          <Button
            accessibilityLabel="Show toast"
            onPress={() => {
              lastToastId = toastStore.show({
                tone: 'info',
                message: 'Saved preferences',
                persistent: true,
              });
            }}
          >
            <Text>Show toast</Text>
          </Button>
          <Button
            accessibilityLabel="Dismiss toast"
            onPress={() => {
              if (lastToastId) toastStore.dismiss(lastToastId);
            }}
          >
            <Text>Dismiss toast</Text>
          </Button>
          <Button
            accessibilityLabel="Push stacked toasts"
            onPress={() => {
              stackedToastIds.length = 0;
              for (const label of ['Stack A', 'Stack B', 'Stack C', 'Stack D']) {
                stackedToastIds.push(
                  toastStore.show({
                    id: label.toLowerCase().replace(' ', '-'),
                    tone: 'info',
                    message: label,
                    persistent: true,
                  }),
                );
              }
            }}
          >
            <Text>Push stacked toasts</Text>
          </Button>
          <Button
            accessibilityLabel="Dismiss hidden toast"
            onPress={() => {
              const hiddenId = stackedToastIds[0];
              if (hiddenId) toastStore.dismiss(hiddenId);
            }}
          >
            <Text>Dismiss hidden toast</Text>
          </Button>
          <Button
            accessibilityLabel="Dismiss back toast"
            onPress={() => {
              const backId = stackedToastIds[2];
              if (backId) toastStore.dismiss(backId);
            }}
          >
            <Text>Dismiss back toast</Text>
          </Button>
          <Button accessibilityLabel="Open phase2 motion" onPress={() => phase2Open.set(true)}>
            <Text>Open phase2 motion</Text>
          </Button>
          <Button
            accessibilityLabel="Open room schedules"
            onPress={() => roomSchedulesOpen.set(true)}
          >
            <Text>Open room schedules</Text>
          </Button>
          <Button
            accessibilityLabel="Close room schedules"
            onPress={() => roomSchedulesOpen.set(false)}
          >
            <Text>Close room schedules</Text>
          </Button>
          <Button
            accessibilityLabel="Open recall search"
            onPress={() => {
              recallOpened.set('');
              recallOpen.set(true);
            }}
          >
            <Text>Open recall search</Text>
          </Button>
          <Button accessibilityLabel="Start mutex load" onPress={() => mutexPhase.set('loading')}>
            <Text>Start mutex load</Text>
          </Button>
          <Button accessibilityLabel="Finish mutex empty" onPress={() => mutexPhase.set('empty')}>
            <Text>Finish mutex empty</Text>
          </Button>
          <Button accessibilityLabel="Finish mutex failed" onPress={() => mutexPhase.set('failed')}>
            <Text>Finish mutex failed</Text>
          </Button>
        </View>
        <If when={phase2Open()}>
          <View style={{ gap: 8, position: 'relative', minHeight: 160 }}>
            <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
              <Button accessibilityLabel="Show latest pill" onPress={() => latestVisible.set(true)}>
                <Text>Show latest pill</Text>
              </Button>
              <Button
                accessibilityLabel="Hide latest pill"
                onPress={() => latestVisible.set(false)}
              >
                <Text>Hide latest pill</Text>
              </Button>
              <Button
                accessibilityLabel="Start reveal load"
                onPress={() => revealLoading.set(true)}
              >
                <Text>Start reveal load</Text>
              </Button>
              <Button
                accessibilityLabel="Stop reveal load"
                onPress={() => revealLoading.set(false)}
              >
                <Text>Stop reveal load</Text>
              </Button>
              <Button
                accessibilityLabel="Switch copy row"
                onPress={() => copyRowId.set(copyRowId() === 'a' ? 'b' : 'a')}
              >
                <Text>Switch copy row</Text>
              </Button>
              <Button
                accessibilityLabel="Append live message"
                onPress={() => showLiveRow.set(true)}
              >
                <Text>Append live message</Text>
              </Button>
              <Button
                accessibilityLabel="Fill search draft"
                onPress={() => searchDraft.set('query')}
              >
                <Text>Fill search draft</Text>
              </Button>
              <Button
                accessibilityLabel="Trigger field error"
                onPress={() => {
                  fieldError.set('Invalid token');
                  fieldErrorTick.update((n) => n + 1);
                }}
              >
                <Text>Trigger field error</Text>
              </Button>
              <Button accessibilityLabel="Clear field error" onPress={() => fieldError.set('')}>
                <Text>Clear field error</Text>
              </Button>
            </View>
            <Text>{'Latest activations:' + latestActivations()}</Text>
            <Text>{'Search draft:' + searchDraft()}</Text>
            <View
              testID="phase2-copy-slot"
              style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}
            >
              <MessageCopy
                row={() => makeRow(copyRowId(), copyRowId() === 'a' ? 'Row A text' : 'Row B text')}
                ownerKey={() => 'row/' + copyRowId()}
                sessionId="session-1"
                through={() => 1}
              />
              <SearchClearButton
                visible={searchDraft().length > 0}
                label="Clear phase2 search"
                onPress={() => searchDraft.set('')}
              />
            </View>
            <SettingsField
              label="API key"
              value=""
              change={() => {}}
              error={fieldError() || undefined}
              errorTick={fieldErrorTick()}
            />
            <View style={{ height: 48 }}>
              <LoadingReveal loading={revealLoading()} fallback={<Text>Skeleton fallback</Text>}>
                <Text>Loaded content</Text>
              </LoadingReveal>
            </View>
            <MessageRow
              testID="historical-message-row"
              item={() => makeRow('hist', 'Historical message')}
              ownerKey={() => 'row/hist'}
              sessionId="session-1"
              through={() => 1}
              toolMaxHeight={() => 200}
              previewImage={() => {}}
              openLink={async () => {}}
              userScroll={() => {}}
            />
            <If when={showLiveRow()}>
              <MessageRow
                testID="live-message-row"
                item={() => makeRow('live', 'Live incoming message')}
                ownerKey={() => 'row/live'}
                sessionId="session-1"
                through={() => 1}
                toolMaxHeight={() => 200}
                previewImage={() => {}}
                openLink={async () => {}}
                userScroll={() => {}}
                isLive={() => true}
              />
            </If>
            <ReturnToLatest
              visible={latestVisible()}
              activate={() => latestActivations.update((n) => n + 1)}
            />
          </View>
        </If>
        <Text>{delayedSpinner() ? 'Spinner visible' : 'Spinner hidden'}</Text>
        <Text>{`Save clicks:${saveClicks()} edges:${savePressEdges()}`}</Text>
        <ModalDialog
          open={protectedModalOpen()}
          size="form"
          backdropTestID="protected-scrim"
          onCancel={() => protectedModalOpen.set(false)}
        >
          <Text>Protected modal body</Text>
        </ModalDialog>
        <ModalDialog
          open={dismissibleModalOpen()}
          size="form"
          dismissOnBackdrop
          backdropTestID="dismissible-scrim"
          onCancel={() => dismissibleModalOpen.set(false)}
        >
          <Text>Dismissible modal body</Text>
        </ModalDialog>
        <If
          when={mutexLoading()}
          else={
            <>
              <If when={mutexPhase() === 'empty'}>
                <Text>Mutex empty state</Text>
              </If>
              <If when={mutexPhase() === 'failed'}>
                <Text>Mutex error state</Text>
              </If>
            </>
          }
        >
          <LoadingIndicator label="Mutex loading…" />
        </If>
        <RoomSchedulesDialog
          open={() => roomSchedulesOpen()}
          host={host}
          tasks={roomSchedules.tasks}
          loading={roomSchedules.loading}
          error={roomSchedules.error}
          onRetry={roomSchedules.retry}
          onNew={() => {}}
          onEdit={() => {}}
          onClose={() => roomSchedulesOpen.set(false)}
        />
        <Text>{'Recall opened:' + recallOpened()}</Text>
        <If when={recallOpen()}>
          <RecallSearch
            origin={null}
            open={async (_origin, target) => {
              recallOpened.set(target.ref.sessionId);
              return false;
            }}
            close={() => recallOpen.set(false)}
          />
        </If>
        <Toaster store={toastStore} />
      </View>
    </HostProvider>
  );
}

mount(() => {
  cleanup(registerHostUiRuntime(workbenchUiRuntime));
  return (
    <MakaUiProvider runtime={workbenchUiRuntime}>
      <Fixture />
    </MakaUiProvider>
  );
});
