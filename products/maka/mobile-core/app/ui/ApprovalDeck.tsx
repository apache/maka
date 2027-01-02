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

import { cleanup, computed, effect, signal, Text, token, View, type ViewRef } from 'nsh';
import { approvalControls, approvalDetail, interactionBadge, interactionTitle } from '../approval';
import { createApprovalDeck, type DeckFocus } from '../approvalDeck';
import type { AgentInteractionRecord } from '../bridge';
import { formatCount, tr } from '../locale';
import { hapticSelection } from '../state/preferences';
import { motion, spacing, type } from '../theme/tokens';
import { ApprovalCard, ApprovalFeedback } from './ApprovalCard';
import { Button } from './Button';
import { Icon } from './Icon';
import { GroupDivider } from './InsetGroup';
import { questionDraft, QuestionForm } from './QuestionForm';

function InlineInteractionCard(props: {
  headings: Map<string, ViewRef>;
  record: AgentInteractionRecord;
  sourceLine: string;
  stacked: boolean;
  draft?: ReturnType<typeof questionDraft>;
  sessionTitle: string;
  busy: boolean;
  accepted?: boolean;
  onRespond: (answer: Record<string, unknown>) => void;
}) {
  const id = props.record.requestId;
  const headingRef = (node: ViewRef) => {
    props.headings.set(id, node);
  };
  cleanup(() => props.headings.delete(id));
  const req = () => props.record.request;
  const request = req();
  if (request.kind === 'question') {
    return (
      <QuestionForm
        headingRef={headingRef}
        insetSubmit={props.stacked}
        draft={props.draft!}
        questions={request.questions}
        busy={props.busy}
        submit={props.onRespond}
      />
    );
  }
  if (
    request.kind === 'form' ||
    request.kind === 'system_permission' ||
    request.kind === 'human_handover'
  ) {
    return (
      <Text
        ref={headingRef}
        style={{
          ...type.footnote,
          color: token('muted-foreground'),
          padding: props.stacked ? spacing.pageX : 0,
        }}
      >
        {tr('Review on Desktop')}
      </Text>
    );
  }

  const badge = () => interactionBadge(req().kind);
  const title = () => interactionTitle(req(), props.sessionTitle);

  const detail = () => approvalDetail(req());
  const controls = () => approvalControls(req());

  return (
    <View
      style={{
        marginVertical: props.stacked ? 0 : 8,
        borderRadius: spacing.groupRadius,
        borderCurve: 'continuous',
        backgroundColor: token('inline-card'),
        overflow: 'hidden',
      }}
    >
      <ApprovalCard
        headingRef={headingRef}
        badge={badge()}
        inline
        accepted={props.accepted}
        sourceLine={props.sourceLine}
        title={title()}
        detail={[detail().command, detail().permissions].filter(Boolean).join('\n')}
        monospaceDetail={!detail().permissions}
        busy={props.busy}
        allowLabel={controls().primary?.label}
        denyLabel={tr('Deny')}
        onAllow={controls().primary ? () => props.onRespond(controls().primary!.answer) : undefined}
        onDeny={controls().deny ? () => props.onRespond(controls().deny!) : undefined}
        onAllowSession={controls().session ? () => props.onRespond(controls().session!) : undefined}
      />
    </View>
  );
}

export type ApprovalReceipt = {
  record: AgentInteractionRecord;
  accepted: boolean;
  inline: boolean;
};

function DeckButton(props: { disabled: boolean; step: -1 | 1; move: (step: -1 | 1) => void }) {
  return (
    <Button
      ios={{ largeContentSymbol: props.step === -1 ? 'chevron.left' : 'chevron.right' }}
      accessibilityLabel={props.step === -1 ? tr('Previous request') : tr('Next request')}
      disabled={props.disabled}
      onPress={() => props.move(props.step)}
      pressScale="icon"
      class={`active:opacity-70 transition-[opacity,transform] duration-${motion.release} motion-reduce:transition-none`}
      style={{
        width: spacing.rowMinHeight,
        height: spacing.rowMinHeight,
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <Icon name={props.step === -1 ? 'chevronLeft' : 'chevronRight'} color={token('primary')} />
    </Button>
  );
}

function DeckHeader(props: {
  disabled: boolean;
  count: number;
  index: number;
  move: (step: -1 | 1) => void;
}) {
  return (
    <View style={{ paddingTop: props.count > 2 ? 12 : 6 }}>
      <Each of={props.count > 2 ? [2, 1] : [1]}>
        {(depth) => (
          <View
            accessibilityElementsHidden
            style={{
              position: 'absolute',
              top: depth() === 2 || props.count === 2 ? 0 : 6,
              left: depth() * 12,
              right: depth() * 12,
              height: 32,
              borderCurve: 'continuous',
              borderRadius: spacing.groupRadius,
              borderWidth: spacing.hairline,
              borderColor: token('separator'),
              backgroundColor: token(depth() === 1 ? 'surface-muted' : 'inline-card'),
              pointerEvents: 'none',
            }}
          />
        )}
      </Each>
      <View
        style={{
          borderTopLeftRadius: spacing.groupRadius,
          borderTopRightRadius: spacing.groupRadius,
          borderCurve: 'continuous',
          backgroundColor: token('inline-card'),
          flexDirection: 'row',
          justifyContent: 'center',
          alignItems: 'center',
          gap: 8,
        }}
      >
        <Text
          role="header"
          style={{
            ...type.subheadlineMedium,
            flex: 1,
            minWidth: 0,
            paddingLeft: spacing.pageX,
            fontVariant: ['tabular-nums'],
            color: token('foreground'),
          }}
        >
          {tr('Request {position} of {count}', {
            position: formatCount(props.index + 1),
            count: formatCount(props.count),
          })}
        </Text>
        <DeckButton step={-1} disabled={props.disabled} move={props.move} />
        <DeckButton step={1} disabled={props.disabled} move={props.move} />
      </View>
      <GroupDivider inset={0} />
    </View>
  );
}

export type PendingCardAnchor = { top: number; heading: () => ViewRef | undefined };

export function ApprovalDeck(props: {
  onQuestionFocusChange?: (field: symbol, focused: boolean) => void;
  onAnchor?: (anchor: PendingCardAnchor) => void;
  pending: readonly AgentInteractionRecord[];
  receipts: readonly ApprovalReceipt[];
  sourceLine: string;
  sessionTitle: string;
  disabled: boolean;
  submitting: boolean;
  onHandoff: (heading: ViewRef | null) => void;
  onRespond: (record: AgentInteractionRecord, answer: Record<string, unknown>) => void;
}) {
  const focus = signal<DeckFocus>({ requestId: null, index: -1, locked: false });
  const headings = new Map<string, ViewRef>();
  const deck = createApprovalDeck(focus.set, (id) => {
    if (id === null) props.onHandoff(null);
    else if (!singleReceipt()) {
      const heading = headings.get(id);
      if (heading) props.onHandoff(heading);
    }
  });
  cleanup(deck.dispose);

  const move = (step: -1 | 1) => {
    if (props.disabled || props.submitting || props.pending.length < 2) return;
    if (deck.sync(props.pending, step)) hapticSelection();
  };
  const stacked = () => props.pending.length > 1;
  const singleReceipt = () =>
    !props.pending.length && props.receipts.length === 1 && props.receipts[0].inline
      ? props.receipts[0]
      : null;
  const rows = computed(() => {
    const receipt = singleReceipt();
    return receipt ? [receipt.record] : props.pending;
  });
  effect(() => {
    deck.sync(rows());
  });

  return (
    <>
      <Each of={singleReceipt() ? [] : props.receipts} key={(item) => item.record.requestId}>
        {(receipt) => (
          <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 8, alignItems: 'center' }}>
            <ApprovalFeedback accepted={receipt().accepted} />
            <Text
              style={{
                ...type.footnote,
                flexShrink: 1,
                numberOfLines: 1,
                textOverflow: 'ellipsis',
                color: token('muted-foreground'),
              }}
            >
              {interactionTitle(receipt().record.request, props.sessionTitle)}
            </Text>
          </View>
        )}
      </Each>
      <If when={rows().length > 0}>
        <View
          onLayout={({ bounds }) =>
            props.onAnchor?.({
              top: bounds.origin.y,
              heading: () => {
                const id = focus().requestId;
                return id === null ? undefined : headings.get(id);
              },
            })
          }
          style={{ marginVertical: stacked() ? 8 : 0 }}
        >
          <If when={props.submitting}>
            <Text role="status" style={{ ...type.footnote, color: token('muted-foreground') }}>
              {tr('Sending…')}
            </Text>
          </If>
          <If when={stacked() && focus().index >= 0}>
            <DeckHeader
              disabled={props.disabled || props.submitting}
              count={props.pending.length}
              index={focus().index}
              move={move}
            />
          </If>
          <View
            style={
              stacked()
                ? {
                    borderBottomLeftRadius: spacing.groupRadius,
                    borderBottomRightRadius: spacing.groupRadius,
                    borderCurve: 'continuous',
                    backgroundColor: token('inline-card'),
                    overflow: 'hidden',
                  }
                : undefined
            }
          >
            <Each of={rows()} key={(row) => row.requestId}>
              {(record) => {
                const id = record().requestId;
                const draft =
                  record().request.kind === 'question'
                    ? questionDraft(props.onQuestionFocusChange)
                    : undefined;
                const busy = () => props.disabled || props.submitting;
                const receipt = () =>
                  singleReceipt()?.record.requestId === id ? singleReceipt() : null;
                return (
                  <If when={focus().requestId === id || receipt() !== null}>
                    <InlineInteractionCard
                      headings={headings}
                      record={record()}
                      draft={draft}
                      sourceLine={props.sourceLine}
                      sessionTitle={props.sessionTitle}
                      accepted={receipt()?.accepted}
                      stacked={stacked()}
                      busy={busy() || focus().locked}
                      onRespond={(answer) => {
                        if (deck.canRespond(id, props.pending, busy()))
                          props.onRespond(record(), answer);
                      }}
                    />
                  </If>
                );
              }}
            </Each>
          </View>
        </View>
      </If>
    </>
  );
}
