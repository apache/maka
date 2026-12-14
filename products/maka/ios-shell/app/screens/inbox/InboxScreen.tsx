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

import { computed, platform, safeAreaInsets, Scroll, signal, View, token } from 'nsh';
import { NavPage } from 'nsh/base';
import { SegmentedControl } from 'nsh-system-controls';
import {
  approvalControls,
  approvalDetail,
  approvalOutcome,
  interactionBadge,
  interactionTitle,
} from '../../approval';
import { approvalFeedback } from '../../ui/ApprovalCard';
import { tr } from '../../locale';
import { hostListStatus, savedHosts } from '../../state/hostPool';
import {
  allInboxItems,
  hostInboxSync,
  isInboxItemBusy,
  refreshAllInboxes,
  refreshHostInbox,
  respondInboxItem,
  type InboxItem,
} from '../../state/inbox';
import { hapticSelection } from '../../state/preferences';
import { spacing } from '../../theme/tokens';
import {
  ApprovalCard,
  EmptyState,
  InsetGroup,
  ScopePills,
  ScreenHeader,
  type ScopePillItem,
} from '../../ui';

import { HostListNotices } from '../../ui/HostListNotices';
import { ListSkeleton } from '../../ui/Skeleton';

type CategoryFilter = 'all' | 'approvals' | 'questions';

export function InboxScreen(props: { onOpenItem: (item: InboxItem) => void }) {
  const insets = safeAreaInsets();
  const category = signal<CategoryFilter>('all');
  const listStatus = computed(() => hostListStatus(savedHosts()));
  const allCaughtUp = () =>
    (listStatus() === 'empty' || listStatus() === 'connected') &&
    savedHosts().every(({ rootId }) => hostInboxSync(rootId).kind === 'idle');
  const anyHostUnhealthy = () =>
    (savedHosts().length > 0 && listStatus() !== 'connected') ||
    savedHosts().some(({ rootId }) => hostInboxSync(rootId).kind === 'failed');
  const pullRefreshing = signal(false);
  const pullKeepCaughtUp = signal(false);
  const handleRefresh = () => {
    if (pullRefreshing()) return;
    pullKeepCaughtUp.set(allCaughtUp());
    pullRefreshing.set(true);
    void refreshAllInboxes().finally(() => {
      pullRefreshing.set(false);
      pullKeepCaughtUp.set(false);
    });
  };
  const initialLoading = () =>
    allInboxItems().length === 0 &&
    !pullRefreshing() &&
    (listStatus() === 'connecting' ||
      savedHosts().some(({ rootId }) => hostInboxSync(rootId).kind === 'syncing'));
  const showCaughtUp = () =>
    allCaughtUp() || (pullRefreshing() && pullKeepCaughtUp() && !anyHostUnhealthy());

  const feedback = approvalFeedback<{ item: InboxItem; index: number; accepted: boolean }>();
  const respond = async (
    item: InboxItem,
    answer: Record<string, unknown>,
    kind: 'success' | 'warning',
  ) => {
    const index = allInboxItems().findIndex(({ key }) => key === item.key);
    const result = await respondInboxItem(item, answer);
    const accepted = approvalOutcome(result?.outcome);
    if (accepted !== null) feedback.show({ item, index, accepted });
  };

  const visibleItems = () => {
    const previous = feedback.outcome();
    const list = [...allInboxItems()];
    if (previous && !list.some(({ key }) => previous.item.key === key))
      list.splice(Math.max(0, previous.index), 0, previous.item);
    if (category() === 'questions') {
      return list.filter((i) => i.summary.kind === 'question');
    }
    if (category() === 'approvals') {
      return list.filter((i) => i.summary.kind !== 'question');
    }
    return list;
  };

  const categoryItems = (): ScopePillItem[] => {
    const all = allInboxItems();
    const qCount = all.filter((i) => i.summary.kind === 'question').length;
    const aCount = all.length - qCount;
    return [
      { id: 'all', label: tr('All'), count: all.length },
      { id: 'approvals', label: tr('Approvals'), count: aCount },
      { id: 'questions', label: tr('Questions'), count: qCount },
    ];
  };

  return (
    <NavPage
      style={{ flex: 1 }}
      title={tr('Pending')}
      headerLargeTitle
      headerTransparent
      headerBackgroundOnScroll
      headerShadowVisible={false}
      header={<ScreenHeader title={tr('Pending')} large />}
    >
      <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
        <Scroll
          refreshing={pullRefreshing()}
          onRefresh={handleRefresh}
          style={{ flex: 1 }}
          contentStyle={{
            flexGrow: 1,
            paddingTop: 8,
            paddingBottom: insets().bottom + spacing.tabBarClearance,
          }}
        >
          <If
            when={platform.os === 'ios'}
            else={
              <ScopePills
                items={categoryItems()}
                selectedId={category()}
                onSelect={(id) => {
                  hapticSelection();
                  category.set(id as CategoryFilter);
                }}
              />
            }
          >
            <View style={{ paddingHorizontal: spacing.pageX, marginBottom: 12 }}>
              <SegmentedControl
                items={categoryItems().map((item) => ({ title: item.label }))}
                selectedIndex={categoryItems().findIndex((item) => item.id === category())}
                onChange={({ index }) => {
                  hapticSelection();
                  category.set(categoryItems()[index].id as CategoryFilter);
                }}
              />
            </View>
          </If>
          <HostListNotices
            hosts={savedHosts()}
            sync={hostInboxSync}
            syncErrorTitle={tr('Could not sync Pending')}
            onRetry={(rootId) => refreshHostInbox(rootId, true)}
            showSyncProgress={
              !pullRefreshing() && (allInboxItems().length > 0 || savedHosts().length > 1)
            }
          />
          <If
            when={visibleItems().length > 0}
            else={
              <If
                when={initialLoading()}
                else={
                  <If
                    when={showCaughtUp()}
                    else={
                      <If when={listStatus() === 'offline'}>
                        <View style={{ flex: 1, justifyContent: 'center' }}>
                          <EmptyState
                            icon="laptop"
                            tint="muted"
                            title={
                              savedHosts().length === 1
                                ? tr('{name} is offline', { name: savedHosts()[0].hostName })
                                : tr('Computer is offline')
                            }
                          />
                        </View>
                      </If>
                    }
                  >
                    <View style={{ flex: 1, justifyContent: 'center' }}>
                      <EmptyState
                        icon="checkCircle"
                        tint="success"
                        title={tr('All caught up')}
                        subtitle={
                          savedHosts().length > 1
                            ? tr(
                                'No approvals or questions are waiting across your connected computers.',
                              )
                            : tr('No approvals or questions are waiting.')
                        }
                      />
                    </View>
                  </If>
                }
              >
                <ListSkeleton />
              </If>
            }
          >
            <InsetGroup header={tr('Waiting for your response')}>
              <Each of={visibleItems()} key={(item) => item.key}>
                {(item, index) => {
                  const detail = () =>
                    item().record ? approvalDetail(item().record!.request) : {};
                  const controls = () => approvalControls(item().record?.request);
                  const allow = () => controls().primary;
                  const allowSession = () => controls().session;
                  const deny = () => controls().deny;
                  const source = () =>
                    [
                      savedHosts().length > 1 ? item().hostName : '',
                      item().workspaceName || item().sessionTitle,
                    ]
                      .filter(Boolean)
                      .join(' · ');
                  return (
                    <ApprovalCard
                      badge={interactionBadge(item().summary.kind)}
                      sourceLine={source()}
                      title={interactionTitle(item().record?.request, item().sessionTitle)}
                      detail={[detail().command, detail().permissions].filter(Boolean).join('\n')}
                      monospaceDetail={!detail().permissions}
                      busy={isInboxItemBusy(item().key)}
                      allowLabel={allow()?.label}
                      accepted={
                        feedback.outcome()?.item.key === item().key
                          ? feedback.outcome()?.accepted
                          : undefined
                      }
                      onAllowSession={
                        allowSession()
                          ? () => void respond(item(), allowSession()!, 'success')
                          : undefined
                      }
                      denyLabel={deny() ? tr('Deny') : undefined}
                      onAllow={
                        allow() ? () => void respond(item(), allow()!.answer, 'success') : undefined
                      }
                      onDeny={deny() ? () => void respond(item(), deny()!, 'warning') : undefined}
                      onPress={
                        feedback.outcome()?.item.key === item().key
                          ? undefined
                          : () => props.onOpenItem(item())
                      }
                      divider={index() < visibleItems().length - 1}
                    />
                  );
                }}
              </Each>
            </InsetGroup>
          </If>
        </Scroll>
      </View>
    </NavPage>
  );
}
