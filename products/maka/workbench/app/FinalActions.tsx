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
import { formatDuration } from './duration';
import { formatCompactCount } from './numberFormat';
import { replyDetails, replyMetrics } from './replyDetails';
import { UiError, errorText, message as uiMessage, renderText } from './text';
import { tr } from './locale';
import { toast } from './toastStore';
import { cleanup, computed, effect, inputAction, platform, signal, Text, View } from 'nsh';
import type { Bounds, JSX } from 'nsh';
import { Menu, MenuItem } from 'nsh/base';
import { useHost } from './host';
import { sameHistoryRow, type Row } from './history';
import type { HistoryRowAddress, QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import { Icon } from './Icon';
import { MessageCopy } from './MessageCopy';
import {
  createMessageExporter,
  isMessageExportSupported,
  MessageExportButton,
  MessageExportSubmenu,
  resolveHistoryExportMessages,
  type MessageExporter,
} from './MessageExportMenu';
import { MessageQuote } from './MessageQuote';
import { forkTitle, type SessionAction } from './sessionLifecycle';
import type { MessageMenu } from './messageMenu';
import type { MessageSelection } from './messageSelection';
import { executorCompactTokenSummary, executorUsageSummary, TurnUsage } from './TurnUsage';
import {
  Button,
  dropdownMotionConfig,
  floatingSurfaceStyle,
  FONT_SIZES,
  IconButton,
  PILL,
  resolveDisabledStyle,
  resolveFocusRingStyle,
  resolveMenuRowStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveThemeNominalRadius,
  Tooltip,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';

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
  /** Compact icons belonging to the host message row (e.g. Sources, Show source) grouped before metrics. */
  trailingIcons?: JSX.Element;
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
  onMenuOpenChange?: (open: boolean) => void;
}) {
  const host = useHost();
  const pending = signal(false);
  const usage = signal<(Target & { turnId: string }) | null>(null);
  let alive = true;
  cleanup(() => {
    alive = false;
    props.onMenuOpenChange?.(false);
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
      props.side?.ask(props.row(), passage?.trim() ? passage : null, pageBounds?.origin.y) !== false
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
      compact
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
        compact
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
          extra={
            <>
              {props.trailingIcons}
              {exportAction()}
            </>
          }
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
  const compactMetricsText = () => {
    const row = props.row();
    const { elapsed } = replyMetrics(row);
    const reported = reportedUsage();
    let tokenText = reported ? executorCompactTokenSummary(reported) : '';
    if (!tokenText) {
      const nativeTokens = row.replyInfo?.usage ?? row.timing?.modelTokens;
      if (nativeTokens) {
        const input =
          typeof nativeTokens.input_tokens === 'number' && nativeTokens.input_tokens > 0
            ? nativeTokens.input_tokens
            : 0;
        const output =
          typeof nativeTokens.output_tokens === 'number' && nativeTokens.output_tokens > 0
            ? nativeTokens.output_tokens
            : 0;
        const sum = input + output;
        if (sum > 0) tokenText = formatCompactCount(sum);
      }
    }
    const parts = [elapsed == null ? '' : formatDuration(elapsed, 'tenths'), tokenText].filter(
      Boolean,
    );
    return parts.join(' · ');
  };
  const fullMetricsTooltip = () => {
    const full = replyDetails(props.row());
    const reported = reportedUsage();
    const extra = reported ? executorUsageSummary(reported, true) : '';
    const detail = [full, extra].filter(Boolean).join(' · ');
    return detail
      ? `${detail}\n${tr("View this turn's model usage")}`
      : tr("View this turn's model usage");
  };
  const hasOverflowMenu = () => props.fork !== undefined || canExport();
  effect(() => {
    if (!hasOverflowMenu()) props.onMenuOpenChange?.(false);
  });
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const metricsFg = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const hoverBg = resolveOpaqueLayer(t.states.hover, bg);
    const pressBg = resolveOpaqueLayer(t.states.press, bg);
    return resolveReadableToneAcross(t.colors.muted, [bg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const canOpenUsage = () =>
    target()?.position.kind !== 'imported' &&
    (target()?.position.kind === 'live' || Boolean(reportedUsage())) &&
    target()?.turnId !== undefined;
  return (
    <View style={{ gap: 6, maxWidth: '100%' }}>
      <View
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          alignItems: 'center',
          gap: theme().terminal ? 8 : shared.isTouchIdiom() ? 4 : 2,
        }}
      >
        {copy()}
        {props.extra}
        {quote()}
        <If when={canAskBeside()}>
          <IconButton
            size="sm"
            label={askLabel()}
            icon="ask"
            focusable={props.selection?.current()?.trim() ? false : undefined}
            {...(props.selection
              ? props.selection.bindPress(askBeside)
              : { onPress: () => askBeside(null) })}
          />
        </If>
        {props.trailingIcons}
        <If when={hasOverflowMenu()}>
          <Menu
            offset={4}
            margin={8}
            onOpenChange={({ open }) => props.onMenuOpenChange?.(open)}
            {...dropdownMotionConfig(theme())}
            popupStyle={{ ...floatingSurfaceStyle(theme()), minWidth: 168 }}
            trigger={
              <Button
                emphasis="quiet"
                pressScale="icon"
                accessibilityLabel={tr('More')}
                tooltip={<Tooltip content={tr('More')} />}
                disabled={target() === null}
                style={{
                  width: theme().terminal || shared.isTouchIdiom() ? 32 : 24,
                  height: theme().terminal || shared.isTouchIdiom() ? 32 : 24,
                  minHeight: theme().terminal || shared.isTouchIdiom() ? 32 : 24,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), PILL),
                  alignItems: 'center',
                  justifyContent: 'center',
                  flexShrink: 0,
                }}
                disabledStyle={resolveDisabledStyle(theme())}
              >
                <Icon
                  name="more"
                  size={theme().terminal || shared.isTouchIdiom() ? 16 : 14}
                  color={metricsFg()}
                />
              </Button>
            }
          >
            <If when={props.fork !== undefined}>
              <MenuItem
                accessibilityLabel={tr('Fork from this turn')}
                disabled={pending() || target() === null}
                onSelect={inputAction(fork, target())}
                style={resolveMenuRowStyle(theme())}
                hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
              >
                <Icon
                  name="fork"
                  size={14}
                  color={theme().surfaces.floating.foregrounds.secondary}
                />
                <Text
                  style={{
                    fontSize: FONT_SIZES.secondary,
                    lineHeight: theme().terminal ? 16 : 20,
                    color: theme().surfaces.floating.foregrounds.text,
                    flex: 1,
                  }}
                >
                  {pending() ? tr('Creating fork…') : tr('Fork from this turn')}
                </Text>
              </MenuItem>
            </If>
            <If when={canExport()}>
              <MessageExportSubmenu exporter={exporter} />
            </If>
          </Menu>
        </If>
        <If
          when={
            Boolean(compactMetricsText()) ||
            Boolean(replyDetails(props.row())) ||
            canOpenUsage() ||
            target()?.position.kind === 'imported'
          }
        >
          <If when={!theme().terminal}>
            <View
              style={{
                width: 1,
                height: 12,
                backgroundColor: theme().colors.lineSoft,
                marginHorizontal: 4,
              }}
            />
          </If>
          <If
            when={target()?.position.kind === 'imported'}
            else={
              <Button
                emphasis="bare"
                accessibilityLabel={tr("View this turn's model usage")}
                tooltip={<Tooltip content={fullMetricsTooltip()} />}
                disabled={!canOpenUsage()}
                onPress={inputAction(showUsage, target())}
                style={{
                  minHeight: theme().terminal ? 16 : 24,
                  paddingHorizontal: 6,
                  borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 6),
                  justifyContent: 'center',
                }}
                hoverStyle={{ backgroundColor: theme().states.hover }}
                activeStyle={{ backgroundColor: theme().states.press }}
                focusStyle={resolveFocusRingStyle(theme())}
                disabledStyle={resolveDisabledStyle(theme())}
              >
                <Text
                  style={{
                    color: metricsFg(),
                    fontSize: FONT_SIZES.caption,
                    lineHeight: 16,
                    fontVariant: ['tabular-nums'],
                  }}
                >
                  {compactMetricsText() ||
                    replyDetails(props.row()) ||
                    tr(reportedUsage() ? 'Turn usage' : 'Main model usage')}
                </Text>
              </Button>
            }
          >
            <Text
              style={{
                color: theme().colors.muted,
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                paddingHorizontal: 4,
                fontVariant: ['tabular-nums'],
              }}
            >
              {compactMetricsText() ||
                replyDetails(props.row()) ||
                tr('Duration and token usage were not recorded.')}
            </Text>
          </If>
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
