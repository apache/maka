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
  Clipboard,
  computed,
  effect,
  List,
  platform,
  Scroll,
  signal,
  Text,
  untracked,
  View,
} from 'nsh';
import type { ListRef, TextStyle, ViewStyle } from 'nsh';
import { Menu, MenuItem } from 'nsh/base';
import { useHost } from '../host';
import { Icon, type IconName } from '../Icon';
import { ImageThumbnail, type ImagePreview } from '../ImageThumbnail';
import { immutableAsset } from '../immutableAsset';
import { LoadingIndicator } from '../Loading';
import { tr } from '../locale';
import { mix, readable } from '../look';
import { formatCompactCount, formatCount } from '../numberFormat';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  SegmentedControl,
  Tooltip,
  dropdownMotionConfig,
  floatingSurfaceStyle,
  resolveChartSeriesColors,
  resolveFocusRingStyle,
  resolveInteractiveTransition,
  resolveMenuLabelStyle,
  resolveMenuRowStyle,
  resolveThemeNominalRadius,
  useDelayedLoading,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
const theme = () => useResolvedTheme();
const codeStyleOf = (t: ResolvedTheme) => ({
  fontFamily: 'monospace' as const,
  fontSize: FONT_SIZES.small,
  lineHeight: t.terminal ? 16 : 20,
});
const renderTip = (get: () => string | undefined) => {
  const v = get();
  return v ? <Tooltip content={v} /> : undefined;
};
import {
  buildContextOutline,
  buildRawSections,
  buildToolCallLinkIndex,
  clampTextLines,
  collectCalledToolNames,
  computeContextComposition,
  formatByteSize,
  formatContextAsJson,
  formatContextAsPlainText,
  formatNonDefaultParameters,
  groupContextTools,
  MESSAGE_COLLAPSE_THRESHOLD_LINES,
  MESSAGE_PREVIEW_LINES,
  partitionContextMessages,
  shortToolCallId,
  SYSTEM_BLOCK_PREVIEW_LINES,
  THINKING_PREVIEW_LINES,
  type CompositionSegmentKey,
  type ContextOutlineItem,
  type GroupedContextTool,
  type RawTopSectionKey,
  type RequestContextMessage,
  type RequestContextOverview,
  type RequestContextPart,
  type RequestContextViewMode,
  type RequestMediaDescriptor,
  type SystemBlockKind,
  type ToolCallLink,
} from './requestContextCore';
import type { RequestContextStore } from './requestContextStore';

const ellipsis: TextStyle = { numberOfLines: 1, textOverflow: 'ellipsis' };
const tabularCode: TextStyle = { ...codeStyleOf(theme()) };

function surfaceTint(base: string, color: string, amount: number): string {
  return platform.idiom === 'terminal' ? theme().colors.surface : mix(base, color, amount);
}

function badgeFg(color: string, bg: string): string {
  return platform.idiom === 'terminal' ? color : readable(color, bg, 4.5);
}

function compositionSegmentColor(key: CompositionSegmentKey): string {
  const [, , violet, , , slate] = resolveChartSeriesColors(theme(), 'panel');
  switch (key) {
    case 'system':
      return violet ?? theme().colors.accent;
    case 'tools':
      return theme().colors.warning;
    case 'history':
      return slate ?? theme().colors.secondary;
    case 'added':
      return theme().colors.accent;
  }
}

function compositionSegmentLabel(key: CompositionSegmentKey): string {
  switch (key) {
    case 'system':
      return tr('System');
    case 'tools':
      return tr('Tools');
    case 'history':
      return tr('History');
    case 'added':
      return tr('Added');
  }
}

function systemBlockKindLabel(kind: SystemBlockKind, fallback: string): string {
  switch (kind) {
    case 'base_instructions':
      return tr('Base instructions');
    case 'global_instructions':
      return tr('Global instructions');
    case 'workspace_instructions':
      return tr('Workspace instructions');
    case 'skills':
      return tr('Skills');
    case 'role':
      return tr('Role');
    case 'session_instructions':
      return tr('Session instructions');
    case 'available_roles':
      return tr('Available roles');
    case 'dynamic_context':
      return tr('Dynamic context');
    case 'other':
      return fallback || tr('System');
  }
}

function roleLabel(role: RequestContextMessage['role']): string {
  switch (role) {
    case 'system':
      return tr('System');
    case 'user':
      return tr('User');
    case 'assistant':
      return tr('Assistant');
    case 'tool':
      return tr('Tool');
  }
}

function roleAccent(role: RequestContextMessage['role']): string {
  const [, , violet] = resolveChartSeriesColors(theme(), 'panel');
  switch (role) {
    case 'system':
      return theme().colors.secondary;
    case 'user':
      return theme().colors.accent;
    case 'assistant':
      return violet ?? theme().colors.accent;
    case 'tool':
      return theme().colors.warning;
  }
}

function mediaIconName(mediaType: string): IconName {
  if (mediaType.startsWith('image/')) return 'image';
  if (mediaType.startsWith('audio/')) return 'audio';
  if (mediaType.startsWith('video/')) return 'video';
  return 'file';
}

function percentWidth(ratio: number): ViewStyle['left'] {
  return (String(Math.round(Math.max(0, Math.min(1, ratio)) * 100)) + '%') as ViewStyle['left'];
}

function ClampedTextBlock(props: {
  text: string | (() => string);
  threshold: number;
  previewLines: number;
  mono?: boolean;
  muted?: boolean;
  fadeBase?: string;
  expanded?: () => boolean;
  onToggle?: () => void;
}) {
  const localExpanded = signal(false);
  const expanded = () => (props.expanded ? props.expanded() : localExpanded());
  const toggleExpanded = () => {
    if (props.onToggle) props.onToggle();
    else localExpanded.set(!localExpanded());
  };
  const readText = () => (typeof props.text === 'function' ? props.text() : props.text);
  const clamped = computed(() => clampTextLines(readText(), props.threshold, props.previewLines));
  const shownText = () => (expanded() || !clamped().isClamped ? readText() : clamped().preview);

  return (
    <View style={{ gap: 4 }}>
      <Text
        style={{
          ...(props.mono ? codeStyleOf(theme()) : {}),
          fontSize: props.mono ? FONT_SIZES.caption : FONT_SIZES.small,
          lineHeight: props.mono ? 16 : 18,
          color: props.muted ? theme().colors.secondary : theme().colors.text,
          userSelect: 'text',
        }}
      >
        {shownText()}
      </Text>
      <If when={clamped().isClamped}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            paddingTop: 2,
            borderTopWidth: expanded() ? 0 : theme().geometry.lineWidth,
            borderTopColor: expanded()
              ? 'transparent'
              : surfaceTint(
                  props.fadeBase ?? theme().surfaces.panel.background,
                  theme().colors.lineSoft,
                  0.7,
                ),
          }}
        >
          <Button
            emphasis="bare"
            pressScale="none"
            accessibilityLabel={
              expanded()
                ? tr('Collapse text')
                : tr('Show all ({count} lines)', { count: formatCount(clamped().totalLines) })
            }
            onPress={toggleExpanded}
            style={{
              paddingVertical: 2,
              paddingHorizontal: 4,
              borderRadius: resolveThemeNominalRadius(theme(), 4),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 4,
            }}
            hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
            activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
            focusVisibleStyle={resolveFocusRingStyle(theme())}
          >
            <Icon name={expanded() ? 'up' : 'down'} size={11} color={theme().colors.accentText} />
            <Text
              style={{
                fontSize: FONT_SIZES.caption,
                lineHeight: 15,
                color: theme().colors.accentText,
              }}
            >
              {expanded()
                ? tr('Collapse')
                : tr('Show all ({count} lines)', { count: formatCount(clamped().totalLines) })}
            </Text>
          </Button>
        </View>
      </If>
    </View>
  );
}

function MediaTile(props: {
  media: RequestMediaDescriptor;
  sessionId: string;
  previewImage?: (image: ImagePreview) => void;
}) {
  const host = useHost();
  const isAttachmentImage = () =>
    props.media.mediaType.startsWith('image/') &&
    props.media.mediaRef?.kind === 'attachment' &&
    typeof props.previewImage === 'function';

  const metaLine = () => {
    const parts: string[] = [props.media.mediaType];
    if (props.media.width != null && props.media.height != null) {
      parts.push(String(props.media.width) + 'x' + String(props.media.height));
    }
    if (props.media.bytes != null) parts.push(formatByteSize(props.media.bytes));
    if (props.media.handling) parts.push(props.media.handling);
    if (props.media.detail) parts.push(props.media.detail);
    return parts.join(' · ');
  };

  if (isAttachmentImage() && props.media.mediaRef?.kind === 'attachment') {
    const read = {
      sessionId: props.sessionId,
      source: { kind: 'artifact' as const, id: props.media.mediaRef.id },
      offset: 0,
    };
    return (
      <ImageThumbnail
        compact
        box={{ width: 48, height: 48 }}
        source={{ kind: 'attachment-image', read }}
        uri={host.assetUri(immutableAsset('attachment-image', read))}
        label={metaLine()}
        tooltip={metaLine()}
        preview={props.previewImage!}
      />
    );
  }

  return (
    <View
      tooltip={renderTip(metaLine)}
      style={{
        width: 48,
        height: 48,
        borderRadius: resolveThemeNominalRadius(theme(), 6),
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.lineSoft,
        backgroundColor: theme().colors.surface,
        alignItems: 'center',
        justifyContent: 'center',
        padding: 4,
        gap: 2,
      }}
    >
      <Icon
        name={mediaIconName(props.media.mediaType)}
        size={16}
        color={theme().colors.secondary}
      />
      <Text
        style={{
          ...tabularCode,
          fontSize: 9,
          lineHeight: 11,
          color: theme().colors.muted,
          ...ellipsis,
        }}
      >
        {props.media.bytes != null
          ? formatByteSize(props.media.bytes)
          : (props.media.mediaType.split('/')[1] ?? 'file')}
      </Text>
    </View>
  );
}

function OpaqueMetaLine(props: {
  label: string;
  opaqueType: string;
  origin?: string | null;
  digest: string;
  bytes: number;
  replayable: boolean;
}) {
  const details = () => {
    const parts = [props.opaqueType];
    if (props.origin) parts.push(props.origin);
    parts.push(formatByteSize(props.bytes));
    parts.push(props.digest.slice(0, 10));
    parts.push(props.replayable ? tr('Replayable') : tr('Not replayed'));
    return parts.join(' · ');
  };

  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 6,
        paddingVertical: 3,
      }}
    >
      <Icon name="lock" size={12} color={theme().colors.muted} />
      <Text
        style={{ fontSize: FONT_SIZES.caption, lineHeight: 15, color: theme().colors.secondary }}
      >
        {props.label}
      </Text>
      <Text
        style={{
          ...tabularCode,
          fontSize: FONT_SIZES.micro,
          lineHeight: 14,
          color: theme().colors.muted,
          flex: 1,
          minWidth: 0,
          ...ellipsis,
        }}
      >
        {details()}
      </Text>
    </View>
  );
}

function MessagePartView(props: {
  part: RequestContextPart;
  partKey: string;
  sessionId: string;
  toolLinks(): Map<string, ToolCallLink>;
  isTextExpanded(key: string): boolean;
  toggleTextExpanded(key: string): void;
  onJumpToMessage(messageIndex: number): void;
  previewImage?: (image: ImagePreview) => void;
}) {
  const part = props.part;
  switch (part.kind) {
    case 'text': {
      const expandKey = props.partKey + ':text';
      return (
        <View style={{ gap: 2 }}>
          <ClampedTextBlock
            text={part.text}
            threshold={MESSAGE_COLLAPSE_THRESHOLD_LINES}
            previewLines={MESSAGE_PREVIEW_LINES}
            expanded={() => props.isTextExpanded(expandKey)}
            onToggle={() => props.toggleTextExpanded(expandKey)}
          />
          <If when={Boolean(part.truncated)}>
            <Text
              style={{
                ...tabularCode,
                fontSize: FONT_SIZES.micro,
                lineHeight: 14,
                color: theme().colors.muted,
              }}
            >
              {tr('Truncated · {size} total', { size: formatByteSize(part.totalBytes) })}
            </Text>
          </If>
        </View>
      );
    }

    case 'reasoning': {
      const expandKey = props.partKey + ':reasoning';
      return (
        <View
          style={{
            paddingLeft: 8,
            borderLeftWidth: 2,
            borderLeftColor: theme().colors.lineSoft,
            gap: 4,
          }}
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 5 }}>
            <Icon name="thinking" size={12} color={theme().colors.muted} />
            <Text
              style={{ fontSize: FONT_SIZES.caption, lineHeight: 15, color: theme().colors.muted }}
            >
              {tr('Thinking')}
            </Text>
          </View>
          <If when={Boolean(part.text)}>
            <ClampedTextBlock
              text={part.text!}
              threshold={THINKING_PREVIEW_LINES}
              previewLines={THINKING_PREVIEW_LINES}
              muted
              expanded={() => props.isTextExpanded(expandKey)}
              onToggle={() => props.toggleTextExpanded(expandKey)}
            />
          </If>
          <If when={Boolean(part.opaque)}>
            <OpaqueMetaLine
              label={tr('Opaque reasoning')}
              opaqueType={part.opaque!.opaqueType}
              origin={part.opaque!.origin}
              digest={part.opaque!.digest}
              bytes={part.opaque!.bytes}
              replayable={part.opaque!.replayable}
            />
          </If>
        </View>
      );
    }

    case 'opaque_compaction':
      return (
        <OpaqueMetaLine
          label={tr('Opaque compaction')}
          opaqueType={part.metadata.opaqueType}
          origin={part.metadata.origin}
          digest={part.metadata.digest}
          bytes={part.metadata.bytes}
          replayable={part.metadata.replayable}
        />
      );

    case 'media':
      return (
        <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6, paddingVertical: 2 }}>
          <MediaTile
            media={part.media}
            sessionId={props.sessionId}
            previewImage={props.previewImage}
          />
        </View>
      );

    case 'tool_call': {
      const link = () => props.toolLinks().get(part.toolCallId);
      const targetIndex = () => link()?.resultMessageIndex;
      const shortId = () => link()?.shortId ?? shortToolCallId(part.toolCallId);
      const expandKey = props.partKey + ':input';
      return (
        <View style={{ gap: 4 }}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
            <Text
              style={{
                ...tabularCode,
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                fontWeight: FONT_WEIGHTS.semibold,
                color: theme().colors.text,
              }}
            >
              {part.toolName}
            </Text>
            <Button
              emphasis="bare"
              pressScale="none"
              disabled={targetIndex() === undefined}
              tooltip={
                targetIndex() !== undefined
                  ? renderTip(() => tr('Jump to matching tool result'))
                  : undefined
              }
              accessibilityLabel={tr('Tool call {id}', { id: shortId() })}
              onPress={() => {
                const idx = targetIndex();
                if (idx !== undefined) props.onJumpToMessage(idx);
              }}
              style={{
                paddingHorizontal: 5,
                paddingVertical: 1,
                borderRadius: resolveThemeNominalRadius(theme(), 4),
                backgroundColor: surfaceTint(
                  theme().surfaces.panel.background,
                  theme().colors.warning,
                  theme().dark ? 0.16 : 0.12,
                ),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 3,
              }}
              hoverStyle={
                targetIndex() !== undefined
                  ? { backgroundColor: theme().surfaces.panel.states.hover }
                  : undefined
              }
              activeStyle={
                targetIndex() !== undefined
                  ? { backgroundColor: theme().surfaces.panel.states.press }
                  : undefined
              }
              focusVisibleStyle={resolveFocusRingStyle(theme())}
            >
              <Text
                style={{
                  ...tabularCode,
                  fontSize: FONT_SIZES.micro,
                  lineHeight: 14,
                  color: badgeFg(
                    theme().colors.warning,
                    surfaceTint(
                      theme().surfaces.panel.background,
                      theme().colors.warning,
                      theme().dark ? 0.16 : 0.12,
                    ),
                  ),
                }}
              >
                {shortId()}
              </Text>
              <If when={targetIndex() !== undefined}>
                <Icon name="down" size={9} color={theme().colors.muted} />
              </If>
            </Button>
          </View>
          <If when={part.input.length > 0}>
            <View
              style={{
                padding: 8,
                borderRadius: resolveThemeNominalRadius(theme(), 6),
                backgroundColor: theme().colors.surface,
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
              }}
            >
              <ClampedTextBlock
                text={part.input}
                threshold={MESSAGE_COLLAPSE_THRESHOLD_LINES}
                previewLines={MESSAGE_PREVIEW_LINES}
                mono
                fadeBase={theme().colors.surface}
                expanded={() => props.isTextExpanded(expandKey)}
                onToggle={() => props.toggleTextExpanded(expandKey)}
              />
            </View>
          </If>
        </View>
      );
    }

    case 'tool_result': {
      const link = () => props.toolLinks().get(part.toolCallId);
      const targetIndex = () => link()?.callMessageIndex;
      const shortId = () => link()?.shortId ?? shortToolCallId(part.toolCallId);
      const mediaParts = part.parts.filter(
        (entry): entry is Extract<typeof entry, { kind: 'media' }> => entry.kind === 'media',
      );
      const textParts = part.parts.filter(
        (entry): entry is Extract<typeof entry, { kind: 'text' }> => entry.kind === 'text',
      );
      return (
        <View style={{ gap: 4 }}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
            <Text
              style={{
                ...tabularCode,
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                fontWeight: FONT_WEIGHTS.semibold,
                color: part.isError ? theme().colors.danger : theme().colors.text,
              }}
            >
              {part.toolName}
            </Text>
            <Button
              emphasis="bare"
              pressScale="none"
              disabled={targetIndex() === undefined}
              tooltip={
                targetIndex() !== undefined
                  ? renderTip(() => tr('Jump to matching tool call'))
                  : undefined
              }
              accessibilityLabel={tr('Tool result {id}', { id: shortId() })}
              onPress={() => {
                const idx = targetIndex();
                if (idx !== undefined) props.onJumpToMessage(idx);
              }}
              style={{
                paddingHorizontal: 5,
                paddingVertical: 1,
                borderRadius: resolveThemeNominalRadius(theme(), 4),
                backgroundColor: surfaceTint(
                  theme().surfaces.panel.background,
                  part.isError ? theme().colors.danger : theme().colors.accent,
                  theme().dark ? 0.16 : 0.1,
                ),
                flexDirection: 'row',
                alignItems: 'center',
                gap: 3,
              }}
              hoverStyle={
                targetIndex() !== undefined
                  ? { backgroundColor: theme().surfaces.panel.states.hover }
                  : undefined
              }
              activeStyle={
                targetIndex() !== undefined
                  ? { backgroundColor: theme().surfaces.panel.states.press }
                  : undefined
              }
              focusVisibleStyle={resolveFocusRingStyle(theme())}
            >
              <Text
                style={{
                  ...tabularCode,
                  fontSize: FONT_SIZES.micro,
                  lineHeight: 14,
                  color: part.isError ? theme().colors.danger : theme().colors.accentText,
                }}
              >
                {shortId()}
              </Text>
              <If when={targetIndex() !== undefined}>
                <Icon name="up" size={9} color={theme().colors.muted} />
              </If>
            </Button>
            <If when={Boolean(part.isError)}>
              <Text
                style={{ fontSize: FONT_SIZES.micro, lineHeight: 14, color: theme().colors.danger }}
              >
                {tr('Error')}
              </Text>
            </If>
          </View>
          <If when={mediaParts.length > 0}>
            <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6, paddingVertical: 2 }}>
              <Each of={mediaParts} key={(_, idx) => String(idx)}>
                {(entry) => (
                  <MediaTile
                    media={entry().media}
                    sessionId={props.sessionId}
                    previewImage={props.previewImage}
                  />
                )}
              </Each>
            </View>
          </If>
          <Each of={textParts} key={(_, idx) => String(idx)}>
            {(entry, idx) => {
              const expandKey = () => props.partKey + ':out:' + String(idx());
              return (
                <View
                  style={{
                    padding: 8,
                    borderRadius: resolveThemeNominalRadius(theme(), 6),
                    backgroundColor: theme().colors.surface,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.lineSoft,
                  }}
                >
                  <ClampedTextBlock
                    text={() => entry().text}
                    threshold={MESSAGE_COLLAPSE_THRESHOLD_LINES}
                    previewLines={MESSAGE_PREVIEW_LINES}
                    mono={Boolean(entry().isJson)}
                    fadeBase={theme().colors.surface}
                    expanded={() => props.isTextExpanded(expandKey())}
                    onToggle={() => props.toggleTextExpanded(expandKey())}
                  />
                </View>
              );
            }}
          </Each>
        </View>
      );
    }
  }
}

function SystemPromptSection(props: {
  overview(): RequestContextOverview;
  open(): boolean;
  toggle(): void;
}) {
  const blocks = computed(() => props.overview().systemPrompt?.blocks ?? []);
  const summaryMeta = () => {
    const tokens = formatCompactCount(props.overview().systemEstimatedTokens);
    const count = blocks().length;
    return count > 0
      ? tr('{tokens} tok · {count} blocks', { tokens, count: formatCount(count) })
      : tr('{tokens} tok', { tokens });
  };

  return (
    <View
      style={{
        borderBottomWidth: theme().geometry.lineWidth,
        borderBottomColor: theme().colors.lineSoft,
      }}
    >
      <Button
        emphasis="bare"
        pressScale="none"
        accessibilityLabel={tr('System prompt')}
        onPress={props.toggle}
        style={{
          height: 32,
          paddingHorizontal: 12,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          width: '100%',
          borderRadius: 0,
        }}
        hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
        activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
        focusVisibleStyle={resolveFocusRingStyle(theme())}
      >
        <Icon name={props.open() ? 'down' : 'right'} size={12} color={theme().colors.muted} />
        <Text
          style={{
            fontSize: FONT_SIZES.small,
            lineHeight: 16,
            fontWeight: FONT_WEIGHTS.semibold,
            color: theme().colors.text,
          }}
        >
          {tr('System prompt')}
        </Text>
        <Text
          style={{
            ...tabularCode,
            fontSize: FONT_SIZES.caption,
            lineHeight: 16,
            color: theme().colors.muted,
            flex: 1,
            minWidth: 0,
            ...ellipsis,
          }}
        >
          {summaryMeta()}
        </Text>
      </Button>
      <If when={props.open()}>
        <View style={{ paddingHorizontal: 12, paddingBottom: 10 }}>
          <If
            when={blocks().length > 0}
            else={
              <If when={Boolean(props.overview().systemPrompt?.rendered)}>
                <View style={{ paddingTop: 6 }}>
                  <ClampedTextBlock
                    text={() => props.overview().systemPrompt?.rendered ?? ''}
                    threshold={SYSTEM_BLOCK_PREVIEW_LINES}
                    previewLines={SYSTEM_BLOCK_PREVIEW_LINES}
                  />
                </View>
              </If>
            }
          >
            <Each of={blocks()} key={(b, idx) => b.kind + ':' + String(idx)}>
              {(block, idx) => (
                <View
                  style={{
                    paddingVertical: 8,
                    borderTopWidth: idx() === 0 ? 0 : theme().geometry.lineWidth,
                    borderTopColor: theme().colors.lineSoft,
                    gap: 4,
                  }}
                >
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                    <Text
                      style={{
                        fontSize: FONT_SIZES.caption,
                        lineHeight: 15,
                        fontWeight: FONT_WEIGHTS.semibold,
                        color: theme().colors.secondary,
                        flex: 1,
                        minWidth: 0,
                        ...ellipsis,
                      }}
                    >
                      {systemBlockKindLabel(block().kind, block().label)}
                    </Text>
                    <Text
                      style={{
                        ...tabularCode,
                        fontSize: FONT_SIZES.micro,
                        lineHeight: 14,
                        color: theme().colors.muted,
                      }}
                    >
                      {'~' + formatCompactCount(block().estimatedTokens)}
                    </Text>
                  </View>
                  <ClampedTextBlock
                    text={() => block().text}
                    threshold={SYSTEM_BLOCK_PREVIEW_LINES}
                    previewLines={SYSTEM_BLOCK_PREVIEW_LINES}
                  />
                </View>
              )}
            </Each>
          </If>
        </View>
      </If>
    </View>
  );
}

function ToolIndexRow(props: { item: GroupedContextTool }) {
  const open = signal(false);
  const showSchema = signal(false);

  return (
    <View
      style={{
        borderBottomWidth: theme().geometry.lineWidth,
        borderBottomColor: theme().colors.lineSoft,
      }}
    >
      <Button
        emphasis="bare"
        pressScale="none"
        accessibilityLabel={props.item.tool.name}
        onPress={() => open.set(!open())}
        style={{
          height: 28,
          paddingHorizontal: 12,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          width: '100%',
          borderRadius: 0,
        }}
        hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
        activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
        focusVisibleStyle={resolveFocusRingStyle(theme())}
      >
        <Icon name={open() ? 'down' : 'right'} size={11} color={theme().colors.muted} />
        <View
          style={{
            width: 6,
            height: 6,
            borderRadius: 3,
            backgroundColor: props.item.called ? theme().colors.accent : 'transparent',
            borderWidth: props.item.called ? 0 : theme().geometry.lineWidth,
            borderColor: theme().colors.lineSoft,
            flexShrink: 0,
          }}
        />
        <Text
          style={{
            ...tabularCode,
            fontSize: FONT_SIZES.caption,
            lineHeight: 16,
            fontWeight: props.item.called ? FONT_WEIGHTS.semibold : FONT_WEIGHTS.regular,
            color: theme().colors.text,
            flexShrink: 0,
          }}
        >
          {props.item.displayName}
        </Text>
        <Text
          style={{
            fontSize: FONT_SIZES.caption,
            lineHeight: 16,
            color: theme().colors.muted,
            flex: 1,
            minWidth: 0,
            ...ellipsis,
          }}
        >
          {props.item.tool.description.split('\n')[0] ?? ''}
        </Text>
        <Text
          style={{
            ...tabularCode,
            fontSize: FONT_SIZES.micro,
            lineHeight: 14,
            color: theme().colors.muted,
            flexShrink: 0,
          }}
        >
          {'~' + formatCompactCount(props.item.tool.estimatedTokens)}
        </Text>
      </Button>
      <If when={open()}>
        <View style={{ paddingLeft: 32, paddingRight: 12, paddingBottom: 10, gap: 6 }}>
          <If when={props.item.tool.description.length > 0}>
            <Text
              style={{
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                color: theme().colors.secondary,
                userSelect: 'text',
              }}
            >
              {props.item.tool.description}
            </Text>
          </If>
          <View
            style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' }}
          >
            <Text
              style={{
                fontSize: FONT_SIZES.micro,
                lineHeight: 14,
                fontWeight: FONT_WEIGHTS.semibold,
                color: theme().colors.muted,
              }}
            >
              {showSchema()
                ? tr('Raw JSON Schema')
                : tr('Parameters ({count})', { count: formatCount(props.item.params.length) })}
            </Text>
            <Button
              emphasis="bare"
              pressScale="none"
              accessibilityLabel={
                showSchema() ? tr('Show parameter table') : tr('Show raw JSON Schema')
              }
              onPress={() => showSchema.set(!showSchema())}
              style={{
                paddingHorizontal: 6,
                paddingVertical: 2,
                borderRadius: resolveThemeNominalRadius(theme(), 4),
              }}
              hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
              activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
              focusVisibleStyle={resolveFocusRingStyle(theme())}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.micro,
                  lineHeight: 14,
                  color: theme().colors.accentText,
                }}
              >
                {showSchema() ? tr('Table') : tr('JSON Schema')}
              </Text>
            </Button>
          </View>
          <If
            when={showSchema()}
            else={
              <If
                when={props.item.params.length > 0}
                else={
                  <Text
                    style={{
                      fontSize: FONT_SIZES.caption,
                      lineHeight: 15,
                      color: theme().colors.muted,
                    }}
                  >
                    {tr('No parameters')}
                  </Text>
                }
              >
                <View>
                  <Each of={props.item.params} key={(row) => row.name}>
                    {(param, idx) => (
                      <View
                        style={{
                          flexDirection: 'row',
                          alignItems: 'flex-start',
                          gap: 8,
                          paddingVertical: 4,
                          borderTopWidth: idx() === 0 ? 0 : theme().geometry.lineWidth,
                          borderTopColor: theme().colors.lineSoft,
                        }}
                      >
                        <View style={{ width: 120, flexShrink: 0, gap: 1 }}>
                          <Text
                            style={{
                              ...tabularCode,
                              fontSize: FONT_SIZES.caption,
                              lineHeight: 15,
                              color: theme().colors.text,
                              userSelect: 'text',
                            }}
                          >
                            {param().name + (param().required ? '*' : '')}
                          </Text>
                          <Text
                            style={{
                              ...tabularCode,
                              fontSize: FONT_SIZES.micro,
                              lineHeight: 13,
                              color: theme().colors.muted,
                            }}
                          >
                            {param().type}
                          </Text>
                        </View>
                        <Text
                          style={{
                            fontSize: FONT_SIZES.caption,
                            lineHeight: 15,
                            color: theme().colors.secondary,
                            flex: 1,
                            minWidth: 0,
                            userSelect: 'text',
                          }}
                        >
                          {param().description ||
                            (param().enumValues ? param().enumValues!.join(' | ') : '—')}
                        </Text>
                      </View>
                    )}
                  </Each>
                </View>
              </If>
            }
          >
            <View
              style={{
                padding: 8,
                borderRadius: resolveThemeNominalRadius(theme(), 6),
                backgroundColor: theme().colors.surface,
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.lineSoft,
              }}
            >
              <ClampedTextBlock
                text={JSON.stringify(props.item.tool.inputSchema, null, 2)}
                threshold={14}
                previewLines={10}
                mono
                fadeBase={theme().colors.surface}
              />
            </View>
          </If>
        </View>
      </If>
    </View>
  );
}

function ToolsSection(props: {
  store: RequestContextStore;
  calledToolNames(): ReadonlySet<string>;
  open(): boolean;
  toggle(): void;
}) {
  const groups = computed(() => {
    const list = props.store.tools();
    if (!list) return [];
    return groupContextTools(list, props.calledToolNames());
  });
  const totalCount = () => props.store.toolsTotalCount();
  const calledCount = () => props.calledToolNames().size;

  return (
    <View
      style={{
        borderBottomWidth: theme().geometry.lineWidth,
        borderBottomColor: theme().colors.lineSoft,
      }}
    >
      <Button
        emphasis="bare"
        pressScale="none"
        accessibilityLabel={tr('Tool definitions')}
        onPress={() => {
          const next = !props.open();
          props.toggle();
          if (next) void props.store.ensureToolsLoaded();
        }}
        style={{
          height: 32,
          paddingHorizontal: 12,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          width: '100%',
          borderRadius: 0,
        }}
        hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
        activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
        focusVisibleStyle={resolveFocusRingStyle(theme())}
      >
        <Icon name={props.open() ? 'down' : 'right'} size={12} color={theme().colors.muted} />
        <Text
          style={{
            fontSize: FONT_SIZES.small,
            lineHeight: 16,
            fontWeight: FONT_WEIGHTS.semibold,
            color: theme().colors.text,
          }}
        >
          {tr('Tool definitions')}
        </Text>
        <Text
          style={{
            ...tabularCode,
            fontSize: FONT_SIZES.caption,
            lineHeight: 16,
            color: theme().colors.muted,
            flex: 1,
            minWidth: 0,
            ...ellipsis,
          }}
        >
          {calledCount() > 0
            ? tr('{count} tools · {called} used', {
                count: formatCount(totalCount()),
                called: formatCount(calledCount()),
              })
            : tr('{count} tools', { count: formatCount(totalCount()) })}
        </Text>
      </Button>
      <If when={props.open()}>
        <View>
          <If when={props.store.loadingTools() && !props.store.tools()}>
            <View style={{ padding: 12, flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <LoadingIndicator
                size={13}
                color={theme().colors.muted}
                label={tr('Loading tool definitions…')}
              />
              <Text
                style={{
                  fontSize: FONT_SIZES.caption,
                  lineHeight: 16,
                  color: theme().colors.muted,
                }}
              >
                {tr('Loading tool definitions…')}
              </Text>
            </View>
          </If>
          <Each of={groups()} key={(g) => g.namespace || '__core__'}>
            {(group) => (
              <View>
                <View
                  style={{
                    paddingHorizontal: 12,
                    paddingTop: 8,
                    paddingBottom: 4,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    backgroundColor: surfaceTint(
                      theme().surfaces.panel.background,
                      theme().colors.surface,
                      0.5,
                    ),
                    borderBottomWidth: theme().geometry.lineWidth,
                    borderBottomColor: theme().colors.lineSoft,
                  }}
                >
                  <Text
                    style={{
                      ...tabularCode,
                      fontSize: FONT_SIZES.micro,
                      lineHeight: 14,
                      fontWeight: FONT_WEIGHTS.semibold,
                      color: theme().colors.secondary,
                    }}
                  >
                    {group().namespace
                      ? (group().isMcp ? 'MCP · ' : '') + group().namespace
                      : tr('Built-in')}
                  </Text>
                  <Text
                    style={{
                      ...tabularCode,
                      fontSize: FONT_SIZES.micro,
                      lineHeight: 14,
                      color: theme().colors.muted,
                    }}
                  >
                    {formatCount(group().tools.length)}
                  </Text>
                </View>
                <Each of={group().tools} key={(t) => t.tool.name}>
                  {(item) => <ToolIndexRow item={item()} />}
                </Each>
              </View>
            )}
          </Each>
          <If when={Boolean(props.store.toolsNextCursor())}>
            <View style={{ padding: 8, alignItems: 'flex-start' }}>
              <Button
                emphasis="quiet"
                disabled={props.store.loadingTools()}
                onPress={() => void props.store.loadMoreTools()}
                style={{
                  paddingHorizontal: 10,
                  paddingVertical: 5,
                  borderRadius: resolveThemeNominalRadius(theme(), 6),
                }}
              >
                <Text
                  style={{
                    fontSize: FONT_SIZES.caption,
                    lineHeight: 16,
                    color: theme().colors.accentText,
                  }}
                >
                  {props.store.loadingTools() ? tr('Loading…') : tr('Load more tools')}
                </Text>
              </Button>
            </View>
          </If>
        </View>
      </If>
    </View>
  );
}

const RAW_CHILDREN_LIMIT = 40;

function LazyJsonNode(props: {
  label: string;
  value: unknown;
  depth: number;
  defaultOpen?: boolean;
}) {
  const open = signal(Boolean(props.defaultOpen));
  const limit = signal(RAW_CHILDREN_LIMIT);

  const isArray = Array.isArray(props.value);
  const isObject = !isArray && props.value !== null && typeof props.value === 'object';
  const isContainer = isArray || isObject;

  if (!isContainer) {
    const rendered =
      typeof props.value === 'string'
        ? JSON.stringify(props.value)
        : props.value === null
          ? 'null'
          : String(props.value);
    const valColor =
      typeof props.value === 'string'
        ? theme().colors.success
        : typeof props.value === 'number'
          ? theme().colors.accentText
          : typeof props.value === 'boolean'
            ? theme().colors.warning
            : theme().colors.muted;
    return (
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'flex-start',
          gap: 6,
          paddingLeft: props.depth * 14,
          paddingVertical: 2,
        }}
      >
        <Text
          style={{
            ...tabularCode,
            fontSize: FONT_SIZES.caption,
            lineHeight: 16,
            color: theme().colors.secondary,
          }}
        >
          {props.label + ':'}
        </Text>
        <Text
          style={{
            ...tabularCode,
            fontSize: FONT_SIZES.caption,
            lineHeight: 16,
            color: valColor,
            flex: 1,
            minWidth: 0,
            userSelect: 'text',
          }}
        >
          {rendered}
        </Text>
      </View>
    );
  }

  const entries = computed<[string, unknown][]>(() => {
    if (!open()) return [];
    if (isArray) {
      return (props.value as unknown[]).map((v, i): [string, unknown] => [String(i), v]);
    }
    return Object.entries(props.value as Record<string, unknown>);
  });

  const totalCount = isArray
    ? (props.value as unknown[]).length
    : Object.keys(props.value as Record<string, unknown>).length;
  const summary = isArray ? '[' + String(totalCount) + ']' : '{' + String(totalCount) + '}';
  const visibleEntries = computed(() => entries().slice(0, limit()));

  return (
    <View>
      <Button
        emphasis="bare"
        pressScale="none"
        accessibilityLabel={props.label}
        onPress={() => open.set(!open())}
        style={{
          paddingLeft: props.depth * 14,
          paddingRight: 8,
          paddingVertical: 3,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 6,
          width: '100%',
          borderRadius: 0,
        }}
        hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
        activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
        focusVisibleStyle={resolveFocusRingStyle(theme())}
      >
        <Icon name={open() ? 'down' : 'right'} size={11} color={theme().colors.muted} />
        <Text
          style={{
            ...tabularCode,
            fontSize: FONT_SIZES.caption,
            lineHeight: 16,
            fontWeight: props.depth === 0 ? FONT_WEIGHTS.semibold : FONT_WEIGHTS.regular,
            color: theme().colors.text,
          }}
        >
          {props.label}
        </Text>
        <Text
          style={{
            ...tabularCode,
            fontSize: FONT_SIZES.micro,
            lineHeight: 14,
            color: theme().colors.muted,
          }}
        >
          {summary}
        </Text>
      </Button>
      <If when={open()}>
        <View>
          <Each of={visibleEntries()} key={([k]) => k}>
            {(entry) => (
              <LazyJsonNode label={entry()[0]} value={entry()[1]} depth={props.depth + 1} />
            )}
          </Each>
          <If when={entries().length > limit()}>
            <Button
              emphasis="bare"
              pressScale="none"
              onPress={() => limit.set(limit() + RAW_CHILDREN_LIMIT)}
              style={{
                paddingLeft: (props.depth + 1) * 14,
                paddingVertical: 4,
              }}
              hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
              activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
              focusVisibleStyle={resolveFocusRingStyle(theme())}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.caption,
                  lineHeight: 15,
                  color: theme().colors.accentText,
                }}
              >
                {tr('Show more ({remaining} remaining)', {
                  remaining: formatCount(entries().length - limit()),
                })}
              </Text>
            </Button>
          </If>
        </View>
      </If>
    </View>
  );
}

type MessageListRow =
  | { kind: 'system-header'; rowKey: string }
  | { kind: 'tools-header'; rowKey: string }
  | { kind: 'prefix-fold'; rowKey: string; count: number }
  | { kind: 'message'; rowKey: string; message: RequestContextMessage; isAdded: boolean }
  | { kind: 'load-more'; rowKey: string };

export function RequestContextView(props: {
  sessionId: string;
  store: RequestContextStore;
  hasLocator(): boolean;
  expanded(): boolean;
  previewImage?: (image: ImagePreview) => void;
}) {
  const viewMode = signal<RequestContextViewMode>('structured');
  const systemOpen = signal(false);
  const toolsOpen = signal(false);
  const prefixExpanded = signal(false);
  const activeAnchorId = signal<string>('system');
  const highlightedMessageIndex = signal<number | null>(null);
  const expandedTextKeys = signal<ReadonlySet<string>>(new Set());
  const copiedFlash = signal(false);
  let listRef: ListRef | undefined;
  let highlightTimer: ReturnType<typeof setTimeout> | null = null;
  let copyTimer: ReturnType<typeof setTimeout> | null = null;

  const isTextExpanded = (key: string) => expandedTextKeys().has(key);
  const toggleTextExpanded = (key: string) => {
    const next = new Set(untracked(expandedTextKeys));
    if (next.has(key)) next.delete(key);
    else next.add(key);
    expandedTextKeys.set(next);
  };

  // Reset per-request fold and text-expand state only when the target request key actually changes.
  let lastTargetKey: string | null = null;
  effect(() => {
    const nextKey = props.store.currentKey();
    if (nextKey === lastTargetKey) return;
    lastTargetKey = nextKey;
    prefixExpanded.set(false);
    highlightedMessageIndex.set(null);
    expandedTextKeys.set(new Set());
    copiedFlash.set(false);
  });

  // Load tools when Raw mode or the tools drawer opens for a ready target; never auto-retry errors.
  effect(() => {
    const wantsTools = viewMode() === 'raw' || toolsOpen();
    const targetKey = props.store.readyTargetKey();
    if (wantsTools && targetKey && !untracked(props.store.error)) {
      void props.store.ensureToolsLoaded();
    }
  });

  const delayedLoading = useDelayedLoading(() => props.store.loading() && !props.store.overview(), {
    delay: 150,
  });

  const nonSystemMessages = computed(() =>
    props.store.messages().filter((msg) => msg.role !== 'system'),
  );
  const partition = computed(() =>
    partitionContextMessages(props.store.messages(), props.store.messagesTotalCount()),
  );
  const calledToolNames = computed(() => collectCalledToolNames(props.store.messages()));
  const toolLinks = computed(() => buildToolCallLinkIndex(props.store.messages()));

  const composition = computed(() => {
    const ov = props.store.overview();
    if (!ov) return null;
    return computeContextComposition(ov, partition().addedEstimatedTokens);
  });

  const paramChips = computed(() => {
    const ov = props.store.overview();
    return ov ? formatNonDefaultParameters(ov.parameters) : [];
  });

  const listRows = computed<MessageListRow[]>(() => {
    const ov = props.store.overview();
    if (!ov) return [];
    const scope = (props.store.currentKey() ?? ov.attemptId) + ':' + ov.fidelity;
    const rows: MessageListRow[] = [];
    if (ov.systemPrompt || ov.systemEstimatedTokens > 0) {
      rows.push({ kind: 'system-header', rowKey: scope + ':system-header' });
    }
    if (ov.toolCount > 0) {
      rows.push({ kind: 'tools-header', rowKey: scope + ':tools-header' });
    }
    const msgs = nonSystemMessages();
    const part = partition();
    if (part.shouldCollapsePrefix && !prefixExpanded()) {
      rows.push({ kind: 'prefix-fold', rowKey: scope + ':prefix-fold', count: part.prefixCount });
      for (let i = part.addedStartIndex; i < msgs.length; i += 1) {
        const msg = msgs[i]!;
        rows.push({
          kind: 'message',
          rowKey: scope + ':msg:' + String(msg.index),
          message: msg,
          isAdded: true,
        });
      }
    } else {
      for (let i = 0; i < msgs.length; i += 1) {
        const msg = msgs[i]!;
        rows.push({
          kind: 'message',
          rowKey: scope + ':msg:' + String(msg.index),
          message: msg,
          isAdded: i >= part.addedStartIndex,
        });
      }
    }
    if (props.store.messagesNextCursor()) {
      rows.push({ kind: 'load-more', rowKey: scope + ':load-more' });
    }
    return rows;
  });

  const outlineItems = computed<ContextOutlineItem[]>(() => {
    const ov = props.store.overview();
    if (!ov) return [];
    return buildContextOutline(ov, props.store.messages(), partition(), prefixExpanded());
  });

  const jumpToMessageIndex = (messageIndex: number) => {
    const part = partition();
    const msgs = nonSystemMessages();
    const posInNonSystem = msgs.findIndex((m) => m.index === messageIndex);
    if (
      posInNonSystem >= 0 &&
      part.shouldCollapsePrefix &&
      !prefixExpanded() &&
      posInNonSystem < part.addedStartIndex
    ) {
      prefixExpanded.set(true);
    }
    const rows = listRows();
    const rowIdx = rows.findIndex((r) => r.kind === 'message' && r.message.index === messageIndex);
    if (rowIdx >= 0) {
      listRef?.scrollToIndex({ index: rowIdx, viewPosition: 0.12, animated: false });
      activeAnchorId.set('msg-' + String(messageIndex));
      highlightedMessageIndex.set(messageIndex);
      if (highlightTimer) clearTimeout(highlightTimer);
      highlightTimer = setTimeout(() => {
        highlightTimer = null;
        highlightedMessageIndex.set(null);
      }, 1400);
    }
  };

  const jumpToOutline = (item: ContextOutlineItem) => {
    activeAnchorId.set(item.id);
    const rows = listRows();
    if (item.kind === 'section') {
      const targetKind = item.id === 'system' ? 'system-header' : 'tools-header';
      if (item.id === 'system' && !systemOpen()) systemOpen.set(true);
      if (item.id === 'tools' && !toolsOpen()) {
        toolsOpen.set(true);
        void props.store.ensureToolsLoaded();
      }
      const idx = rows.findIndex((r) => r.kind === targetKind);
      if (idx >= 0) listRef?.scrollToIndex({ index: idx, viewPosition: 0, animated: false });
      return;
    }
    if (item.kind === 'prefix') {
      prefixExpanded.set(true);
      const idx = rows.findIndex((r) => r.kind === 'prefix-fold');
      if (idx >= 0) listRef?.scrollToIndex({ index: idx, viewPosition: 0, animated: false });
      return;
    }
    jumpToMessageIndex(item.messageIndex);
  };

  const copyPayload = async (format: 'json' | 'text') => {
    const targetKey = props.store.currentKey();
    if (!targetKey || !props.store.overview()) return;
    let snapshot: Awaited<ReturnType<RequestContextStore['prepareExportSnapshot']>>;
    try {
      snapshot = await props.store.prepareExportSnapshot();
    } catch {
      return;
    }
    if (!snapshot || props.store.currentKey() !== targetKey) return;
    const content =
      format === 'json'
        ? formatContextAsJson(snapshot.overview, snapshot.messages, snapshot.tools)
        : formatContextAsPlainText(snapshot.overview, snapshot.messages, snapshot.tools);
    const result = await Clipboard.writeText(content);
    if (result !== 'failed' && props.store.currentKey() === targetKey) {
      copiedFlash.set(true);
      if (copyTimer) clearTimeout(copyTimer);
      copyTimer = setTimeout(() => {
        copyTimer = null;
        copiedFlash.set(false);
      }, 1500);
    }
  };

  const rawSections = computed(() => {
    const ov = props.store.overview();
    if (!ov) return null;
    return buildRawSections(ov, props.store.messages(), props.store.tools());
  });

  const showOutline = () =>
    props.expanded() && platform.idiom !== 'terminal' && viewMode() === 'structured';

  const desktop = () => !theme().terminal;

  return (
    <View style={{ flex: 1, flexDirection: 'column', minHeight: 0, minWidth: 0 }}>
      <If when={!props.hasLocator()}>
        <View style={{ padding: 16, gap: 6 }}>
          <Text
            style={{ fontSize: FONT_SIZES.small, lineHeight: 18, color: theme().colors.secondary }}
          >
            {tr('Model request context is not available for this external or imported entry.')}
          </Text>
        </View>
      </If>

      <If when={props.hasLocator() && Boolean(props.store.error()) && !props.store.overview()}>
        <View style={{ padding: 16, gap: 10, alignItems: 'flex-start' }}>
          <Text
            style={{ fontSize: FONT_SIZES.small, lineHeight: 18, color: theme().colors.danger }}
          >
            {props.store.error()!}
          </Text>
          <Button
            emphasis="quiet"
            onPress={props.store.retry}
            style={{
              paddingHorizontal: 10,
              paddingVertical: 5,
              borderRadius: resolveThemeNominalRadius(theme(), 6),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
          >
            <Icon name="refresh" size={13} color={theme().colors.text} />
            <Text
              style={{ fontSize: FONT_SIZES.small, lineHeight: 16, color: theme().colors.text }}
            >
              {tr('Retry')}
            </Text>
          </Button>
        </View>
      </If>

      <If when={props.hasLocator() && delayedLoading()}>
        <View
          style={{
            padding: 16,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
        >
          <LoadingIndicator
            size={14}
            color={theme().colors.muted}
            label={tr('Loading model context…')}
          />
          <Text style={{ fontSize: FONT_SIZES.small, lineHeight: 16, color: theme().colors.muted }}>
            {tr('Loading model context…')}
          </Text>
        </View>
      </If>

      <If when={Boolean(props.store.overview())}>
        {/* Sticky top bar: Structured|Raw + Copy + 6pt 4-color composition bar + non-default params */}
        <View
          style={{
            paddingHorizontal: 12,
            paddingTop: 8,
            paddingBottom: 8,
            gap: 7,
            borderBottomWidth: theme().geometry.lineWidth,
            borderBottomColor: theme().colors.lineSoft,
            backgroundColor: theme().surfaces.panel.background,
            flexShrink: 0,
          }}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
            }}
          >
            <SegmentedControl
              size="sm"
              accessibilityLabel={tr('Context view mode')}
              options={[
                { value: 'structured' as const, label: tr('Structured') },
                { value: 'raw' as const, label: tr('Raw') },
              ]}
              value={viewMode()}
              onChange={(next) => viewMode.set(next)}
            />

            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 2 }}>
              <Button
                emphasis="quiet"
                pressScale="icon"
                accessibilityLabel={tr('Copy context JSON')}
                tooltip={renderTip(() => tr('Copy context JSON'))}
                onPress={() => void copyPayload('json')}
                style={{
                  minHeight: 24,
                  height: 24,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), 6),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 5,
                }}
              >
                <Icon
                  name={copiedFlash() ? 'check' : 'copy'}
                  size={12}
                  color={copiedFlash() ? theme().colors.success : theme().colors.secondary}
                />
                <Text
                  style={{
                    fontSize: FONT_SIZES.caption,
                    lineHeight: 15,
                    color: theme().colors.text,
                  }}
                >
                  {copiedFlash() ? tr('Copied') : tr('Copy')}
                </Text>
              </Button>
              <Menu
                offset={4}
                margin={8}
                popupStartingStyle={dropdownMotionConfig(theme()).popupStartingStyle}
                popupEndingStyle={dropdownMotionConfig(theme()).popupEndingStyle}
                popupStyle={[
                  floatingSurfaceStyle(theme()),
                  dropdownMotionConfig(theme()).popupTransitionStyle,
                ]}
                trigger={
                  <Button
                    emphasis="quiet"
                    pressScale="icon"
                    accessibilityLabel={tr('More copy formats')}
                    tooltip={renderTip(() => tr('Copy options'))}
                    style={{
                      minHeight: 24,
                      height: 24,
                      width: 22,
                      paddingHorizontal: 0,
                      paddingVertical: 0,
                      borderRadius: resolveThemeNominalRadius(theme(), 6),
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <Icon name="down" size={11} color={theme().colors.muted} />
                  </Button>
                }
              >
                <MenuItem
                  accessibilityLabel={tr('Copy as JSON')}
                  onSelect={() => void copyPayload('json')}
                  style={resolveMenuRowStyle(theme())}
                  hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                >
                  <Text style={resolveMenuLabelStyle(theme())}>{tr('Copy as JSON')}</Text>
                </MenuItem>
                <MenuItem
                  accessibilityLabel={tr('Copy as plain text')}
                  onSelect={() => void copyPayload('text')}
                  style={resolveMenuRowStyle(theme())}
                  hoverStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
                >
                  <Text style={resolveMenuLabelStyle(theme())}>{tr('Copy as plain text')}</Text>
                </MenuItem>
              </Menu>
            </View>
          </View>

          {/* 6pt 4-color composition bar with cache boundary tick */}
          <If when={Boolean(composition() && composition()!.segments.length > 0)}>
            <View style={{ gap: 4 }}>
              <View
                tooltip={renderTip(() => {
                  const comp = composition();
                  if (!comp) return '';
                  const parts = comp.segments.map(
                    (s) => compositionSegmentLabel(s.key) + ' ' + formatCompactCount(s.tokens),
                  );
                  if (comp.cacheReadTokens > 0) {
                    parts.push(tr('Cache read') + ' ' + formatCompactCount(comp.cacheReadTokens));
                  }
                  return parts.join(' · ');
                })}
                style={{
                  position: 'relative',
                  height: 6,
                  borderRadius: 3,
                  overflow: 'hidden',
                  backgroundColor: theme().colors.raised,
                  flexDirection: 'row',
                  gap: 1,
                }}
              >
                <Each of={composition()!.segments} key={(s) => s.key}>
                  {(seg) => (
                    <View
                      style={{
                        flex: seg().share,
                        backgroundColor: compositionSegmentColor(seg().key),
                        minWidth: 2,
                      }}
                    />
                  )}
                </Each>
                <If when={composition()!.cacheReadRatio !== null}>
                  <View
                    style={{
                      position: 'absolute',
                      top: 0,
                      bottom: 0,
                      left: percentWidth(composition()!.cacheReadRatio!),
                      width: 2,
                      backgroundColor: theme().colors.text,
                    }}
                  />
                </If>
              </View>
              <View
                style={{ flexDirection: 'row', alignItems: 'center', gap: 10, flexWrap: 'wrap' }}
              >
                <Each of={composition()!.segments} key={(s) => s.key}>
                  {(seg) => (
                    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                      <View
                        style={{
                          width: 6,
                          height: 6,
                          borderRadius: 3,
                          backgroundColor: compositionSegmentColor(seg().key),
                        }}
                      />
                      <Text
                        style={{
                          ...tabularCode,
                          fontSize: FONT_SIZES.micro,
                          lineHeight: 14,
                          color: theme().colors.muted,
                        }}
                      >
                        {compositionSegmentLabel(seg().key) +
                          ' ' +
                          formatCompactCount(seg().tokens)}
                      </Text>
                    </View>
                  )}
                </Each>
                <If when={composition()!.cacheReadTokens > 0}>
                  <Text
                    style={{
                      ...tabularCode,
                      fontSize: FONT_SIZES.micro,
                      lineHeight: 14,
                      color: theme().colors.success,
                    }}
                  >
                    {tr('Cache {tokens}', {
                      tokens: formatCompactCount(composition()!.cacheReadTokens),
                    })}
                  </Text>
                </If>
              </View>
            </View>
          </If>

          {/* Single-line tabular-nums non-default parameters summary */}
          <If when={paramChips().length > 0}>
            <Text
              style={{
                ...tabularCode,
                fontSize: FONT_SIZES.micro,
                lineHeight: 15,
                color: theme().colors.muted,
                userSelect: 'text',
                ...ellipsis,
              }}
            >
              {paramChips().join(' · ')}
            </Text>
          </If>
        </View>

        {/* Inline error banner when pagination or tools fetch fails after overview loaded */}
        <If when={Boolean(props.store.error())}>
          <View
            style={{
              paddingHorizontal: 12,
              paddingVertical: 6,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
              borderBottomWidth: theme().geometry.lineWidth,
              borderBottomColor: theme().colors.lineSoft,
              backgroundColor: surfaceTint(
                theme().surfaces.panel.background,
                theme().colors.danger,
                theme().dark ? 0.14 : 0.08,
              ),
            }}
          >
            <Text
              style={{
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                color: theme().colors.danger,
                flex: 1,
                minWidth: 0,
                ...ellipsis,
              }}
            >
              {props.store.error()!}
            </Text>
            <Button
              emphasis="bare"
              pressScale="none"
              onPress={props.store.retry}
              style={{
                paddingHorizontal: 6,
                paddingVertical: 2,
                borderRadius: resolveThemeNominalRadius(theme(), 4),
              }}
              hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
              activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
              focusVisibleStyle={resolveFocusRingStyle(theme())}
            >
              <Text
                style={{
                  fontSize: FONT_SIZES.caption,
                  lineHeight: 15,
                  color: theme().colors.accentText,
                }}
              >
                {tr('Retry')}
              </Text>
            </Button>
          </View>
        </If>

        {/* Body: Structured (optional 220px outline + virtualized <List>) or Raw lazy JSON tree */}
        <If when={viewMode() === 'structured'}>
          <View style={{ flex: 1, flexDirection: 'row', minHeight: 0, minWidth: 0 }}>
            <If when={showOutline()}>
              <Scroll
                style={{
                  width: 220,
                  flexShrink: 0,
                  minHeight: 0,
                  borderRightWidth: theme().geometry.lineWidth,
                  borderRightColor: theme().colors.lineSoft,
                  backgroundColor: surfaceTint(
                    theme().surfaces.panel.background,
                    theme().colors.background,
                    0.35,
                  ),
                }}
              >
                <View style={{ paddingVertical: 6 }}>
                  <Each of={outlineItems()} key={(item) => item.id}>
                    {(item) => {
                      const active = () => activeAnchorId() === item().id;
                      const current = item();
                      return (
                        <Button
                          emphasis="bare"
                          pressScale="none"
                          accessibilityLabel={
                            current.kind === 'section'
                              ? current.label
                              : current.kind === 'prefix'
                                ? tr('History prefix')
                                : current.preview
                          }
                          onPress={() => jumpToOutline(current)}
                          style={{
                            minHeight: 26,
                            height: 26,
                            paddingHorizontal: 10,
                            paddingVertical: 0,
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 6,
                            width: '100%',
                            borderRadius: 0,
                            backgroundColor: active()
                              ? surfaceTint(
                                  theme().surfaces.panel.background,
                                  theme().colors.accent,
                                  theme().dark ? 0.16 : 0.1,
                                )
                              : 'transparent',
                            ...resolveInteractiveTransition(theme()),
                          }}
                          hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
                          activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
                          focusVisibleStyle={resolveFocusRingStyle(theme())}
                        >
                          <If when={current.kind === 'section'}>
                            <Text
                              style={{
                                fontSize: FONT_SIZES.caption,
                                lineHeight: 15,
                                fontWeight: FONT_WEIGHTS.semibold,
                                color: active() ? theme().colors.accentText : theme().colors.text,
                                flex: 1,
                                minWidth: 0,
                                ...ellipsis,
                              }}
                            >
                              {current.kind === 'section'
                                ? current.id === 'system'
                                  ? tr('System prompt')
                                  : tr('Tool definitions')
                                : ''}
                            </Text>
                            <Text
                              style={{
                                ...tabularCode,
                                fontSize: FONT_SIZES.micro,
                                lineHeight: 14,
                                color: theme().colors.muted,
                              }}
                            >
                              {current.kind === 'section' ? current.meta : ''}
                            </Text>
                          </If>
                          <If when={current.kind === 'prefix'}>
                            <Text
                              style={{
                                fontSize: FONT_SIZES.caption,
                                lineHeight: 15,
                                color: theme().colors.muted,
                                flex: 1,
                                minWidth: 0,
                                ...ellipsis,
                              }}
                            >
                              {current.kind === 'prefix'
                                ? tr('History ({count})', { count: formatCount(current.count) })
                                : ''}
                            </Text>
                          </If>
                          <If when={current.kind === 'message'}>
                            <View
                              style={{
                                width: 5,
                                height: 5,
                                borderRadius: 3,
                                backgroundColor:
                                  current.kind === 'message'
                                    ? roleAccent(current.role)
                                    : theme().colors.muted,
                                flexShrink: 0,
                              }}
                            />
                            <Text
                              style={{
                                fontSize: FONT_SIZES.caption,
                                lineHeight: 15,
                                color: active()
                                  ? theme().colors.accentText
                                  : theme().colors.secondary,
                                flex: 1,
                                minWidth: 0,
                                ...ellipsis,
                              }}
                            >
                              {current.kind === 'message' ? current.preview : ''}
                            </Text>
                          </If>
                        </Button>
                      );
                    }}
                  </Each>
                </View>
              </Scroll>
            </If>

            <List
              ref={(node) => {
                listRef = node;
              }}
              each={listRows()}
              estimatedItemSize={72}
              onLoadMore={() => {
                if (
                  props.store.messagesNextCursor() &&
                  !untracked(props.store.loadingMoreMessages)
                ) {
                  void props.store.loadMoreMessages();
                }
              }}
              keyExtractor={(row) => row.rowKey}
              style={{ flex: 1, minHeight: 0, minWidth: 0 }}
            >
              {(row) => {
                // NSH <List> reuses cells across rows; read row() reactively inside each branch.
                const msg = () => {
                  const current = row();
                  return current.kind === 'message' ? current.message : null;
                };
                const isAdded = () => {
                  const current = row();
                  return current.kind === 'message' && current.isAdded;
                };
                const prefixCount = () => {
                  const current = row();
                  return current.kind === 'prefix-fold' ? current.count : 0;
                };
                const highlighted = () => {
                  const current = msg();
                  return current !== null && highlightedMessageIndex() === current.index;
                };
                const rowBg = () =>
                  highlighted()
                    ? surfaceTint(
                        theme().surfaces.panel.background,
                        theme().colors.accent,
                        theme().dark ? 0.2 : 0.14,
                      )
                    : isAdded()
                      ? surfaceTint(
                          theme().surfaces.panel.background,
                          theme().colors.accent,
                          theme().dark ? 0.08 : 0.045,
                        )
                      : 'transparent';
                const messageParts = computed(() => {
                  const current = row();
                  if (current.kind !== 'message') return [];
                  return current.message.parts.map((part, idx) => ({
                    key: current.rowKey + ':p' + String(idx),
                    part,
                  }));
                });

                return (
                  <View>
                    <If when={row().kind === 'system-header' && Boolean(props.store.overview())}>
                      <SystemPromptSection
                        overview={() => props.store.overview()!}
                        open={systemOpen}
                        toggle={() => systemOpen.set(!systemOpen())}
                      />
                    </If>

                    <If when={row().kind === 'tools-header'}>
                      <ToolsSection
                        store={props.store}
                        calledToolNames={calledToolNames}
                        open={toolsOpen}
                        toggle={() => toolsOpen.set(!toolsOpen())}
                      />
                    </If>

                    <If when={row().kind === 'prefix-fold'}>
                      <View
                        style={{
                          borderBottomWidth: theme().geometry.lineWidth,
                          borderBottomColor: theme().colors.lineSoft,
                        }}
                      >
                        <Button
                          emphasis="bare"
                          pressScale="none"
                          accessibilityLabel={tr('Expand earlier history messages')}
                          onPress={() => prefixExpanded.set(true)}
                          style={{
                            height: 32,
                            paddingHorizontal: 12,
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 8,
                            width: '100%',
                            borderRadius: 0,
                            backgroundColor: surfaceTint(
                              theme().surfaces.panel.background,
                              theme().colors.surface,
                              0.4,
                            ),
                          }}
                          hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
                          activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
                          focusVisibleStyle={resolveFocusRingStyle(theme())}
                        >
                          <Icon name="right" size={12} color={theme().colors.muted} />
                          <Text
                            style={{
                              fontSize: FONT_SIZES.caption,
                              lineHeight: 16,
                              color: theme().colors.secondary,
                            }}
                          >
                            {tr('History prefix · {count} earlier messages', {
                              count: formatCount(prefixCount()),
                            })}
                          </Text>
                        </Button>
                      </View>
                    </If>

                    <If when={row().kind === 'load-more'}>
                      <View
                        style={{
                          paddingHorizontal: 12,
                          paddingVertical: 10,
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 8,
                        }}
                      >
                        <Button
                          emphasis="quiet"
                          disabled={props.store.loadingMoreMessages()}
                          onPress={() => void props.store.loadMoreMessages()}
                          style={{
                            paddingHorizontal: 10,
                            paddingVertical: 5,
                            borderRadius: resolveThemeNominalRadius(theme(), 6),
                          }}
                        >
                          <Text
                            style={{
                              fontSize: FONT_SIZES.caption,
                              lineHeight: 16,
                              color: theme().colors.accentText,
                            }}
                          >
                            {props.store.loadingMoreMessages()
                              ? tr('Loading more messages…')
                              : tr('Load more messages ({loaded}/{total})', {
                                  loaded: formatCount(props.store.messages().length),
                                  total: formatCount(props.store.messagesTotalCount()),
                                })}
                          </Text>
                        </Button>
                      </View>
                    </If>

                    <If when={row().kind === 'message'}>
                      <View
                        style={{
                          position: 'relative',
                          paddingHorizontal: 12,
                          paddingVertical: desktop() ? 9 : 6,
                          gap: 6,
                          borderBottomWidth: theme().geometry.lineWidth,
                          borderBottomColor: theme().colors.lineSoft,
                          backgroundColor: rowBg(),
                        }}
                      >
                        <If when={isAdded() || highlighted()}>
                          <View
                            style={{
                              position: 'absolute',
                              left: 0,
                              top: 0,
                              bottom: 0,
                              width: highlighted() ? 3 : 2,
                              backgroundColor: theme().colors.accent,
                            }}
                          />
                        </If>
                        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                          <View
                            style={{
                              width: 6,
                              height: 6,
                              borderRadius: 3,
                              backgroundColor: roleAccent(msg()?.role ?? 'user'),
                              flexShrink: 0,
                            }}
                          />
                          <Text
                            style={{
                              fontSize: FONT_SIZES.caption,
                              lineHeight: 15,
                              fontWeight: FONT_WEIGHTS.semibold,
                              color: theme().colors.text,
                            }}
                          >
                            {roleLabel(msg()?.role ?? 'user')}
                          </Text>
                          <Text
                            style={{
                              ...tabularCode,
                              fontSize: FONT_SIZES.micro,
                              lineHeight: 14,
                              color: theme().colors.muted,
                            }}
                          >
                            {'#' + String(msg()?.index ?? 0)}
                          </Text>
                          <If when={Boolean(msg()?.isPinnedMemory)}>
                            <Text
                              style={{
                                fontSize: FONT_SIZES.micro,
                                lineHeight: 14,
                                color: theme().colors.accentText,
                              }}
                            >
                              {tr('Pinned memory')}
                            </Text>
                          </If>
                          <If when={Boolean(msg()?.isNativeCheckpoint)}>
                            <Text
                              style={{
                                fontSize: FONT_SIZES.micro,
                                lineHeight: 14,
                                color: theme().colors.secondary,
                              }}
                            >
                              {tr('Compaction checkpoint')}
                            </Text>
                          </If>
                          <If when={isAdded()}>
                            <Text
                              style={{
                                fontSize: FONT_SIZES.micro,
                                lineHeight: 14,
                                color: theme().colors.accentText,
                              }}
                            >
                              {tr('Added')}
                            </Text>
                          </If>
                        </View>
                        <View style={{ gap: 6 }}>
                          <Each of={messageParts()} key={(entry) => entry.key}>
                            {(entry) => (
                              <MessagePartView
                                part={entry().part}
                                partKey={entry().key}
                                sessionId={props.sessionId}
                                toolLinks={toolLinks}
                                isTextExpanded={isTextExpanded}
                                toggleTextExpanded={toggleTextExpanded}
                                onJumpToMessage={jumpToMessageIndex}
                                previewImage={props.previewImage}
                              />
                            )}
                          </Each>
                        </View>
                      </View>
                    </If>
                  </View>
                );
              }}
            </List>
          </View>
        </If>

        <If when={viewMode() === 'raw' && Boolean(rawSections())}>
          <Scroll style={{ flex: 1, minHeight: 0 }}>
            <View style={{ paddingVertical: 8, paddingHorizontal: 10, gap: 2 }}>
              <Each
                of={['system', 'tools', 'messages', 'options'] as RawTopSectionKey[]}
                key={(key) => key}
              >
                {(sectionKey) => (
                  <View
                    style={{
                      borderBottomWidth: theme().geometry.lineWidth,
                      borderBottomColor: theme().colors.lineSoft,
                      paddingVertical: 4,
                    }}
                  >
                    <LazyJsonNode
                      label={sectionKey()}
                      value={rawSections()![sectionKey()]}
                      depth={0}
                      defaultOpen={false}
                    />
                  </View>
                )}
              </Each>
            </View>
          </Scroll>
        </If>
      </If>
    </View>
  );
}
