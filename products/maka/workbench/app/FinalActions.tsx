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

import { CompactReplyFooter } from './CompactReplyFooter';
import { replyDetails, replyMetrics } from './replyDetails';
import { UiError, errorText, message as uiMessage, renderText } from './text';
import { tr } from './locale';
import { toast } from './toastStore';
import { cleanup, computed, inputAction, signal, Text, View } from 'nsh';
import type { Bounds, JSX } from 'nsh';
import { useHost } from './host';
import { sameHistoryRow, type Row } from './history';
import type { HistoryRowAddress, QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import { MessageCopy } from './MessageCopy';
import {
  createMessageExporter,
  isMessageExportSupported,
  MessageExportButton,
  resolveHistoryExportMessages,
  type MessageExporter,
} from './MessageExportMenu';
import { MessageQuote } from './MessageQuote';
import { forkTitle, type SessionAction } from './sessionLifecycle';
import type { MessageMenu } from './messageMenu';
import type { MessageSelection } from './messageSelection';
import { ExecutorTokenCounts, TurnUsage } from './TurnUsage';
import {
  Button,
  C,
  controlDisabledStyle,
  controlStyle,
  IconButton,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  textTooltip,
  fontSizes,
  menuDetailTextStyle,
} from './ui';

type Target = {
  sessionId: string;
  key: string;
  position: HistoryRowAddress;
  turnId?: string;
};
const sameTarget = (left: Target | null, right: Target | null) =>
  left === right ||
  (left !== null &&
    right !== null &&
    left.sessionId === right.sessionId &&
    left.key === right.key &&
    left.turnId === right.turnId &&
    sameHistoryRow(left.position, right.position));

/** Actions retain this exact completed reply, even if a later turn is running. */
export function FinalActions(props: {
  row(): Row;
  ownerKey(): string;
  sessionId: string;
  through(): number;
  /** Absent in a side question's card: a fork made there would leave the card. */
  fork?(action: Extract<SessionAction, { kind: 'fork' }>): Promise<void>;
  /** Another action on this turn, after the fork. */
  extra?: JSX.Element;
  menu?: MessageMenu;
  selection?: MessageSelection;
  compact?: boolean;
  /** Quotes this reply or its selected passage into the current conversation's draft. */
  quote?(quote: QuoteRef): boolean;
  /** Quotes a selected passage and focuses its inline comment editor. */
  comment?(quote: QuoteRef): boolean;
  /** Asks a side question beside this reply. */
  side?: {
    ask(row: Row, passage: string | null, anchorTop?: number): boolean | void;
    canAsk?(row: Row): boolean;
  };
  exporter?: MessageExporter;
  conversationTitle?: () => string | undefined;
}) {
  const host = useHost();
  const pending = signal(false);
  const usage = signal<(Target & { turnId: string }) | null>(null);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const target = computed<Target | null>(
    () => {
      const row = props.row();
      return row.position &&
        (row.finalOutput ||
          (row.position.kind !== 'live' && row.role === 'assistant' && row.field === 'body'))
        ? {
            sessionId: props.sessionId,
            key: props.ownerKey(),
            position: { ...row.position },
            turnId: row.turnId,
          }
        : null;
    },
    // Final output is published after this turn's model outcomes and usage settle.
    // Later turns must not rebind actions for the same completed reply.
    { equals: sameTarget },
  );
  const owns = (original: Target) => alive && sameTarget(target(), original);
  const fork = async (original: Target | null) => {
    if (!props.fork || !original || !owns(original) || pending()) return;
    pending.set(true);
    try {
      const observed = await host.query('agent', 'observe', {
        sessionId: original.sessionId,
      });
      if (!owns(original)) return;
      if (observed.session.id !== original.sessionId)
        throw new UiError('The Host observed a different conversation.');
      await props.fork({
        kind: 'fork',
        session: observed.session,
        title: forkTitle(observed.session.title),
        position: { kind: 'through_source_turn', position: original.position },
      });
      if (owns(original)) {
        toast.show({
          id: 'message.fork',
          tone: 'info',
          message: renderText(uiMessage('Fork created. Open it in Sessions.')),
        });
      }
    } catch (reason) {
      if (owns(original)) {
        toast.show({
          id: 'message.fork',
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not fork the conversation.')),
        });
      }
    } finally {
      if (alive) pending.set(false);
    }
  };
  const askLabel = () =>
    props.selection?.current()?.trim() ? tr('Ask about the selection beside') : tr('Ask beside');
  const canAskBeside = () =>
    props.side !== undefined && target() !== null && props.side.canAsk?.(props.row()) !== false;
  const askBeside = (passage: string | null, pageBounds?: Bounds) => {
    if (!canAskBeside()) return;
    if (
      props.side?.ask(props.row(), passage?.trim() ? passage : null, pageBounds?.origin.y) !==
      false
    ) {
      props.selection?.clear();
    }
  };
  if (props.side)
    props.menu?.add({
      kind: 'ask',
      label: askLabel,
      busy: () => false,
      // The menu holds the passage selected as it opened.
      action: () => {
        if (!canAskBeside()) return null;
        const passage = props.selection?.current() ?? null;
        const pageBounds = props.selection?.currentPageBounds?.();
        return () => askBeside(passage, pageBounds);
      },
    });

  if (props.fork)
    props.menu?.add({
      kind: 'fork',
      label: () => tr('Fork from this turn'),
      busy: pending,
      action: () => (target() === null ? null : inputAction(fork, target())),
    });
  const copy = () => (
    <MessageCopy
      compact={props.compact}
      row={props.row}
      ownerKey={props.ownerKey}
      sessionId={props.sessionId}
      through={props.through}
      menu={props.menu}
    />
  );
  const exporter =
    props.exporter ??
    createMessageExporter(
      (current) =>
        resolveHistoryExportMessages(host, props.row(), {
          sessionId: props.sessionId,
          ownerKey: props.ownerKey(),
          through: props.through(),
          conversationTitle: props.conversationTitle?.(),
          current,
        }),
      props.conversationTitle,
    );
  const canExport = () => {
    if (!isMessageExportSupported() || target() === null || exporter.selectMultiple?.active?.()) {
      return false;
    }
    const current = props.row();
    return (
      current.text.trim().length > 0 ||
      (current.attachments?.length ?? 0) > 0 ||
      (current.totalBytes ?? 0) > 0
    );
  };
  const exportAction = () => (
    <If when={canExport()}>
      <MessageExportButton
        compact={props.compact}
        disabled={target() === null}
        exporter={exporter}
      />
    </If>
  );
  const quote = () =>
    props.quote ? (
      <MessageQuote
        compact={props.compact}
        menuOnly={props.compact}
        row={props.row}
        ownerKey={props.ownerKey}
        sessionId={props.sessionId}
        through={props.through}
        menu={props.menu}
        selection={props.selection}
        quote={props.quote}
        comment={props.comment}
      />
    ) : null;
  if (props.compact)
    return (
      <View style={{ maxWidth: '100%' }}>
        <CompactReplyFooter
          copy={copy()}
          extra={exportAction()}
          at={props.row().timestamp}
          metrics={() => replyMetrics(props.row())}
        />
        {quote()}
        {props.extra}
      </View>
    );
  const reportedUsage = () => props.row().timing?.executorUsage ?? undefined;
  const showUsage = (original: Target | null) => {
    if (
      original &&
      owns(original) &&
      (original.position.kind === 'live' || reportedUsage() !== undefined) &&
      original.turnId !== undefined
    )
      usage.set({ ...original, turnId: original.turnId });
  };
  const closeUsage = () => {
    if (alive) usage.set(null);
  };
  return (
    <View style={{ gap: 8, maxWidth: '100%' }}>
      <View
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          alignItems: 'center',
          gap: 8,
        }}
      >
        {copy()}
        {exportAction()}
        <If when={props.fork !== undefined}>
          <IconButton
            label={tr('Fork from this turn')}
            tooltip={pending() ? tr('Creating fork…') : undefined}
            icon="fork"
            disabled={pending() || target() === null}
            onPress={inputAction(fork, target())}
          />
        </If>
        {props.extra}
        {quote()}
        <If when={canAskBeside()}>
          <IconButton
            label={askLabel()}
            icon="ask"
            focusable={props.selection?.current()?.trim() ? false : undefined}
            {...(props.selection
              ? props.selection.bindPress(askBeside)
              : { onPress: () => askBeside(null) })}
          />
        </If>
        <If
          when={target()?.position.kind === 'imported'}
          else={
            <Button
              accessibilityLabel={tr("View this turn's model usage")}
              tooltip={textTooltip(() => tr("View this turn's model usage"))}
              disabled={
                (target()?.position.kind !== 'live' && !reportedUsage()) ||
                target()?.turnId === undefined
              }
              onPress={inputAction(showUsage, target())}
              style={{ ...controlStyle(), paddingHorizontal: 8 }}
              hoverStyle={quietHoverStyle()}
              activeStyle={quietActiveStyle()}
              focusStyle={quietFocusStyle()}
              disabledStyle={controlDisabledStyle}
            >
              <Text style={{ color: C.muted, ...menuDetailTextStyle }}>
                {replyDetails(props.row()) ||
                  tr(reportedUsage() ? 'Turn usage' : 'Main model usage')}
              </Text>
            </Button>
          }
        >
          <Text style={{ color: C.muted, ...menuDetailTextStyle }}>
            {replyDetails(props.row()) || tr('Duration and token usage were not recorded.')}
          </Text>
        </If>
        <If when={reportedUsage()}>
          <ExecutorTokenCounts
            usage={reportedUsage()!}
            style={{ color: C.muted, ...menuDetailTextStyle }}
          />
        </If>
      </View>

      <If when={usage()}>
        <TurnUsage
          sessionId={usage()!.sessionId}
          reported={reportedUsage()}
          promptCache={props.row().timing?.promptCache}
          turnId={usage()!.turnId}
          current={() => usage() !== null && owns(usage()!)}
          close={closeUsage}
        />
      </If>
    </View>
  );
}
