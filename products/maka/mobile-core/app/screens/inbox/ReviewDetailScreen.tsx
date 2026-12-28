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
  keyboardFrame,
  lifecycle,
  network,
  reduceMotion,
  safeAreaInsets,
  Scroll,
  type ScrollRef,
  signal,
  Text,
  token,
  untracked,
  View,
} from 'nsh';
import { NavPage } from 'nsh/base';
import {
  approvalControls,
  approvalDetail,
  approvalOutcome,
  interactionBadge,
  interactionTitle,
} from '../../approval';
import {
  hostQuery,
  watchHost,
  hasAgentEndpoint,
  type AgentDeliveryPage,
  type AgentInteractionRecord,
} from '../../bridge';
import { ApprovalActions, ApprovalOutcome, stackApprovalActions } from '../../ui/ApprovalCard';
import { QuestionFields, questionDraft } from '../../ui/QuestionForm';
import { tr } from '../../locale';
import {
  activeHostInfo,
  hostById,
  connectSavedHost,
  hostConnectionProgress,
  hostStatusText,
  hasOfflineMirror,
} from '../../state/hostPool';
import {
  dismissInboxRequest,
  isInboxItemBusy,
  pendingInboxResponse,
  respondInboxItem,
  type InboxItem,
} from '../../state/inbox';
import { spacing, type } from '../../theme/tokens';
import { ActionButton, GroupRow, Icon, InsetGroup, ScreenHeader } from '../../ui';
import { BannerNotice } from '../../ui/BannerNotice';
import { glassSurfaceStyle } from '../../ui/Glass';

let reviewSequence = 0;

export function ReviewDetailScreen(props: {
  item: InboxItem;
  active: () => boolean;
  onBack: () => void;
  onOpenConversation: (
    rootId: string,
    sessionId: string,
    hostName: string,
    sessionTitle: string,
  ) => void;
}) {
  const draft = questionDraft();
  const hostName = () => hostById(props.item.rootId)?.hostName ?? props.item.hostName;
  const liveRecord = signal<AgentInteractionRecord | null>(props.item.record);
  const { rootId, sessionId, requestId } = props.item;
  const connection = computed(() => activeHostInfo(rootId));
  const availableGeneration = computed(() =>
    network().online && hasAgentEndpoint(connection()) ? connection()?.generation : undefined,
  );
  const online = () => availableGeneration() !== undefined;
  const retry = signal(0);
  type Sync =
    | { kind: 'loading' | 'missing' }
    | { kind: 'ready'; generation: number }
    | { kind: 'failed'; error: string };
  const sync = signal<Sync>({ kind: 'loading' });
  const failure = () => {
    const status = sync();
    return status.kind === 'failed' ? status.error : undefined;
  };
  const outcome = () => liveRecord()?.outcome;
  const resolved = computed(() => !!outcome());
  const openedPending = !resolved();
  const local = signal(false);
  const decision = () => approvalOutcome(outcome());
  const resultTitle = () => {
    if (outcome()?.kind === 'closure') return tr('Request is unavailable');
    if (decision() === null) return local() ? tr('Done') : tr('Already resolved on another device');
    if (local()) return decision() ? tr('Allowed') : tr('Denied');
    return decision() ? tr('Approved on another device') : tr('Denied on another device');
  };
  const req = () => liveRecord()?.request;
  const busy = () => isInboxItemBusy(props.item.key);
  const ready = () => {
    const status = sync();
    return status.kind === 'ready' && status.generation === availableGeneration() && !resolved();
  };
  const input = { sessionId, after: 0 };
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });
  effect(() => {
    retry();
    const generation = availableGeneration();
    if (resolved() || generation === undefined || !props.active() || lifecycle() !== 'active')
      return;
    let read = 0;
    const fail = (cause: unknown) => {
      ++read;
      sync.set({ kind: 'failed', error: cause instanceof Error ? cause.message : String(cause) });
    };
    const refresh = async () => {
      const request = ++read;
      sync.set({ kind: 'loading' });
      try {
        const pending = pendingInboxResponse(props.item.key);
        const receipt = pending && (await pending);
        if (read !== request) return;
        const latest =
          receipt ??
          (await hostQuery<AgentInteractionRecord | null>(
            'agent',
            'interaction',
            { sessionId, requestId },
            rootId,
            generation,
          ));
        if (read !== request || connection()?.generation !== generation) return;
        const original = props.item.record?.execution;
        if (
          latest &&
          original &&
          (latest.execution.runId !== original.runId || latest.execution.turnId !== original.turnId)
        ) {
          liveRecord.set(null);
          sync.set({ kind: 'missing' });
          return;
        }
        if (receipt) local.set(true);
        else if (!latest || latest.outcome) dismissInboxRequest(rootId, sessionId, requestId);
        liveRecord.set(latest);
        sync.set(latest ? { kind: 'ready', generation } : { kind: 'missing' });
      } catch (cause) {
        if (read === request && connection()?.generation === generation) fail(cause);
      }
    };
    const stop = watchHost<AgentDeliveryPage>(
      rootId,
      generation,
      'review:' + ++reviewSequence,
      'watch',
      input,
      (page) => {
        if (page.kind === 'room') input.after = page.through;
        if (page.kind === 'events') input.after = page.nextAfter;
        if (page.kind === 'interactions' && !busy()) void refresh();
      },
      fail,
    );
    untracked(() => void refresh());
    cleanup(() => {
      ++read;
      stop();
      sync.set({ kind: 'loading' });
    });
  });

  const title = () => {
    const request = req();
    if (request?.kind === 'form') return request.message;
    return interactionTitle(request, props.item.sessionTitle);
  };

  const scopeDetail = () => {
    const request = req();
    if (request?.kind === 'form' || request?.kind === 'system_permission')
      return { permissions: tr('Review on Desktop'), command: undefined };
    return request ? approvalDetail(request) : {};
  };
  const controls = () => approvalControls(req());

  const submitAnswer = async (payload: Record<string, unknown>) => {
    if (
      !props.active() ||
      lifecycle() !== 'active' ||
      !ready() ||
      busy() ||
      (questions() && !draft.canSubmit())
    )
      return;
    const result = await respondInboxItem(props.item, payload, props.active);
    if (disposed) return;
    if (!result) {
      retry.update((n) => n + 1);
      return;
    }
    local.set(true);
    liveRecord.set(result);
    if (questions() && props.active()) props.onBack();
  };

  const questions = () => {
    const r = req();
    return r?.kind === 'question' ? r.questions : null;
  };

  const showActions = () => ready() && (questions() || controls().primary || controls().deny);

  return (
    <NavPage
      style={{ flex: 1 }}
      title={interactionBadge(props.item.summary.kind)}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      header={
        <ScreenHeader
          title={interactionBadge(props.item.summary.kind)}
          backLabel={tr('Pending')}
          onBack={props.onBack}
        />
      }
    >
      <ReviewContent />
    </NavPage>
  );

  function ReviewContent() {
    const insets = safeAreaInsets();
    const detailsRef = signal<ScrollRef | undefined>(undefined);
    const inlineActions = () => stackApprovalActions() && !questions();
    const decisions = () => (
      <ApprovalActions
        floating={!inlineActions()}
        allowLabel={controls().primary?.label}
        denyLabel={tr('Deny')}
        busy={busy()}
        onAllow={
          controls().primary ? () => void submitAnswer(controls().primary!.answer) : undefined
        }
        onDeny={controls().deny ? () => void submitAnswer(controls().deny!) : undefined}
        onAllowSession={
          controls().session ? () => void submitAnswer(controls().session!) : undefined
        }
      />
    );
    const actionsHeight = signal(0);
    effect(() => {
      if (resolved() || sync().kind === 'missing' || sync().kind === 'failed')
        untracked(() => detailsRef()?.scrollTo({ y: 0, animated: !reduceMotion() }));
    });
    const keyboardHeight = () => keyboardFrame().height;
    const bottom = () => (keyboardHeight() || insets().bottom) + 8;
    return (
      <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
        <Scroll
          ref={(ref) => detailsRef.set(ref)}
          testID="review-details"
          style={{ flex: 1 }}
          keyboardShouldPersistTaps="handled"
          contentStyle={{
            paddingTop: 12,
            paddingLeft: Math.max(0, insets().left - spacing.pageX),
            paddingRight: Math.max(0, insets().right - spacing.pageX),
            paddingBottom:
              bottom() + (showActions() && !inlineActions() ? actionsHeight() + 8 : 12),
          }}
        >
          <If when={resolved()}>
            <View style={{ paddingHorizontal: spacing.pageX, marginBottom: 16 }}>
              <ApprovalOutcome
                focusOutcome={() => openedPending && props.active()}
                title={resultTitle()}
                accepted={
                  decision() === true ||
                  outcome()?.kind === 'question_answer' ||
                  outcome()?.kind === 'system_permission_granted'
                }
              />
            </View>
          </If>
          <If when={!online()}>
            <BannerNotice
              title={
                !network().online
                  ? tr('Offline')
                  : connection()
                    ? tr('Computer has no available endpoint')
                    : hostStatusText(rootId)
              }
              source={hostName()}
              actionLabel={
                network().online &&
                !connection() &&
                hostById(rootId) &&
                !hostConnectionProgress(rootId)
                  ? tr('Connect')
                  : undefined
              }
              onAction={() => void connectSavedHost(rootId)}
            />
          </If>
          <If when={online() && !resolved()}>
            <If when={sync().kind === 'loading'}>
              <View style={{ paddingHorizontal: spacing.pageX, marginBottom: 12 }}>
                <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                  {tr('Syncing…')}
                </Text>
              </View>
            </If>
            <If when={sync().kind === 'failed' || sync().kind === 'missing'}>
              <BannerNotice
                tone="warning"
                title={
                  sync().kind === 'missing'
                    ? tr('Request is unavailable')
                    : tr('Could not sync Pending')
                }
                detail={failure()}
                actionLabel={tr('Retry')}
                onAction={() => retry.update((n) => n + 1)}
              />
            </If>
          </If>
          <InsetGroup header={tr('Open Conversation')}>
            <GroupRow
              testID="review-open-conversation"
              leading={<Icon name="laptop" color={token('primary')} size={18} />}
              title={props.item.sessionTitle}
              subtitle={[hostName(), props.item.workspaceName].filter(Boolean).join(' · ')}
              chevron
              disabled={!online() && !hasOfflineMirror(hostById(rootId))}
              accessibilityLabel={[
                tr('Open Conversation'),
                props.item.sessionTitle,
                hostName(),
                props.item.workspaceName,
              ]
                .filter(Boolean)
                .join(' · ')}
              onPress={() =>
                props.onOpenConversation(
                  props.item.rootId,
                  props.item.sessionId,
                  hostName(),
                  props.item.sessionTitle,
                )
              }
            />
          </InsetGroup>

          <If when={req() && (!questions() || resolved())}>
            <InsetGroup header={tr('Request details')}>
              <View style={{ paddingHorizontal: 16, paddingVertical: 14, gap: 10 }}>
                <Text style={{ ...type.headline, color: token('foreground') }}>{title()}</Text>

                <If when={scopeDetail().command}>
                  <View
                    style={{
                      padding: 12,
                      borderRadius: 10,
                      borderCurve: 'continuous',
                      backgroundColor: token('grouped-bg'),
                    }}
                  >
                    <Text style={{ ...type.mono, color: token('foreground'), userSelect: 'text' }}>
                      {scopeDetail().command}
                    </Text>
                  </View>
                </If>

                <If when={scopeDetail().permissions}>
                  <View
                    style={{
                      padding: 12,
                      borderRadius: 10,
                      borderCurve: 'continuous',
                      backgroundColor: token('grouped-bg'),
                    }}
                  >
                    <Text style={{ ...type.subheadline, color: token('foreground') }}>
                      {scopeDetail().permissions}
                    </Text>
                  </View>
                </If>
              </View>
            </InsetGroup>
          </If>

          <If when={questions() && !resolved()}>
            <QuestionFields
              questions={questions()!}
              busy={busy() || !ready()}
              draft={draft}
              surface="grouped"
            />
          </If>
          <If when={showActions() && inlineActions()}>
            <View
              testID="review-actions"
              style={{ paddingHorizontal: spacing.pageX, marginTop: 14 }}
            >
              {decisions()}
            </View>
          </If>
        </Scroll>
        <If when={showActions() && !inlineActions()}>
          <View
            testID="review-actions"
            ios={{
              scrollEdgeElement: detailsRef()
                ? { scrollView: detailsRef()!, edge: 'bottom' }
                : undefined,
            }}
            onLayout={({ bounds }) => actionsHeight.set(Math.ceil(bounds.size.height))}
            style={{
              ...glassSurfaceStyle(20),
              position: 'absolute',
              left: Math.max(spacing.pageX, insets().left),
              right: Math.max(spacing.pageX, insets().right),
              bottom: 8,
              marginBottom: keyboardHeight() > 0 ? 'env(keyboard-inset-height)' : insets().bottom,
              padding: 6,
            }}
          >
            <If when={questions()} else={decisions()}>
              <ActionButton
                title={tr('Submit Answer')}
                variant="glassPrimary"
                compact
                minHeight={spacing.rowMinHeight}
                disabled={busy() || !draft.canSubmit()}
                onPress={() => void submitAnswer(draft.answer(questions()!.length))}
              />
            </If>
          </View>
        </If>
      </View>
    );
  }
}
