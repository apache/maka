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

import {
  cleanup,
  computed,
  effect,
  lifecycle,
  network,
  platform,
  safeAreaInsets,
  screenReaderEnabled,
  Scroll,
  setAccessibilityFocus,
  signal,
  View,
  type ViewRef,
  token,
  untracked,
} from 'nsh';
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
import { formatCount, tr } from '../../locale';
import { hasAgentEndpoint, type AgentQuestionItem } from '../../bridge';
import { questionDraft, QuestionForm } from '../../ui/QuestionForm';
import { BannerNotice } from '../../ui/BannerNotice';
import {
  activeHostInfo,
  connectSavedHost,
  hasOfflineMirror,
  hostById,
  hostConnectionProgress,
  hostStatusText,
  manualHostConnection,
  openAddComputerFlow,
  savedHosts,
} from '../../state/hostPool';
import {
  allInboxItems,
  hostInboxSync,
  inboxSnapshot,
  isInboxItemBusy,
  refreshAllInboxes,
  refreshHostInbox,
  respondInboxItem,
  type InboxItem,
} from '../../state/inbox';
import { hapticSelection } from '../../state/preferences';
import { spacing } from '../../theme/tokens';
import {
  ActionButton,
  ApprovalCard,
  EmptyState,
  GroupRow,
  InsetGroup,
  ScopePills,
  ScreenHeader,
  type ScopePillItem,
} from '../../ui';

import { HostListNotices } from '../../ui/HostListNotices';
import { ListSkeleton } from '../../ui/Skeleton';

const isQuestion = ({ summary }: InboxItem) =>
  summary.kind === 'question' || summary.kind === 'form';

type CategoryFilter = 'all' | 'approvals' | 'questions';

export function InboxScreen(props: {
  active: () => boolean;
  bottomPadding: number;
  onOpenItem: (item: InboxItem) => void;
  onOpenConversation: (rootId: string, sessionId: string, hostName: string) => void;
}) {
  const insets = safeAreaInsets();
  const category = signal<CategoryFilter>('all');
  const drafts = new Map<string, { rootId: string; draft: ReturnType<typeof questionDraft> }>();
  const draftFor = (item: InboxItem) => {
    let entry = drafts.get(item.key);
    if (!entry) {
      entry = { rootId: item.rootId, draft: questionDraft() };
      drafts.set(item.key, entry);
    }
    return entry.draft;
  };
  effect(() => {
    const hosts = new Set(savedHosts().map(({ rootId }) => rootId));
    const snapshot = inboxSnapshot();
    const pendingByHost = new Map<string, Set<string>>();
    for (const [key, entry] of drafts) {
      if (!hosts.has(entry.rootId)) {
        drafts.delete(key);
        continue;
      }
      const items = snapshot[entry.rootId];
      if (!items) continue;
      let pending = pendingByHost.get(entry.rootId);
      if (!pending) {
        pending = new Set(items.map((item) => item.key));
        pendingByHost.set(entry.rootId, pending);
      }
      if (!pending.has(key)) drafts.delete(key);
    }
  });
  const selectCategory = (id: string) => {
    hapticSelection(category(), id);
    category.set(id as CategoryFilter);
  };
  const allAvailable = computed(
    () =>
      network().online &&
      savedHosts().length > 0 &&
      savedHosts().every(
        ({ rootId }) =>
          hasAgentEndpoint(activeHostInfo(rootId)) && hostInboxSync(rootId).kind !== 'failed',
      ),
  );
  const allCaughtUp = () =>
    allAvailable() && savedHosts().every(({ rootId }) => hostInboxSync(rootId).kind === 'idle');
  const canRespond = (item: InboxItem) =>
    lifecycle() === 'active' &&
    network().online &&
    activeHostInfo(item.rootId)?.generation === item.generation &&
    hostInboxSync(item.rootId).kind === 'idle';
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
    network().online &&
    savedHosts().some(
      ({ rootId }) => hostConnectionProgress(rootId) || hostInboxSync(rootId).kind === 'syncing',
    );
  const showCaughtUp = () =>
    allCaughtUp() || (pullRefreshing() && pullKeepCaughtUp() && allAvailable());

  type Receipt = { item: InboxItem; index: number; accepted: boolean };
  const feedback = approvalFeedback<Receipt>();
  const deferred = signal<Receipt | null>(null);
  effect(() => {
    const receipt = deferred();
    if (!receipt || !props.active() || lifecycle() !== 'active') return;
    deferred.set(null);
    feedback.show(receipt);
  });
  const respond = async (item: InboxItem, answer: Record<string, unknown>) => {
    const index = allInboxItems().findIndex(({ key }) => key === item.key);
    if (!canRespond(item) || index < 0 || feedback.outcome()?.item.key === item.key) return;
    const result = await respondInboxItem(item, answer, props.active);
    const accepted = approvalOutcome(result?.outcome);
    if (accepted !== null) deferred.set({ item, index, accepted });
  };

  const filteredItems = (previous: Receipt | null) => {
    const list = previous ? [...allInboxItems()] : allInboxItems();
    if (previous && !list.some(({ key }) => previous.item.key === key))
      list.splice(Math.max(0, previous.index), 0, previous.item);
    if (category() === 'questions') {
      return list.filter(isQuestion);
    }
    if (category() === 'approvals') {
      return list.filter((item) => !isQuestion(item));
    }
    return list;
  };

  const visibleItems = computed(() => filteredItems(feedback.outcome()));
  let filters: ViewRef | undefined;
  const headings = new Map<string, ViewRef>();
  let previousReceipt: Receipt | null = null;
  effect(() => {
    const dismissed = previousReceipt;
    previousReceipt = feedback.outcome();
    if (
      !dismissed ||
      previousReceipt ||
      !props.active() ||
      lifecycle() !== 'active' ||
      !screenReaderEnabled()
    )
      return;
    const rows = untracked(() => filteredItems(dismissed));
    const index = rows.findIndex(({ key }) => key === dismissed.item.key);
    if (index < 0) return;
    const next = rows[index + 1] ?? rows[index - 1];
    const target = (next && headings.get(next.key)) ?? filters;
    if (target) setAccessibilityFocus(target);
  });

  const categoryItems = computed<ScopePillItem[]>(() => {
    const all = allInboxItems();
    const qCount = all.filter(isQuestion).length;
    const aCount = all.length - qCount;
    return [
      { id: 'all', label: tr('All'), count: all.length },
      { id: 'approvals', label: tr('Approvals'), count: aCount },
      { id: 'questions', label: tr('Questions'), count: qCount },
    ];
  });

  return (
    <NavPage
      style={{ flex: 1 }}
      title={tr('Pending')}
      headerLargeTitle={platform.os !== 'ios'}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      header={<ScreenHeader title={tr('Pending')} large />}
    >
      <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
        <Scroll
          keyboardShouldPersistTaps="handled"
          refreshing={pullRefreshing()}
          onRefresh={handleRefresh}
          style={{ flex: 1 }}
          contentStyle={{
            flexGrow: 1,
            paddingTop: 8,
            paddingLeft: platform.os === 'android' ? insets().left : undefined,
            paddingRight: platform.os === 'android' ? insets().right : undefined,
            paddingBottom: props.bottomPadding,
          }}
        >
          <If
            when={platform.os === 'ios'}
            else={
              <ScopePills
                items={categoryItems()}
                selectedId={category()}
                onSelect={selectCategory}
              />
            }
          >
            <View style={{ paddingHorizontal: spacing.pageX, marginBottom: 12 }}>
              <SegmentedControl
                ref={(node) => (filters = node)}
                items={categoryItems().map((item) => ({
                  title: item.count ? item.label + ' ' + formatCount(item.count) : item.label,
                }))}
                selectedIndex={categoryItems().findIndex((item) => item.id === category())}
                onChange={({ index }) => selectCategory(categoryItems()[index].id)}
              />
            </View>
          </If>
          <If when={!savedHosts().length}>
            <EmptyState
              icon="laptop"
              title={tr('Connect your computer to chat and track tasks.')}
              actionTitle={tr('Add Computer')}
              onAction={openAddComputerFlow}
            />
          </If>
          <If when={network().online} else={<BannerNotice title={tr('Offline')} />}>
            <Each of={savedHosts()} key={(host) => host.rootId}>
              {(host) => (
                <If when={!activeHostInfo(host().rootId) && !manualHostConnection(host().rootId)}>
                  <BannerNotice
                    source={host().hostName}
                    title={hostStatusText(host().rootId)}
                    actionLabel={
                      hostConnectionProgress(host().rootId) ? tr('Reconnecting…') : tr('Connect')
                    }
                    actionDisabled={!!hostConnectionProgress(host().rootId)}
                    onAction={() => void connectSavedHost(host().rootId)}
                  />
                </If>
              )}
            </Each>
            <HostListNotices
              hosts={savedHosts()}
              sync={hostInboxSync}
              syncErrorTitle={tr('Could not sync Pending')}
              onRetry={(rootId) => refreshHostInbox(rootId, true)}
              showSyncProgress={
                !pullRefreshing() && (allInboxItems().length > 0 || savedHosts().length > 1)
              }
            />
          </If>
          <If
            when={visibleItems().length > 0}
            else={
              <If
                when={initialLoading()}
                else={
                  <If
                    when={allInboxItems().length > 0}
                    else={
                      <If when={showCaughtUp()}>
                        <View style={{ flex: 1, justifyContent: 'center' }}>
                          <EmptyState
                            icon="checkCircle"
                            tint="success"
                            title={tr('All caught up')}
                          />
                        </View>
                      </If>
                    }
                  >
                    <View style={{ flex: 1, justifyContent: 'center' }}>
                      <EmptyState
                        icon="search"
                        tint="muted"
                        title={tr('No matches')}
                        actionTitle={tr('All') + ' · ' + formatCount(allInboxItems().length)}
                        onAction={() => selectCategory('all')}
                      />
                    </View>
                  </If>
                }
              >
                <ListSkeleton />
              </If>
            }
          >
            <InsetGroup>
              <Each of={visibleItems()} key={(item) => item.key}>
                {(item, index) => {
                  const expanded = signal(false);
                  const key = item().key;
                  cleanup(() => headings.delete(key));
                  const detail = () =>
                    item().record ? approvalDetail(item().record!.request) : {};
                  const controls = () => approvalControls(item().record?.request);
                  const allow = () => controls().primary;
                  const allowSession = () => controls().session;
                  const deny = () => controls().deny;
                  const busy = () => !canRespond(item()) || isInboxItemBusy(key);
                  const questions = () => {
                    const request = item().record?.request;
                    return request?.kind === 'question' ? request.questions : undefined;
                  };
                  const openSource = () => {
                    const { rootId, sessionId, hostName } = item();
                    props.onOpenConversation(rootId, sessionId, hostName);
                  };
                  return (
                    <View>
                      <GroupRow
                        title={item().sessionTitle}
                        subtitle={[item().homeRoomTitle, item().hostName, item().workspaceName]
                          .filter(Boolean)
                          .join(' · ')}
                        accessibilityLabel={tr('Open Conversation') + ' · ' + item().sessionTitle}
                        chevron
                        disabled={
                          !(network().online && hasAgentEndpoint(activeHostInfo(item().rootId))) &&
                          !hasOfflineMirror(hostById(item().rootId))
                        }
                        onPress={openSource}
                      />
                      <ApprovalCard
                        headingRef={(node) => headings.set(key, node)}
                        focusOutcome={props.active}
                        badge={interactionBadge(item().summary.kind)}
                        title={
                          expanded() && questions()
                            ? ''
                            : interactionTitle(item().record?.request, tr('Review on Desktop'))
                        }
                        detail={[detail().command, detail().permissions].filter(Boolean).join('\n')}
                        monospaceDetail={!detail().permissions}
                        busy={busy()}
                        allowLabel={allow()?.label}
                        accepted={
                          feedback.outcome()?.item.key === item().key
                            ? feedback.outcome()?.accepted
                            : undefined
                        }
                        onAllowSession={
                          allowSession() ? () => void respond(item(), allowSession()!) : undefined
                        }
                        denyLabel={deny() ? tr('Deny') : undefined}
                        onAllow={allow() ? () => void respond(item(), allow()!.answer) : undefined}
                        onDeny={deny() ? () => void respond(item(), deny()!) : undefined}
                        onPress={
                          feedback.outcome()?.item.key === item().key
                            ? undefined
                            : () => props.onOpenItem(item())
                        }
                        divider={index() < visibleItems().length - 1}
                      >
                        <If when={questions()}>
                          <InboxQuestion
                            expanded={expanded()}
                            toggle={() => expanded.update((value) => !value)}
                            questions={questions()!}
                            draft={draftFor(item())}
                            busy={busy()}
                            submit={(answer) => void respond(item(), answer)}
                          />
                        </If>
                      </ApprovalCard>
                    </View>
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

function InboxQuestion(props: {
  expanded: boolean;
  toggle: () => void;
  questions: AgentQuestionItem[];
  draft: ReturnType<typeof questionDraft>;
  busy: boolean;
  submit: (answer: Record<string, unknown>) => void;
}) {
  return (
    <View style={{ gap: 10 }}>
      <ActionButton
        title={props.expanded ? tr('Hide') : tr('Reply')}
        variant="secondary"
        onPress={props.toggle}
      />
      <If when={props.expanded}>
        <QuestionForm
          headingRef={(node) => {
            if (screenReaderEnabled()) setAccessibilityFocus(node);
          }}
          insetSubmit={false}
          draft={props.draft}
          questions={props.questions}
          busy={props.busy}
          submit={props.submit}
        />
      </If>
    </View>
  );
}
