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
  directoryStatus,
  hasOfflineMirror,
  hostById,
  hostConnectionProgress,
  hostListConnectionNotice,
  joinedServer,
  openAddComputerFlow,
  savedHosts,
} from '../../state/hostPool';
import {
  allInboxItems,
  hostInboxSync,
  inboxSnapshot,
  pendingSummary,
  pendingForHost,
  isInboxItemBusy,
  refreshAllInboxes,
  refreshHostInbox,
  respondInboxItem,
  type InboxItem,
} from '../../state/inbox';
import { hapticSelection } from '../../state/preferences';
import { pendingDirectoryNotice, pendingRows } from '../../state/pendingSummary';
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
  const canRespond = (item: InboxItem) =>
    lifecycle() === 'active' &&
    network().online &&
    activeHostInfo(item.rootId)?.generation === item.generation &&
    hostInboxSync(item.rootId).kind === 'idle';
  const pullRefreshing = signal(false);
  const handleRefresh = () => {
    if (pullRefreshing()) return;
    pullRefreshing.set(true);
    void refreshAllInboxes().finally(() => {
      pullRefreshing.set(false);
    });
  };
  const expandedHosts = signal(false);
  const unsynced = computed(() =>
    savedHosts().filter(({ rootId }) => pendingForHost(rootId).kind !== 'ready'),
  );
  const directoryNotice = computed(() =>
    pendingDirectoryNotice(joinedServer()?.sync, savedHosts(), unsynced()),
  );
  const requests = computed(() => pendingRows(allInboxItems(), unsynced()));
  const retryable = computed(() =>
    unsynced().filter(({ rootId }) =>
      activeHostInfo(rootId)
        ? hostInboxSync(rootId).kind === 'failed'
        : !hostConnectionProgress(rootId),
    ),
  );
  const retry = () => {
    for (const { rootId } of retryable()) {
      if (activeHostInfo(rootId)) refreshHostInbox(rootId, true);
      else void connectSavedHost(rootId);
    }
  };
  const syncing = ({ rootId }: { rootId: string }) =>
    hostConnectionProgress(rootId) || hostInboxSync(rootId).kind === 'syncing';
  const initialLoading = () =>
    pendingSummary().kind === 'unknown' &&
    allInboxItems().length === 0 &&
    !pullRefreshing() &&
    network().online &&
    savedHosts().length > 0 &&
    savedHosts().every(syncing);
  const initialConnectionTitle = () => {
    const hosts = savedHosts();
    if (platform.os !== 'android' || hosts.length !== 1) return;
    const notice = hostListConnectionNotice(hosts[0].rootId, false);
    return notice?.kind === 'progress' ? notice.title : undefined;
  };
  const emptyTitle = () => {
    const summary = pendingSummary();
    if (!savedHosts().length || cachedItems().length > 0) return '';
    if (summary.kind === 'ready') return tr('No pending requests');
    return summary.ready
      ? tr('No pending requests on synced computers')
      : tr('Sync to see pending requests');
  };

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
    const index = requests().live.findIndex(({ key }) => key === item.key);
    if (!canRespond(item) || index < 0 || feedback.outcome()?.item.key === item.key) return;
    const result = await respondInboxItem(item, answer, props.active);
    const accepted = approvalOutcome(result?.outcome);
    if (accepted !== null) deferred.set({ item, index, accepted });
  };

  const inCategory = (list: InboxItem[]) => {
    if (category() === 'questions') {
      return list.filter(isQuestion);
    }
    if (category() === 'approvals') {
      return list.filter((item) => !isQuestion(item));
    }
    return list;
  };

  const filteredItems = (previous: Receipt | null) => {
    const list = requests().live;
    if (!previous || list.some(({ key }) => previous.item.key === key)) return inCategory(list);
    const withReceipt = [...list];
    withReceipt.splice(previous.index, 0, previous.item);
    return inCategory(withReceipt);
  };
  const visibleItems = computed(() => filteredItems(feedback.outcome()));
  const cachedItems = computed(() => inCategory(requests().cached));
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
    const all = requests().live;
    const exact = pendingSummary().kind === 'ready';
    const qCount = all.filter(isQuestion).length;
    const aCount = all.length - qCount;
    return [
      { id: 'all', label: tr('All'), count: exact ? all.length : undefined },
      { id: 'approvals', label: tr('Approvals'), count: exact ? aCount : undefined },
      { id: 'questions', label: tr('Questions'), count: exact ? qCount : undefined },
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
          <If when={network().online && !initialLoading() && !pullRefreshing()}>
            <If when={directoryNotice() === 'blocking'}>
              <BannerNotice
                title={directoryStatus()!}
                actionLabel={tr('Retry')}
                onAction={handleRefresh}
              />
            </If>
            <If when={directoryNotice() === 'source'}>
              <InsetGroup>
                <GroupRow
                  title={tr('Maka Server')}
                  subtitle={
                    joinedServer()?.sync === 'accessDenied' ? directoryStatus() : tr('Not synced')
                  }
                  value={tr('Retry')}
                  multiline
                  onPress={handleRefresh}
                />
              </InsetGroup>
            </If>
            <If when={unsynced().length > 1}>
              <If when={!expandedHosts() && retryable().length > 0}>
                <BannerNotice
                  tone="warning"
                  title={
                    pendingSummary().kind === 'failed'
                      ? tr('Could not sync Pending')
                      : tr('Pending count may be incomplete')
                  }
                  actionLabel={
                    retryable().some(({ rootId }) => !activeHostInfo(rootId))
                      ? tr('Reconnect')
                      : tr('Retry')
                  }
                  onAction={retry}
                />
              </If>
              <InsetGroup>
                <GroupRow
                  title={tr('Unsynced computers: {count}', {
                    count: formatCount(unsynced().length),
                  })}
                  subtitle={
                    !expandedHosts() && unsynced().every(syncing) ? tr('Syncing…') : undefined
                  }
                  value={expandedHosts() ? tr('Hide') : tr('Show')}
                  multiline
                  onPress={() => expandedHosts.set(!expandedHosts())}
                />
              </InsetGroup>
            </If>
            <If when={unsynced().length === 1 || (unsynced().length > 1 && expandedHosts())}>
              <HostListNotices
                showOffline
                hosts={savedHosts()}
                sync={(id) =>
                  pendingForHost(id).kind === 'ready' ? { kind: 'idle' } : hostInboxSync(id)
                }
                syncErrorTitle={tr('Could not sync Pending')}
                onRetry={(rootId) => refreshHostInbox(rootId, true)}
                showSyncProgress
              />
            </If>
          </If>
          <If when={!savedHosts().length}>
            <EmptyState
              icon="laptop"
              title={tr('Connect your computer to chat and track tasks.')}
              actionTitle={tr('Add Computer')}
              onAction={openAddComputerFlow}
            />
          </If>
          <If
            when={visibleItems().length > 0}
            else={
              <If
                when={initialLoading()}
                else={
                  <If
                    when={requests().live.length > 0}
                    else={
                      <If when={emptyTitle()}>
                        <View style={{ flex: 1, justifyContent: 'center' }}>
                          <EmptyState
                            icon={pendingSummary().kind === 'ready' ? 'checkCircle' : 'laptop'}
                            tint={pendingSummary().kind === 'ready' ? 'success' : 'muted'}
                            title={emptyTitle()}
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
                        actionTitle={
                          pendingSummary().kind === 'ready'
                            ? tr('All') + ' · ' + formatCount(allInboxItems().length)
                            : tr('All')
                        }
                        onAction={() => selectCategory('all')}
                      />
                    </View>
                  </If>
                }
              >
                <If when={initialConnectionTitle()}>
                  {(title) => <BannerNotice tone="info" title={title()} />}
                </If>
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
          <If when={cachedItems().length > 0}>
            <InsetGroup header={tr('Read-only')}>
              <Each of={cachedItems()} key={(item) => item.key}>
                {(item, index) => (
                  <GroupRow
                    title={item().sessionTitle}
                    subtitle={item().hostName + ' · ' + interactionBadge(item().summary.kind)}
                    multiline
                    accessible
                    accessibilityLabel={item().sessionTitle + ' · ' + tr('Read-only')}
                    divider={index() < cachedItems().length - 1}
                  />
                )}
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
