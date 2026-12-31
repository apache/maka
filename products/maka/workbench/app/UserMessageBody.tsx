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

import { computed, effect, signal, Text, View, windowSize, type JSX, type Signal } from 'nsh';
import {
  searchMatchBackground,
  splitHighlightRuns,
  type PreviewSearchHighlighter,
} from './conversationFindCore';
import { roomInvitation } from './RoomInviteCard';
import { appearance } from './appearance';
import { tr } from './locale';
import {
  Button,
  DisclosureChevron,
  FONT_SIZES,
  resolveControlStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadingTextStyle,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';
import {
  hasHardLineOverflow,
  isTextLayoutOverflowing,
  normalizeUserMessagePreviewText,
  userMessagePreview,
  userMessagePreviewLines,
} from '../../../../plugins/shared/userMessagePreview';

export function userMessagePreviewText(text: string): string | null {
  return userMessagePreview(
    text.replace(roomInvitation, () => tr('Room invitation')),
    windowSize().width < 600,
  );
}

export function UserMessageBody(props: {
  text(): string;
  expanded: Signal<boolean>;
  children: JSX.Element;
  menu?(body: JSX.Element): JSX.Element;
  /** The person is about to open or close the whole message. */
  onToggle?(open: boolean): void;
  /** Override max preview lines (e.g. 7 in Baka main chat) using native `onTextLayout` measurement. */
  maxLines?: number;
  /** Measured maximum bubble outer width (px) derived from the full-width row container. */
  availableWidth?(): number;
  /** Reports whether the current body exceeds `maxLines` (used to coordinate virtualization). */
  onOverflowChange?(overflow: boolean): void;
  highlightPreview?: PreviewSearchHighlighter;
}) {
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const readingStyle = () =>
    resolveReadingTextStyle(theme(), { chatLineSpacing: appearance.chatLineSpacing() });
  const toggleControlStyle = () => resolveControlStyle(theme(), { touch: shared.isTouchIdiom() });
  const toggleFg = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const hoverBg = resolveOpaqueLayer(t.surfaces.panel.states.hover, bg);
    const pressBg = resolveOpaqueLayer(t.surfaces.panel.states.press, bg);
    return resolveReadableToneAcross(t.colors.secondary, [bg, hoverBg, pressBg], {
      dark: t.dark,
      highContrast: t.highContrast,
    });
  };
  const effectiveMaxLines = () => props.maxLines ?? userMessagePreviewLines;
  const useLayoutProbe = () => props.maxLines !== undefined;
  const normalizedText = computed(() =>
    normalizeUserMessagePreviewText(
      props.text().replace(roomInvitation, () => tr('Room invitation')),
    ),
  );
  const hardOverflow = computed(() =>
    useLayoutProbe() ? hasHardLineOverflow(normalizedText(), effectiveMaxLines()) : false,
  );
  const measured = signal<{ text: string; maxLines: number; overflow: boolean } | null>(null);
  const probeWidth = () => {
    const outer = props.availableWidth?.() ?? 0;
    return outer > 40 ? Math.max(80, outer - 28) : 0;
  };
  const showProbe = () =>
    useLayoutProbe() && !hardOverflow() && probeWidth() > 0 && normalizedText().length > 0;
  effect(() => {
    if (!showProbe() && measured() !== null) measured.set(null);
  });
  const measuredOverflow = () => {
    if (!showProbe()) return false;
    const current = measured();
    return (
      current !== null &&
      current.text === normalizedText() &&
      current.maxLines === effectiveMaxLines() &&
      current.overflow
    );
  };
  const legacyPreview = computed(() =>
    useLayoutProbe() ? null : userMessagePreviewText(props.text()),
  );
  const overflows = computed(() =>
    useLayoutProbe() ? hardOverflow() || measuredOverflow() : legacyPreview() !== null,
  );
  effect(() => {
    props.onOverflowChange?.(overflows());
  });
  const expanded = () => props.expanded();
  const label = () => (expanded() ? tr('Collapse message') : tr('Expand message'));
  const collapsedText = () => (useLayoutProbe() ? normalizedText() : legacyPreview());
  const previewRuns = () => {
    const text = collapsedText();
    if (!text) return null;
    const active = props.highlightPreview?.(text);
    if (!active || active.ranges.length === 0) return null;
    return splitHighlightRuns(text, active.ranges, active.current);
  };
  const previewBody = () => (
    <Text
      style={{
        ...readingStyle(),
        color: theme().colors.text,
        numberOfLines: effectiveMaxLines(),
        textOverflow: 'ellipsis',
      }}
    >
      <If when={previewRuns() !== null} else={collapsedText()}>
        <Each of={previewRuns() ?? []} key={(run) => `${run.offset}:${run.text.length}`}>
          {(run) => (
            <Text
              style={
                run().kind === 'plain'
                  ? undefined
                  : {
                      backgroundColor: searchMatchBackground(
                        theme().dark,
                        run().kind === 'current',
                      ),
                    }
              }
            >
              {run().text}
            </Text>
          )}
        </Each>
      </If>
    </Text>
  );

  return (
    <View style={{ position: 'relative', minWidth: 0 }}>
      <If when={showProbe()}>
        <View
          accessibilityElementsHidden
          style={[
            {
              position: 'absolute',
              left: 0,
              top: 0,
              width: probeWidth(),
              height: 0,
              overflow: 'hidden',
              opacity: 0,
              alignItems: 'flex-start',
            },
            { pointerEvents: 'none' },
          ]}
        >
          <Text
            onTextLayout={({ lines }) => {
              const text = normalizedText();
              const maxLines = effectiveMaxLines();
              const overflow = isTextLayoutOverflowing(lines, text, maxLines);
              const prev = measured();
              if (
                prev === null ||
                prev.text !== text ||
                prev.maxLines !== maxLines ||
                prev.overflow !== overflow
              ) {
                measured.set({ text, maxLines, overflow });
              }
            }}
            style={{
              ...readingStyle(),
              width: probeWidth(),
              flexShrink: 0,
              numberOfLines: effectiveMaxLines() + 1,
            }}
          >
            {normalizedText()}
          </Text>
        </View>
      </If>
      <If when={overflows() && !expanded()} else={props.children}>
        {props.menu ? props.menu(previewBody()) : previewBody()}
      </If>
      <If when={overflows()}>
        <Button
          emphasis="quiet"
          accessibilityLabel={label()}
          accessibilityState={{ expanded: expanded() }}
          onPress={() => {
            const open = !expanded();
            props.onToggle?.(open);
            props.expanded.set(open);
          }}
          style={{
            ...toggleControlStyle(),
            marginLeft: -toggleControlStyle().paddingHorizontal,
            alignSelf: 'flex-start',
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
          }}
        >
          <DisclosureChevron open={expanded()} size={14} />
          <Text
            style={{
              fontSize: FONT_SIZES.secondary,
              lineHeight: theme().terminal ? 16 : 20,
              color: toggleFg(),
            }}
          >
            {expanded() ? tr('Show less') : tr('Show more')}
          </Text>
        </Button>
      </If>
    </View>
  );
}
